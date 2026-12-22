//! The registry owns the install mutation. Observer lifetimes never own it.
use super::{Active, Failure, Install, Owner, Reply, admission, download, identity, now};
use crate::package_repository::Closure;
use rsi_configuration_api::market::{Installation, OperationStatus, Phase, Review};
use rsi_packages::{Error, Resolution};
use std::sync::Arc;
use tokio::sync::watch;

pub(super) struct Reviewed {
    listing: Arc<Active>,
    request: Install,
    closure: Closure,
}

/// One writer can publish at a time. The publication and cancellation transitions
/// share the same watch write guard so exactly one wins.
pub(super) struct Progress(watch::Sender<Option<Installation>>);

impl Progress {
    pub(super) fn new() -> Self {
        Self(watch::Sender::new(None))
    }

    pub(super) fn current(&self) -> Option<Installation> {
        self.0.borrow().clone()
    }

    fn begin(&self, request: &Install) -> Result<(), Failure> {
        let started = self.0.send_if_modified(|current| {
            if current.as_ref().is_some_and(|entry| entry.phase.active()) {
                return false;
            }
            *current = Some(Installation {
                operation_id: request.operation_id.clone(),
                name: request.name.clone(),
                source_id: request.source_id.clone(),
                phase: Phase::Installing,
                failure: None,
            });
            true
        });
        if started { Ok(()) } else { Err(Failure::Busy) }
    }

    pub(super) async fn status(&self, query: OperationStatus) -> Option<Installation> {
        let matches = |item: &Installation| item.operation_id == query.operation_id;
        if let Some(phase) = query.wait_while.filter(|phase| phase.active()) {
            let mut changes = self.0.subscribe();
            let result = changes
                .wait_for(|entry| {
                    entry
                        .as_ref()
                        .is_none_or(|item| !matches(item) || item.phase != phase)
                })
                .await
                .ok()?;
            return result.as_ref().filter(|entry| matches(entry)).cloned();
        }
        self.current().filter(matches)
    }

    pub(super) fn cancel(&self, id: &str) -> Option<Installation> {
        let mut status = None;
        self.0.send_if_modified(|entry| {
            let Some(item) = entry.as_mut().filter(|item| item.operation_id == id) else {
                return false;
            };
            let accepted = item.phase == Phase::Installing;
            if accepted {
                item.phase = Phase::Cancelling;
            }
            status = Some(item.clone());
            accepted
        });
        status
    }

    async fn cancelled(&self) {
        let _ = self
            .0
            .subscribe()
            .wait_for(|entry| {
                entry
                    .as_ref()
                    .is_some_and(|item| item.phase == Phase::Cancelling)
            })
            .await;
    }

    fn publish(&self) -> rsi_packages::Result<()> {
        let ready = self.0.send_if_modified(|entry| {
            let item = entry.as_mut().expect("active installation");
            if item.phase == Phase::Cancelling {
                return false;
            }
            item.phase = Phase::Publishing;
            true
        });
        if ready {
            Ok(())
        } else {
            Err(Error::SelectionChanged)
        }
    }

    fn finish(&self, result: &mut Result<Resolution, Failure>) {
        self.0.send_modify(|entry| {
            let item = entry.as_mut().expect("active installation");
            item.phase = if item.phase == Phase::Cancelling {
                *result = Err(Failure::Cancelled);
                Phase::Cancelled
            } else if let Err(error) = result {
                item.failure = Some(error.clone());
                Phase::Failed
            } else {
                Phase::Installed
            };
        });
    }
}

impl Owner {
    pub(super) async fn review(self: Arc<Self>, review: Review) -> Result<Install, Failure> {
        let listing = self
            .current()
            .filter(|value| value.id == review.listing)
            .ok_or(Failure::SourceChanged)?;
        listing.check_expiry()?;
        let closure = listing
            .catalog
            .resolve(
                vec![review.name.clone()],
                &self.interfaces,
                &self.target,
                &|_| Ok(()),
            )
            .await
            .map_err(download)?;
        let request = Install {
            operation_id: identity()?,
            source_id: listing.catalog.source.name.clone(),
            manifest_sha256: closure[&review.name].digest.clone(),
            dependency_closure_digests: closure
                .iter()
                .filter(|(name, _)| **name != review.name)
                .map(|(name, manifest)| (name.clone(), manifest.digest.clone()))
                .collect(),
            name: review.name,
        };
        let reviewed = Reviewed {
            listing,
            request: request.clone(),
            closure,
        };
        rsi_counters::observe!(Locking);
        let old = self
            .selection
            .lock()
            .expect("package listing")
            .reviewed
            .replace(reviewed);
        drop(old);
        Ok(request)
    }

