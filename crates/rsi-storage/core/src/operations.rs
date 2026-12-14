use crate::{BackendLease, Result, StorageError};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::sync::{Mutex, OwnedMutexGuard};

// Only a slot holder can set ACTIVE. Close and completion may race. Whichever
// observes the other transition withdraws the registration after the last I/O.
const ACTIVE: u8 = 1;
const CLOSED: u8 = 2;
const RECOVERY_REQUIRED: u8 = 4;

/// Owned serialization and generation health for blocking backend operations.
#[derive(Debug, Default)]
pub struct BackendOperations {
    slot: Arc<Mutex<()>>,
    state: AtomicU8,
    registration: std::sync::Mutex<Option<BackendLease>>,
}

fn unavailable(state: u8) -> StorageError {
    if state & RECOVERY_REQUIRED != 0 {
        StorageError::RecoveryRequired
    } else {
        StorageError::BackendUnavailable("closed generation".into())
    }
}

/// Withdraws a backend only after actual admitted work has finished.
#[derive(Debug)]
pub struct BackendRegistration(Arc<BackendOperations>);
impl BackendRegistration {
    /// Closes admission and drains work. Dropping this future also closes admission.
    pub async fn close(self) {
        self.0.close().await;
    }
}
impl Drop for BackendRegistration {
    fn drop(&mut self) {
        self.0.close_admission();
    }
}

impl BackendOperations {
    /// Attaches the registration before installing its generation cleanup callback.
    ///
    /// # Panics
    /// Panics if this generation already has a registration or is closed.
    pub fn retain_registration(self: &Arc<Self>, lease: BackendLease) -> BackendRegistration {
        let mut registration = self
            .registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            registration.is_none() && self.state.load(Ordering::Acquire) & CLOSED == 0,
            "backend registration already attached or closed"
        );
        *registration = Some(lease);
        BackendRegistration(Arc::clone(self))
    }

    fn close_admission(&self) {
        let previous = self.state.fetch_or(CLOSED, Ordering::AcqRel);
        if previous & (ACTIVE | CLOSED) == 0 {
            self.withdraw();
        }
    }

    fn withdraw(&self) {
        let lease = self
            .registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(lease);
    }

    /// Checks local health, without accessing the durable medium.
    pub fn ensure_available(&self) -> Result<()> {
        let state = self.state.load(Ordering::Acquire);
        if state & (CLOSED | RECOVERY_REQUIRED) == 0 {
            Ok(())
        } else {
            Err(unavailable(state))
        }
    }

    /// Acquires serialization before reserving resources belonging to one I/O
    /// operation. Dispatch rechecks generation admission after this acquisition.
    pub async fn acquire(self: &Arc<Self>) -> Result<BackendSlot> {
        let slot = self.wait_slot().await?;
        self.ensure_available()?;
        Ok(slot)
    }

    async fn wait_slot(self: &Arc<Self>) -> Result<BackendSlot> {
        self.ensure_available()?;
        Ok(BackendSlot {
            owner: Arc::clone(self),
            _slot: Arc::clone(&self.slot).lock_owned().await,
        })
    }

    /// Acquires admission before dispatch; admitted work survives waiter cancellation.
    pub async fn run<T, F>(self: &Arc<Self>, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        self.wait_slot().await?.run(work).await
    }

    /// Permanently closes admission and waits for the admitted worker to finish.
    pub async fn close(&self) {
        self.close_admission();
        let _slot = self.slot.lock().await;
    }
}

/// A serialized backend operation slot, acquired before unit-name reservation.
/// Dropping an undispatched slot has no durable effect.
#[derive(Debug)]
pub struct BackendSlot {
    owner: Arc<BackendOperations>,
    _slot: OwnedMutexGuard<()>,
}
impl BackendSlot {
    /// Dispatches one cancellation-owned blocking operation after checking health.
    pub async fn run<T, F>(self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        self.owner
            .state
            .compare_exchange(0, ACTIVE, Ordering::AcqRel, Ordering::Acquire)
            .map_err(unavailable)?;
        let completion = Completion {
            slot: self,
            recovery_required: true,
        };
        tokio::task::spawn_blocking(move || {
            let mut completion = completion;
            let result = work();
            completion.recovery_required =
                result.as_ref().is_err_and(StorageError::requires_recovery);
            result
        })
        .await
        .map_err(|error| {
            StorageError::OutcomeUnknown(format!("storage worker did not complete: {error}"))
        })?
    }
}

