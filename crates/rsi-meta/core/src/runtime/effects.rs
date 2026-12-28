#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

#[derive(Debug)]
pub(super) struct GenerationBudget {
    limit: usize,
    current: AtomicUsize,
}

impl GenerationBudget {
    pub(super) fn current(&self) -> usize {
        self.current.load(Ordering::Acquire)
    }

    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            current: AtomicUsize::new(0),
        }
    }

    fn try_reserve(self: &Arc<Self>) -> Option<GenerationReservation> {
        rsi_counters::observe!(Budgets);
        let mut current = self.current.load(Ordering::Acquire);
        loop {
            let next = current.checked_add(1)?;
            if next > self.limit {
                return None;
            }
            match self.current.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(GenerationReservation {
                        budget: Arc::clone(self),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }
}

struct GenerationReservation {
    budget: Arc<GenerationBudget>,
}

impl Drop for GenerationReservation {
    fn drop(&mut self) {
        let previous = self.budget.current.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "generation effect budget underflow");
    }
}

struct EffectReservation {
    _generation: GenerationReservation,
    _runtime: ResourceReservation,
}

impl EffectReservation {
    fn reserve(
        generation: &Arc<GenerationBudget>,
        runtime: &Arc<ResourceLedger>,
        resource: &'static str,
    ) -> Result<Self> {
        let generation = generation.try_reserve().ok_or_else(|| {
            runtime.record_rejection();
            MetaError::CapacityExhausted { resource }
        })?;
        let reservation = runtime
            .try_reserve(1)
            .ok_or(MetaError::CapacityExhausted { resource })?;
        Ok(Self {
            _generation: generation,
            _runtime: reservation,
        })
    }
}

struct EffectEntry {
    label: String,
    cleanup: Cleanup,
    _reservation: EffectReservation,
}

struct EffectRecordState {
    claimed: bool,
    transaction_reservation: Option<EffectReservation>,
    next_entry: u64,
    effects: BTreeMap<u64, EffectEntry>,
}

pub(super) struct EffectRecord {
    id: u64,
    owner: Owner,
    label: String,
    run: SharedRun<CleanupReport>,
    effect_budget: Arc<GenerationBudget>,
    open: AtomicBool,
    state: Mutex<EffectRecordState>,
    closed: Notify,
}

impl EffectRecord {
    pub(super) fn inspection(&self) -> InspectedEffect {
        let state = self.state.lock().expect("effect record poisoned");
        let result = self.run.result.get();
        InspectedEffect {
            id: self.id,
            open: self.is_open(),
            cleanup: if result.is_some() {
                InspectedCleanupState::Complete
            } else if self.run.started.load(Ordering::Acquire) {
                InspectedCleanupState::Running
            } else if state.claimed {
                InspectedCleanupState::Claimed
            } else {
                InspectedCleanupState::Unclaimed
            },
            cleanup_failures: result.map(CleanupReport::total_failures),
            queued_entries: state.effects.len(),
        }
    }

    fn new(
        id: u64,
        owner: Owner,
        label: String,
        effect_budget: Arc<GenerationBudget>,
        transaction_reservation: EffectReservation,
    ) -> Self {
        Self {
            id,
            owner,
            label,
            run: SharedRun::default(),
            effect_budget,
            open: AtomicBool::new(true),
            state: Mutex::new(EffectRecordState {
                claimed: false,
                transaction_reservation: Some(transaction_reservation),
                next_entry: 0,
                effects: BTreeMap::new(),
            }),
            closed: Notify::new(),
        }
    }

    pub(super) fn defer(&self, runtime: &Runtime, label: String, cleanup: Cleanup) -> Result<()> {
        runtime.validate_effect_label(&label)?;
        self.append(runtime, label, cleanup).map(|_| ())
    }

    // Registration and supply owners pass their already bounded cleanup label.
    pub(super) fn defer_owned(
        self: &Arc<Self>,
        runtime: &Runtime,
        label: String,
        cleanup: Cleanup,
    ) -> Result<OwnedEffect> {
        let id = self.append(runtime, label, cleanup)?;
        Ok(OwnedEffect {
            record: Arc::downgrade(self),
            id,
        })
    }

    fn append(&self, runtime: &Runtime, label: String, cleanup: Cleanup) -> Result<u64> {
        let effect = EffectEntry {
            label,
            cleanup,
            _reservation: self.reserve_entry(runtime)?,
        };
        let mut state = self.state.lock().expect("effect record poisoned");
        if !self.is_open() {
            return Err(MetaError::InvalidInput(
                "effect transaction is already closed".to_owned(),
            ));
        }
        let id = state
            .next_entry
            .checked_add(1)
            .ok_or(MetaError::CapacityExhausted {
                resource: "effect identities",
            })?;
        state.next_entry = id;
        state.effects.insert(id, effect);
        Ok(id)
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    fn reserve_entry(&self, runtime: &Runtime) -> Result<EffectReservation> {
        EffectReservation::reserve(
            &self.effect_budget,
            &runtime.inner.resources.effects,
            "effects",
        )
    }

    // The owner has admitted the entire operation. No other task can see
    // this record or claim it until insertion into the generation.
    fn install_single(
        mut self,
        active: &mut GenerationData,
        reservation: EffectReservation,
        cleanup: Cleanup,
    ) -> Arc<Self> {
        let state = self.state.get_mut().expect("new effect record");
        state.effects.insert(
            1,
            EffectEntry {
                label: self.label.clone(),
                cleanup,
                _reservation: reservation,
            },
        );
        self.open = AtomicBool::new(false);
        let record = Arc::new(self);
        active.effects.insert(record.id, Arc::clone(&record));
        record
    }

    // Only the unique transaction owner closes the setup window. If cleanup
    // has not yet claimed it, no driver can be waiting for this notification.
    fn close(&self, setup: Option<&mut GenerationData>) -> bool {
        let mut state = self.state.lock().expect("effect record poisoned");
        debug_assert!(self.is_open());
        self.open.store(false, Ordering::Release);
        if state.claimed {
            drop(state);
            self.closed.notify_waiters();
            return true;
        }
        if let Some(generation) = setup
            && state.effects.is_empty()
        {
            // A captured Context can outlive this passive activation.
            state.transaction_reservation.take();
            generation.effects.remove(&self.id);
        }
        false
    }

    pub(super) fn try_claim(&self) -> bool {
        let mut state = self.state.lock().expect("effect record poisoned");
        !std::mem::replace(&mut state.claimed, true)
    }

    pub(super) async fn retire(self: &Arc<Self>, runtime: &Runtime) -> CleanupReport {
        if self.run.try_start() {
            self.drive(runtime, true).await;
        }
        self.run.join().await
    }

    async fn drive(self: &Arc<Self>, runtime: &Runtime, retiring: bool) {
        let outcome = std::panic::AssertUnwindSafe(self.run_driver(runtime, retiring))
            .catch_unwind()
            .await;
        if let Err(payload) = outcome {
            let payload_drop_panicked = drop_catching_unwind(payload);
            runtime.mark_terminal_owned("runtime effect cleanup driver panicked");
            self.finish_after_driver_panic(runtime, payload_drop_panicked);
        }
    }

    async fn run_driver(self: &Arc<Self>, runtime: &Runtime, retiring: bool) {
        let (mut effects, transaction_reservation) = loop {
            let closed = self.closed.notified();
            {
                let mut state = self.state.lock().expect("effect record poisoned");
                if !self.is_open() {
                    break (
                        std::mem::take(&mut state.effects),
                        state.transaction_reservation.take(),
                    );
                }
            }
            closed.await;
        };
        let maximum_entries = runtime.inner.limits.payloads.maximum_diagnostic_entries;
        let maximum_bytes = runtime.inner.limits.payloads.maximum_diagnostic_bytes;
        let mut report = CleanupReport::default();
        while let Some((_id, effect)) = effects.pop_last() {
            let EffectEntry {
                label,
                cleanup,
                _reservation,
            } = effect;
            match std::panic::AssertUnwindSafe(async move { cleanup().await })
                .catch_unwind()
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    report.push_bounded(label, error, maximum_entries, maximum_bytes);
                }
                Err(payload) => {
                    let error = if drop_catching_unwind(payload) {
                        "cleanup and panic payload destruction panicked"
                    } else {
                        "cleanup panicked"
                    };
                    report.push_bounded(label, error, maximum_entries, maximum_bytes);
                }
            }
        }
        // Retirement already owns the table and collects this report directly.
        if !retiring {
            runtime.finish_effect_disposal(self, &report);
        }
        drop(transaction_reservation);
        self.run.finish(report);
    }

    fn finish_after_driver_panic(self: &Arc<Self>, runtime: &Runtime, payload_drop_panicked: bool) {
        let (effects, transaction_reservation) = {
            let mut state = self.state.lock().expect("effect record poisoned");
            (
                std::mem::take(&mut state.effects),
                state.transaction_reservation.take(),
            )
        };
        let mut report = CleanupReport::default();
        report.push_bounded(
            self.label.clone(),
            if payload_drop_panicked {
                "effect cleanup driver and panic payload destruction panicked"
            } else {
                "effect cleanup driver panicked"
            },
            runtime.inner.limits.payloads.maximum_diagnostic_entries,
            runtime.inner.limits.payloads.maximum_diagnostic_bytes,
        );
        runtime.finish_effect_disposal(self, &report);
        drop(effects);
        drop(transaction_reservation);
        self.run.finish(report);
    }
}

