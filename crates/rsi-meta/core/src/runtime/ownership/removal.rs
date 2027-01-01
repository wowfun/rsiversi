use super::super::{
    CleanupReport, EventListenerId, OwnedEffect, Owner, Result, Runtime, RuntimeInner, SharedRun,
    diagnostics, drop_catching_unwind,
};
use rsi_counters::Mutex;
use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

type LocalUndo = Box<dyn FnOnce() -> std::result::Result<(), String> + Send>;
pub(in crate::runtime) enum RemovalAction {
    Listener(EventListenerId),
    Local(Mutex<Option<LocalUndo>>),
}

type RemovalResult = std::result::Result<(), String>;

pub(crate) struct RegistrationRemoval {
    runtime: Weak<RuntimeInner>,
    owner: Owner,
    run: SharedRun<RemovalResult>,
    pub(in crate::runtime) cleanup_label: Cow<'static, str>,
    maximum_diagnostic_entries: usize,
    maximum_diagnostic_bytes: usize,
    action: RemovalAction,
}

impl RegistrationRemoval {
    pub(in crate::runtime) fn new(
        runtime: &Runtime,
        owner: Owner,
        action: RemovalAction,
        cleanup_label: Cow<'static, str>,
    ) -> Arc<Self> {
        Arc::new(Self {
            runtime: Arc::downgrade(&runtime.inner),
            owner,
            run: SharedRun::default(),
            cleanup_label,
            maximum_diagnostic_entries: runtime.inner.limits.payloads.maximum_diagnostic_entries,
            maximum_diagnostic_bytes: runtime.inner.limits.payloads.maximum_diagnostic_bytes,
            action,
        })
    }

    pub(in crate::runtime) fn is_admitting(&self) -> bool {
        !self.run.started.load(Ordering::Acquire)
    }

    pub(in crate::runtime) fn owner(&self) -> Owner {
        self.owner
    }

    pub(in crate::runtime) fn publish<T>(
        &self,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let RemovalAction::Local(undo) = &self.action else {
            unreachable!("listener publication holds the registry guard")
        };
        // Recover a failed publication so its exact undo still runs on unwind.
        let action = undo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if action.is_none() {
            return Err(self.owner.stale());
        }
        let result = operation();
        drop(action);
        result
    }

    // None means another caller owns removal. Only a winner that actually
    // withdrew the listener can deliver a once event.
    pub(super) fn start(&self, setup: Option<&OwnedEffect>) -> Option<bool> {
        if !self.is_admitting() {
            return None;
        }
        match &self.action {
            RemovalAction::Listener(id) => {
                let runtime = self.runtime.upgrade();
                let mut state = runtime
                    .as_ref()
                    .map(|inner| inner.state.lock().expect("runtime state poisoned"));
                if !self.run.try_start() {
                    return None;
                }
                let removed = state
                    .as_mut()
                    .and_then(|state| state.remove_local_listener_entry(self.owner, *id));
                drop(state);
                Some(self.finish_listener(setup, removed))
            }
            RemovalAction::Local(undo) => {
                let undo = {
                    let mut slot = undo
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let action = slot.take()?;
                    self.run.started.store(true, Ordering::Release);
                    action
                };
                Some(self.finish(setup, || undo().map(|()| true)))
            }
        }
    }

    // Only the registry guard can grant a listener claim. A listener still
    // in the generation index has not been claimed by an explicit disposer.
    pub(in crate::runtime) fn claim_withdrawal(&self) {
        self.run.started.store(true, Ordering::Release);
    }

    pub(in crate::runtime) fn finish_listener(
        &self,
        setup: Option<&OwnedEffect>,
        removed: Option<super::super::local_event_registry::WithdrawnListener>,
    ) -> bool {
        self.finish(setup, move || {
            let withdrawn = removed.is_some();
            drop(removed);
            Ok(withdrawn)
        })
    }

    fn finish(
        &self,
        setup: Option<&OwnedEffect>,
        undo: impl FnOnce() -> std::result::Result<bool, String>,
    ) -> bool {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(undo))
            .map_err(|payload| {
                if drop_catching_unwind(payload) {
                    "Local registration removal and panic payload destruction panicked".to_owned()
                } else {
                    "Local registration removal panicked".to_owned()
                }
            })
            .and_then(std::convert::identity)
            .map_err(|error| diagnostics::bound_owned(error, self.maximum_diagnostic_bytes));
        let removed = match &result {
            Ok(removed) => setup.is_none_or(|effect| effect.detach().is_some()) && *removed,
            Err(error) => {
                if let Some(inner) = self.runtime.upgrade() {
                    let runtime = Runtime { inner };
                    if let Some(effect) = setup {
                        self.detach_failed_setup(&runtime, effect, error);
                    }
                    runtime.mark_terminal_owned("Local registration removal failed");
                }
                false
            }
        };
        self.run.finish(result.map(|_| ()));
        removed
    }

    pub(super) async fn report(&self) -> CleanupReport {
        self.report_for(&self.run.join().await)
    }

    pub(in crate::runtime) fn completed_report(&self) -> CleanupReport {
        self.report_for(self.run.result.get().expect("removal completed"))
    }

    fn report_for(&self, result: &RemovalResult) -> CleanupReport {
        let mut report = CleanupReport::default();
        if let Err(error) = result {
            self.push_failure(&mut report, error);
        }
        report
    }

    fn push_failure(&self, report: &mut CleanupReport, error: &str) {
        report.push_bounded(
            diagnostics::bound_owned(
                self.cleanup_label.to_string(),
                self.maximum_diagnostic_bytes,
            ),
            error,
            self.maximum_diagnostic_entries,
            self.maximum_diagnostic_bytes,
        );
    }

    fn detach_failed_setup(&self, runtime: &Runtime, effect: &OwnedEffect, error: &str) {
        let Ok(fiber) = runtime.owner_fiber(self.owner) else {
            return;
        };
        // Once retirement owns the effect table, its driver collects the
        // same failure. Leave the entry attached for that driver.
        let Ok(mut data) = self.owner.live_on(&fiber) else {
            return;
        };
        let Some(_retention) = effect.detach() else {
            return;
        };
        let active = data.active.as_mut().expect("live Fiber has a generation");
        self.push_failure(&mut active.retired_owned_report, error);
    }

    pub(in crate::runtime) async fn cleanup(&self) -> RemovalResult {
        self.start(None);
        match self.run.result.get() {
            Some(result) => result.clone(),
            None => Box::pin(self.run.join()).await,
        }
    }
}

impl fmt::Debug for RegistrationRemoval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RegistrationRemoval")
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}