    pub(super) fn cancel(&self, id: &str) -> Option<Installation> {
        rsi_counters::observe!(Locking);
        let discarded = self
            .selection
            .lock()
            .expect("package listing")
            .reviewed
            .take_if(|plan| plan.request.operation_id == id);
        if discarded.is_some() {
            return None;
        }
        self.progress.cancel(id)
    }

    fn take_review(&self, request: &Install) -> Result<Reviewed, Failure> {
        rsi_counters::observe!(Locking);
        let mut state = self.selection.lock().expect("package listing");
        let reviewed = state
            .reviewed
            .as_ref()
            .filter(|plan| &plan.request == request)
            .ok_or(Failure::SourceChanged)?;
        reviewed.listing.check_expiry()?;
        self.progress.begin(request)?;
        Ok(state.reviewed.take().expect("matched review"))
    }

    pub(super) async fn install(self: Arc<Self>, request: Install) -> Reply {
        let reviewed = self.take_review(&request)?;
        let mut result = self.execute(reviewed).await;
        self.progress.finish(&mut result);
        self.selection(result?, None)
    }

    async fn execute(self: &Arc<Self>, reviewed: Reviewed) -> Result<Resolution, Failure> {
        let Reviewed {
            listing, closure, ..
        } = reviewed;
        let files = tokio::select! {
            () = self.progress.cancelled() => return Err(Failure::Cancelled),
            result = listing.catalog.download(self.paths.tmp(), closure) => result.map_err(download)?,
        };
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            // The temporary directory lease must move into the blocking worker with the files.
            let files = files;
            owner
                .store()?
                .install_checked(
                    &files.sources,
                    std::slice::from_ref(&listing.catalog.verified),
                    &owner.interfaces,
                    &owner.target,
                    || {
                        listing
                            .check_expiry()
                            .map_err(|_| Error::SelectionChanged)?;
                        owner.progress.publish()
                    },
                )
                .map_err(|error| match error {
                    Error::SelectionChanged => Failure::SourceChanged,
                    other => admission(other),
                })
        })
        .await
        .map_err(|_| Failure::Failed)?
    }
}

impl Active {
    fn check_expiry(&self) -> Result<(), Failure> {
        if self.catalog.verified.repository().expires <= now().map_err(download)? {
            return Err(Failure::SourceChanged);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str) -> Install {
        Install {
            operation_id: id.into(),
            source_id: "first".into(),
            name: "editor".into(),
            manifest_sha256: "a".repeat(64),
            dependency_closure_digests: [("palette".into(), "b".repeat(64))].into(),
        }
    }

    fn query(phase: Option<Phase>) -> OperationStatus {
        OperationStatus {
            operation_id: "one".into(),
            wait_while: phase,
        }
    }

    #[tokio::test]
    async fn disconnected_observer_does_not_cancel_and_late_cancellation_cannot_unpublish() {
        let progress = Progress::new();
        progress.begin(&request("one")).unwrap();
        assert!(matches!(
            progress.begin(&request("two")),
            Err(Failure::Busy)
        ));
        use futures_util::FutureExt as _;
        assert!(
            progress
                .status(query(Some(Phase::Installing)))
                .now_or_never()
                .is_none()
        );
        progress.publish().unwrap();
        assert_eq!(progress.cancel("one").unwrap().phase, Phase::Publishing);
        let mut result = Ok(Resolution::default());
        progress.finish(&mut result);
        result.unwrap();
        assert_eq!(
            progress.status(query(None)).await.unwrap().phase,
            Phase::Installed
        );
        progress.begin(&request("two")).unwrap();
        assert!(progress.cancel("one").is_none());
        assert!(progress.status(query(None)).await.is_none());
    }

    #[tokio::test]
    async fn accepted_cancellation_wakes_observers_and_rejects_the_store_fence() {
        let progress = Progress::new();
        progress.begin(&request("one")).unwrap();
        let (state, _) = tokio::join!(biased;
            progress.status(query(Some(Phase::Installing))),
            async { progress.cancel("one").unwrap() }
        );
        assert_eq!(state.unwrap().phase, Phase::Cancelling);
        progress.cancelled().await;
        assert!(progress.publish().is_err());
        let mut result = Err(Failure::SourceChanged);
        progress.finish(&mut result);
        assert!(matches!(result, Err(Failure::Cancelled)));
        assert_eq!(
            progress
                .status(query(Some(Phase::Cancelled)))
                .await
                .unwrap()
                .phase,
            Phase::Cancelled
        );
    }
}