/// Wrapper-first transaction for one set of reverse-ordered cleanup effects.
///
/// The owning generation observes the wrapper before this value is returned.
/// Dropping an open transaction requests Runtime-owned abort; [`Self::commit`]
/// returns an independently disposable [`EffectHandle`].
pub struct EffectTxn {
    runtime: Runtime,
    record: Arc<EffectRecord>,
    armed: bool,
    autoabort_on_drop: bool,
}

#[derive(Debug)]
pub(crate) struct CallbackLease {
    // Unlike a registry mutex, this lock protects only a callback-local gate.
    // Recovering poison lets unwind containment close the gate after user code
    // panics; no shared Runtime invariant is reconstructed from this state.
    open: Mutex<bool>,
}

impl CallbackLease {
    pub(crate) fn new() -> Self {
        Self {
            open: Mutex::new(true),
        }
    }

    pub(crate) fn close(&self) {
        *self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    }

    pub(crate) fn with_open<T>(
        &self,
        closed: MetaError,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*open {
            return Err(closed);
        }
        operation()
    }
}

/// Callback-lifetime authority to register cleanup on one exact caller generation.
///
/// This value cannot be retargeted and exposes no caller [`Context`] mutation
/// surface. It becomes stale when the callback closes or the caller generation
/// starts retirement.
#[derive(Clone)]
pub struct CallerEffect {
    context: Context,
    cancellation: CancellationToken,
    callback: Arc<CallbackLease>,
}

