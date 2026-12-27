use rsi_agent_turn_protocol::{ControlledWork, ControlledWorkReporter};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The registry and each outstanding settlement guard share this lifetime.
#[derive(Debug)]
pub(super) struct Tracker {
    failed: AtomicBool,
    finalized: AtomicBool,
    reporter: Option<ControlledWorkReporter>,
}

impl Tracker {
    pub(super) fn new() -> (Arc<Self>, ControlledWork) {
        let (observation, reporter) = ControlledWork::new();
        (
            Arc::new(Self {
                failed: AtomicBool::new(false),
                finalized: AtomicBool::new(false),
                reporter: Some(reporter),
            }),
            observation,
        )
    }

    pub(super) fn guard(self: &Arc<Self>) -> Guard {
        Guard {
            tracker: Arc::clone(self),
            confirmed: false,
        }
    }

    pub(super) fn finalized(&self, success: bool) {
        if success {
            self.finalized.store(true, Ordering::Relaxed);
        } else {
            self.failed.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        // The final Arc release joins all guard updates before this exclusive access.
        if let Some(reporter) = self.reporter.take() {
            reporter.finish(*self.finalized.get_mut() && !*self.failed.get_mut());
        }
    }
}

#[derive(Debug)]
pub(super) struct Guard {
    tracker: Arc<Tracker>,
    confirmed: bool,
}
impl Guard {
    pub(super) fn confirm(mut self) {
        self.confirmed = true;
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if !self.confirmed {
            self.tracker.failed.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_turn_protocol::ControlledWorkStatus::{Running, Settled, Unsettled};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn a_terminal_driver_does_not_prove_retained_work_settled() {
        let (tracker, view) = Tracker::new();
        let driver = tracker.guard();
        let retained = tracker.guard();
        tracker.finalized(true);
        drop(tracker);
        driver.confirm();
        assert_eq!(view.status(), Running);
        let waiter = tokio::spawn({
            let view = view.clone();
            async move { view.wait(CancellationToken::new()).await }
        });
        retained.confirm();
        assert_eq!(waiter.await.unwrap(), Settled);
    }

    #[test]
    fn refusal_before_driver_admission_closes_the_published_observation() {
        let (tracker, view) = Tracker::new();
        assert_eq!(view.status(), Running);
        drop(tracker);
        assert_eq!(view.status(), Unsettled);
    }

    #[test]
    fn the_last_owner_reports_finalization_and_failure_is_sticky() {
        for finalized in [None, Some(false), Some(true)] {
            let (tracker, view) = Tracker::new();
            let guard = tracker.guard();
            if let Some(success) = finalized {
                tracker.finalized(success);
                tracker.finalized(true);
            }
            guard.confirm();
            assert_eq!(view.status(), Running);
            drop(tracker);
            assert_eq!(
                view.status(),
                if finalized == Some(true) {
                    Settled
                } else {
                    Unsettled
                }
            );
        }
    }

    #[tokio::test]
    async fn lost_cleanup_or_unconfirmed_finalization_is_never_settled() {
        for finalize in [None, Some(false), Some(true)] {
            let (tracker, view) = Tracker::new();
            let driver = tracker.guard();
            let retained = tracker.guard();
            if let Some(success) = finalize {
                tracker.finalized(success);
            }
            drop(tracker);
            driver.confirm();
            drop(retained);
            assert_eq!(view.wait(CancellationToken::new()).await, Unsettled);
        }
        let (tracker, view) = Tracker::new();
        let driver = tracker.guard();
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert_eq!(view.wait(cancellation).await, Running);
        drop(tracker);
        drop(driver);
        assert_eq!(view.status(), Unsettled);
    }
}