struct Completion {
    slot: BackendSlot,
    recovery_required: bool,
}

impl Drop for Completion {
    fn drop(&mut self) {
        let owner = &self.slot.owner;
        if self.recovery_required {
            owner.state.fetch_or(RECOVERY_REQUIRED, Ordering::Release);
        }
        let previous = owner.state.fetch_and(!ACTIVE, Ordering::AcqRel);
        if previous & CLOSED != 0 {
            owner.withdraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        pin::pin,
        sync::atomic::AtomicBool,
        task::{Context, Poll, Waker},
    };

    #[derive(Debug, Default)]
    struct UnusedBackend {
        drop_probe: Option<(std::sync::Weak<BackendOperations>, Arc<AtomicBool>)>,
    }
    impl Drop for UnusedBackend {
        fn drop(&mut self) {
            if let Some((owner, unlocked)) = &self.drop_probe {
                unlocked.store(
                    owner.upgrade().unwrap().registration.try_lock().is_ok(),
                    Ordering::SeqCst,
                );
            }
        }
    }
    #[async_trait::async_trait]
    impl crate::KvBackend for UnusedBackend {
        fn ensure_available(&self) -> Result<()> {
            Ok(())
        }
        fn capabilities(&self, _: crate::Layout) -> crate::Capabilities {
            crate::Capabilities::default()
        }
        async fn open(&self, _: crate::UnitDescriptor) -> crate::Result<crate::OpenedUnit> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn an_undispatched_slot_cannot_keep_or_reenter_a_closed_registration() {
        use crate::StorageHub as _;
        let hub = crate::Hub::new();
        let owner = Arc::new(BackendOperations::default());
        let registration = owner.retain_registration(
            hub.register("pending", Arc::new(UnusedBackend::default()))
                .unwrap(),
        );
        let slot = owner.acquire().await.unwrap();
        drop(registration);
        assert!(hub.resolve("pending").is_err());
        assert!(matches!(
            slot.run(|| -> Result<()> { panic!("dispatched after close") })
                .await,
            Err(StorageError::BackendUnavailable(_))
        ));
    }

    #[tokio::test]
    async fn a_failing_worker_outlives_withdrawal_and_keeps_its_recovery_error() {
        use crate::StorageHub as _;
        let hub = crate::Hub::new();
        let owner = Arc::new(BackendOperations::default());
        let registration = owner.retain_registration(
            hub.register("active", Arc::new(UnusedBackend::default()))
                .unwrap(),
        );
        let result = owner
            .run(move || -> Result<()> {
                drop(registration);
                Err(StorageError::OutcomeUnknown("injected".into()))
            })
            .await;
        assert!(matches!(result, Err(StorageError::OutcomeUnknown(_))));
        assert_eq!(
            owner.ensure_available(),
            Err(StorageError::RecoveryRequired)
        );
        assert!(hub.resolve("active").is_err());
    }

    #[tokio::test]
    async fn dropped_cleanup_retains_registration_until_the_worker_finishes() {
        use crate::StorageHub as _;
        for polled in [false, true] {
            let hub = crate::Hub::new();
            let backend = Arc::new(UnusedBackend::default());
            let owner = Arc::new(BackendOperations::default());
            let registration =
                owner.retain_registration(hub.register("owned", backend.clone()).unwrap());
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, released) = tokio::sync::oneshot::channel();
            let worker = tokio::spawn({
                let owner = owner.clone();
                async move {
                    owner
                        .run(move || {
                            entered.send(()).unwrap();
                            released.blocking_recv().unwrap();
                            Ok(())
                        })
                        .await
                }
            });
            started.await.unwrap();
            {
                let mut cleanup = pin!(registration.close());
                if polled {
                    assert!(matches!(
                        cleanup
                            .as_mut()
                            .poll(&mut Context::from_waker(Waker::noop())),
                        Poll::Pending
                    ));
                }
            }
            assert!(matches!(
                owner.ensure_available(),
                Err(StorageError::BackendUnavailable(_))
            ));
            assert!(hub.register("owned", backend.clone()).is_err());
            release.send(()).unwrap();
            worker.await.unwrap().unwrap();
            assert!(hub.resolve("owned").is_err());
            let _replacement = hub.register("owned", backend).unwrap();
        }
    }

    #[tokio::test]
    async fn withdrawal_drops_the_backend_outside_the_registration_lock() {
        use crate::StorageHub as _;
        for active in [false, true] {
            let hub = crate::Hub::new();
            let owner = Arc::new(BackendOperations::default());
            let unlocked = Arc::new(AtomicBool::new(false));
            let backend = Arc::new(UnusedBackend {
                drop_probe: Some((Arc::downgrade(&owner), unlocked.clone())),
            });
            let registration = owner.retain_registration(hub.register("probe", backend).unwrap());
            if active {
                let (entered, started) = tokio::sync::oneshot::channel();
                let (release, released) = tokio::sync::oneshot::channel();
                let worker = tokio::spawn({
                    let owner = owner.clone();
                    async move {
                        owner
                            .run(move || {
                                entered.send(()).unwrap();
                                released.blocking_recv().unwrap();
                                Ok(())
                            })
                            .await
                    }
                });
                tokio::time::timeout(std::time::Duration::from_secs(2), started)
                    .await
                    .unwrap()
                    .unwrap();
                drop(registration);
                assert!(!unlocked.load(Ordering::SeqCst));
                release.send(()).unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(2), worker)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            } else {
                drop(registration);
            }
            assert!(
                unlocked.load(Ordering::SeqCst),
                "backend destructor must be able to reenter registration"
            );
        }
    }