impl CallerEffect {
    /// Registers one cleanup in the exact caller generation's root ownership.
    ///
    /// Loading callers append to their existing activation transaction. Active
    /// callers retain one immediately committed generation-owned effect.
    pub fn defer(&self, label: impl Into<String>, cleanup: Cleanup) -> Result<()> {
        self.context.defer_callback_effect(
            &self.cancellation,
            &self.callback,
            label.into(),
            cleanup,
        )
    }
}

impl fmt::Debug for CallerEffect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CallerEffect")
            .field("owner", &self.context.owner)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub(super) struct OwnedEffect {
    record: Weak<EffectRecord>,
    id: u64,
}

pub(super) struct EffectRetention {
    _entry: EffectEntry,
}

impl OwnedEffect {
    pub(super) fn detach(&self) -> Option<EffectRetention> {
        let record = self.record.upgrade()?;
        let entry = record
            .state
            .lock()
            .expect("effect record poisoned")
            .effects
            .remove(&self.id)?;
        Some(EffectRetention { _entry: entry })
    }
}

impl EffectTxn {
    /// Adds one cleanup to this open transaction.
    ///
    /// Cleanups execute in reverse registration order. A transaction already
    /// claimed by Fiber retirement remains open to its original setup owner so
    /// that an in-flight setup can still install the exact undo before closing.
    pub fn defer(&mut self, label: impl Into<String>, cleanup: Cleanup) -> Result<()> {
        self.record.defer(&self.runtime, label.into(), cleanup)
    }

    pub(super) fn setup_record(&self) -> Arc<EffectRecord> {
        Arc::clone(&self.record)
    }

    /// Transfers an unexpected-drop cleanup claim to generation rollback.
    ///
    /// Activation uses this before any plugin code can run. Stack unwinding
    /// then closes the setup window but cannot start this oldest record ahead
    /// of later generation-owned children or effects.
    pub(super) fn defer_drop_to_generation_rollback(&mut self) {
        self.autoabort_on_drop = false;
    }

    pub(super) fn close_for_runtime_rollback(mut self) {
        self.record.close(None);
        self.armed = false;
    }

    pub(super) fn commit_setup(mut self, generation: &mut GenerationData) -> Result<()> {
        self.close_for_commit(Some(generation))
    }

    fn close_for_commit(&mut self, setup: Option<&mut GenerationData>) -> Result<()> {
        self.armed = false;
        if self.record.close(setup) {
            return Err(MetaError::StaleContext {
                fiber: self.record.owner.fiber,
                generation: self.record.owner.generation,
            });
        }
        Ok(())
    }

    /// Commits setup ownership without publishing any product contribution.
    ///
    /// If retirement claimed the wrapper first, commit closes the setup window
    /// and returns [`MetaError::StaleContext`]; the Runtime still executes every
    /// installed cleanup.
    pub fn commit(mut self) -> Result<EffectHandle> {
        self.close_for_commit(None)?;
        Ok(EffectHandle {
            runtime: self.runtime.clone(),
            record: Arc::clone(&self.record),
        })
    }

    /// Aborts setup and joins the exact Runtime-owned cleanup run.
    pub async fn abort(mut self) -> CleanupReport {
        self.record.close(None);
        self.armed = false;
        self.runtime.try_start_effect_disposal(&self.record);
        self.record.run.join().await
    }
}

impl fmt::Debug for EffectTxn {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EffectTxn")
            .field("owner", &self.record.owner)
            .field("id", &self.record.id)
            .finish_non_exhaustive()
    }
}

impl Drop for EffectTxn {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        self.record.close(None);
        if self.autoabort_on_drop {
            self.runtime.try_start_effect_disposal(&self.record);
        }
    }
}

/// Cloneable handle that joins one exact, idempotent effect cleanup run.
#[derive(Clone)]
pub struct EffectHandle {
    pub(super) runtime: Runtime,
    pub(super) record: Arc<EffectRecord>,
}

impl EffectHandle {
    /// Requests disposal once and joins its bounded cleanup report.
    ///
    /// Once this future is first polled, the cleanup driver remains
    /// Runtime-owned if the caller drops the future.
    pub async fn dispose(&self) -> CleanupReport {
        self.start_disposal();
        self.record.run.join().await
    }

    pub(super) fn start_disposal(&self) -> bool {
        self.runtime.try_start_effect_disposal(&self.record)
    }
}

impl fmt::Debug for EffectHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EffectHandle")
            .field("owner", &self.record.owner)
            .field("id", &self.record.id)
            .finish_non_exhaustive()
    }
}

impl Runtime {
    pub(super) fn begin_effect(&self, owner: Owner, label: String) -> Result<EffectTxn> {
        let _runtime_admission = self.begin_admission()?;
        let state = self.inner.state.lock().expect("runtime state poisoned");
        let mut data = owner.active_in(&state.fibers)?;
        self.install_effect(
            owner,
            label,
            data.active.as_mut().expect("active Fiber has a generation"),
        )
    }

    pub(super) fn install_effect(
        &self,
        owner: Owner,
        label: String,
        active: &mut GenerationData,
    ) -> Result<EffectTxn> {
        let record = Arc::new(self.prepare_effect(owner, label, active)?);
        active.effects.insert(record.id, Arc::clone(&record));
        Ok(EffectTxn {
            runtime: self.clone(),
            record,
            armed: true,
            autoabort_on_drop: true,
        })
    }