    #[tokio::test]
    async fn cancelled_waiters_retain_worker_slot_and_close_drains_it() {
        let owner = Arc::new(BackendOperations::default());
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let first = tokio::spawn({
            let owner = owner.clone();
            async move {
                owner
                    .run(move || {
                        entered.send(()).unwrap();
                        released.blocking_recv().unwrap();
                        Ok(())
                    })
                    .await
            }
        });
        started.await.unwrap();
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        {
            let mut queued =
                pin!(owner.run(|| -> Result<()> { panic!("cancelled queue entry dispatched") }));
            assert!(matches!(
                queued
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));
        }
        let mut close = pin!(owner.close());
        assert!(matches!(
            close.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        assert!(matches!(
            owner.ensure_available(),
            Err(StorageError::BackendUnavailable(_))
        ));
        release.send(()).unwrap();
        close.await;
        assert!(matches!(
            owner.run(|| Ok(())).await,
            Err(StorageError::BackendUnavailable(_))
        ));
    }

    #[tokio::test]
    async fn unknown_outcome_and_worker_panic_fence_before_next_operation() {
        for panic in [false, true] {
            let owner = Arc::new(BackendOperations::default());
            assert!(matches!(
                owner
                    .run(move || -> Result<()> {
                        assert!(!panic, "injected worker failure");
                        Err(StorageError::OutcomeUnknown(
                            "injected durability failure".into(),
                        ))
                    })
                    .await,
                Err(StorageError::OutcomeUnknown(_))
            ));
            assert_eq!(
                owner.run(|| Ok(())).await,
                Err(StorageError::RecoveryRequired)
            );
        }
        let fenced = Arc::new(BackendOperations::default());
        assert_eq!(
            fenced
                .run(|| -> Result<()> { Err(StorageError::RecoveryRequired) })
                .await,
            Err(StorageError::RecoveryRequired)
        );
        assert_eq!(
            fenced.run(|| Ok(())).await,
            Err(StorageError::RecoveryRequired)
        );
        let owner = Arc::new(BackendOperations::default());
        assert!(
            owner
                .run(|| -> Result<()> { Err(StorageError::Io("before commit".into())) })
                .await
                .is_err()
        );
        owner.run(|| Ok(())).await.unwrap();
    }
}