    fn prepare_effect(
        &self,
        owner: Owner,
        label: String,
        active: &GenerationData,
    ) -> Result<EffectRecord> {
        let reservation = EffectReservation::reserve(
            &active.effect_transaction_budget,
            &self.inner.resources.effect_transactions,
            "effect transactions",
        )?;
        let id = self
            .inner
            .next_effect
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| MetaError::CapacityExhausted {
                resource: "effect identities",
            })?
            + 1;
        Ok(EffectRecord::new(
            id,
            owner,
            label,
            Arc::clone(&active.effect_budget),
            reservation,
        ))
    }

    // The outer operation owns Runtime admission and the bounded label.
    pub(super) fn defer_active(
        &self,
        owner: Owner,
        label: String,
        cleanup: Cleanup,
    ) -> Result<EffectHandle> {
        let state = self.inner.state.lock().expect("runtime state poisoned");
        let mut data = owner.active_in(&state.fibers)?;
        let active = data.active.as_mut().expect("active Fiber has a generation");
        self.install_single_effect(owner, active, label, cleanup)
    }

    pub(super) fn install_single_effect(
        &self,
        owner: Owner,
        active: &mut GenerationData,
        label: String,
        cleanup: Cleanup,
    ) -> Result<EffectHandle> {
        let record = self.prepare_effect(owner, label, active)?;
        let entry = record.reserve_entry(self)?;
        Ok(EffectHandle {
            runtime: self.clone(),
            record: record.install_single(active, entry, cleanup),
        })
    }

    pub(super) fn validate_effect_label(&self, label: &str) -> Result<()> {
        rsi_counters::observe!(Budgets);
        if label.len() > self.inner.limits.payloads.maximum_diagnostic_bytes {
            return Err(MetaError::InvalidInput(
                "effect label exceeds the configured diagnostic byte limit".to_owned(),
            ));
        }
        Ok(())
    }

    fn try_start_effect_disposal(&self, record: &Arc<EffectRecord>) -> bool {
        if record.run.started.load(Ordering::Acquire) {
            return false;
        }
        let owner = record.owner;
        let Ok(fiber) = self.owner_fiber(owner) else {
            return false;
        };
        let data = fiber.data.lock().expect("fiber state poisoned");
        let present = data.generation == owner.generation
            && data.active.as_ref().is_some_and(|active| {
                active
                    .effects
                    .get(&record.id)
                    .is_some_and(|current| Arc::ptr_eq(current, record))
            });
        if !present || !record.try_claim() {
            return false;
        }
        drop(data);
        if record.run.try_start() {
            let record = Arc::clone(record);
            let runtime = self.clone();
            self.execution().spawn_detached(async move {
                record.drive(&runtime, false).await;
            });
        }
        true
    }

    fn finish_effect_disposal(&self, record: &Arc<EffectRecord>, report: &CleanupReport) {
        let owner = record.owner;
        let Ok(fiber) = self.owner_fiber(owner) else {
            return;
        };
        let mut data = fiber.data.lock().expect("fiber state poisoned");
        if data.generation != owner.generation {
            return;
        }
        let Some(active) = data.active.as_mut() else {
            return;
        };
        if active
            .effects
            .get(&record.id)
            .is_some_and(|current| Arc::ptr_eq(current, record))
        {
            active.effects.remove(&record.id);
            active.retired_owned_report.extend_bounded(
                report.clone(),
                self.inner.limits.payloads.maximum_diagnostic_entries,
                self.inner.limits.payloads.maximum_diagnostic_bytes,
            );
        }
    }
}

impl Context {
    pub(crate) fn callback_caller_effect(
        &self,
        cancellation: CancellationToken,
        callback: Arc<CallbackLease>,
    ) -> Option<CallerEffect> {
        self.owner.map(|_| CallerEffect {
            context: self.clone(),
            cancellation,
            callback,
        })
    }

    pub(crate) fn validate_callback_view(&self, cancellation: &CancellationToken) -> Result<()> {
        let Some(owner) = self.owner else {
            return if cancellation.is_cancelled() {
                Err(MetaError::Cancelled)
            } else {
                Ok(())
            };
        };
        let stale = || MetaError::StaleContext {
            fiber: owner.fiber,
            generation: owner.generation,
        };
        if cancellation.is_cancelled() {
            return Err(stale());
        }
        let fiber = self.runtime.owner_fiber(owner).map_err(|_| stale())?;
        let data = fiber.data.lock().expect("fiber state poisoned");
        if cancellation.is_cancelled()
            || data.generation != owner.generation
            || !matches!(data.state, FiberState::Loading | FiberState::Active)
        {
            return Err(stale());
        }
        Ok(())
    }

    fn defer_callback_effect(
        &self,
        cancellation: &CancellationToken,
        callback: &CallbackLease,
        label: String,
        cleanup: Cleanup,
    ) -> Result<()> {
        let owner = self
            .owner
            .expect("CallerEffect always has an owned Context");
        let stale = || MetaError::StaleContext {
            fiber: owner.fiber,
            generation: owner.generation,
        };
        callback.with_open(stale(), || {
            if cancellation.is_cancelled() {
                return Err(stale());
            }
            let _runtime_admission = self.runtime.begin_admission()?;
            self.runtime.validate_effect_label(&label)?;
            let fiber = self.runtime.owner_fiber(owner).map_err(|_| stale())?;
            let mut data = fiber.data.lock().expect("fiber state poisoned");
            if cancellation.is_cancelled()
                || data.generation != owner.generation
                || !matches!(data.state, FiberState::Loading | FiberState::Active)
            {
                return Err(stale());
            }

            if matches!(data.state, FiberState::Loading) {
                let setup = self
                    .setup_effect
                    .as_ref()
                    .filter(|setup| setup.is_open())
                    .ok_or_else(stale)?;
                if cancellation.is_cancelled() {
                    return Err(stale());
                }
                return setup.append(&self.runtime, label, cleanup).map(|_| ());
            }

            let active = data.active.as_mut().expect("active Fiber has a generation");
            let record = self.runtime.prepare_effect(owner, label, active)?;
            let entry = record.reserve_entry(&self.runtime)?;
            if cancellation.is_cancelled() {
                return Err(stale());
            }
            record.install_single(active, entry, cleanup);
            Ok(())
        })
    }
}
