#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

#[derive(Debug)]
pub(super) struct GenerationEffects {
    pub(super) fiber: Weak<Fiber>,
    pub(super) retiring: AtomicBool,
    pub(super) entries: AtomicUsize,
    pub(super) transactions: AtomicUsize,
    runtime: Arc<limits::EffectLedgers>,
}

impl GenerationEffects {
    pub(super) fn new(runtime: &Runtime, fiber: &Arc<Fiber>) -> Self {
        Self {
            fiber: Arc::downgrade(fiber),
            retiring: AtomicBool::new(false),
            entries: AtomicUsize::new(0),
            transactions: AtomicUsize::new(0),
            runtime: Arc::clone(&runtime.inner.resources.effects),
        }
    }
}

type EntryReservation = EffectReservation<false>;
type TransactionReservation = EffectReservation<true>;

struct EffectReservation<const TRANSACTION: bool> {
    generation: Arc<GenerationEffects>,
}

impl<const TRANSACTION: bool> EffectReservation<TRANSACTION> {
    fn counters(generation: &GenerationEffects) -> (&AtomicUsize, &ResourceLedger) {
        if TRANSACTION {
            (&generation.transactions, &generation.runtime.transactions)
        } else {
            (&generation.entries, &generation.runtime.entries)
        }
    }

    fn reserve(
        generation: &Arc<GenerationEffects>,
        runtime: &Runtime,
        first: bool,
    ) -> Result<Self> {
        let topology = &runtime.inner.limits.topology;
        let (limit, resource) = if TRANSACTION {
            (
                topology.maximum_effect_transactions_per_fiber,
                "effect transactions",
            )
        } else {
            (topology.maximum_effects_per_fiber, "effects")
        };
        let (current, ledger) = Self::counters(generation);
        if first {
            // Runtime construction requires nonzero limits. Only the private
            // activation transaction and its first serialized append start empty.
            debug_assert_eq!(current.load(Ordering::Relaxed), 0);
            current.store(1, Ordering::Release);
        } else {
            rsi_counters::observe!(Budgets);
            current
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                    (count < limit).then(|| count + 1)
                })
                .map_err(|_| {
                    ledger.record_rejection();
                    MetaError::CapacityExhausted { resource }
                })?;
        }
        if !ledger.try_charge(1) {
            current.fetch_sub(1, Ordering::AcqRel);
            return Err(MetaError::CapacityExhausted { resource });
        }
        Ok(Self {
            generation: Arc::clone(generation),
        })
    }
}

impl<const TRANSACTION: bool> Drop for EffectReservation<TRANSACTION> {
    fn drop(&mut self) {
        let (current, ledger) = Self::counters(&self.generation);
        let previous = current.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "generation effect budget underflow");
        ledger.release(1);
    }
}

pub(super) enum EffectCleanup {
    // A single active undo uses its transaction label.
    Callback(Option<Cow<'static, str>>, Cleanup),
    Registration(Arc<ownership::RegistrationRemoval>),
    LocalSupply(Arc<LocalBinding>),
    SetupSupply(&'static str, Arc<supplies::SetupSupply>),
    ActiveSupply(supplies::Supplied),
}

struct EffectEntry {
    cleanup: EffectCleanup,
    _reservation: EntryReservation,
}

type EffectEntries = Vec<(u64, Option<EffectEntry>)>;

pub(super) struct EffectRecordState {
    claimed: bool,
    activation: bool,
    transaction_reservation: Option<TransactionReservation>,
    next_entry: u64,
    effects: EffectEntries,
    queued: usize,
}

fn pop_effect(entries: &mut EffectEntries) -> Option<EffectEntry> {
    while let Some((_, entry)) = entries.pop() {
        if entry.is_some() {
            return entry;
        }
    }
    None
}

async fn cleanup_error(
    operation: impl Future<Output = std::result::Result<(), String>>,
) -> Option<Cow<'static, str>> {
    match std::panic::AssertUnwindSafe(operation).catch_unwind().await {
        Ok(Ok(())) => None,
        Ok(Err(error)) => Some(Cow::Owned(error)),
        Err(payload) => Some(Cow::Borrowed(if drop_catching_unwind(payload) {
            "cleanup and panic payload destruction panicked"
        } else {
            "cleanup panicked"
        })),
    }
}

impl EffectRecordState {
    fn reserve(&self, runtime: &Runtime) -> Result<(u64, EntryReservation)> {
        let id = self
            .next_entry
            .checked_add(1)
            .ok_or(MetaError::CapacityExhausted {
                resource: "effect identities",
            })?;
        let transaction = self
            .transaction_reservation
            .as_ref()
            .expect("open transaction owns its reservation");
        // This record is the sole transaction until publication. Under its
        // lock, ID 1 proves no previous cleanup could still hold an entry.
        let first = id == 1 && self.activation;
        let reservation = EntryReservation::reserve(&transaction.generation, runtime, first)?;
        Ok((id, reservation))
    }

    fn push(&mut self, (id, reservation): (u64, EntryReservation), cleanup: EffectCleanup) -> u64 {
        let effect = EffectEntry {
            cleanup,
            _reservation: reservation,
        };
        self.next_entry = id;
        self.effects.push((id, Some(effect)));
        self.queued += 1;
        id
    }

    pub(super) fn reserve_storage(&mut self, additional: usize) {
        self.effects.reserve(additional);
    }

    pub(super) fn append_local(
        &mut self,
        runtime: &Runtime,
        binding: &Arc<LocalBinding>,
    ) -> Result<()> {
        let entry = self.reserve(runtime)?;
        self.push(entry, EffectCleanup::LocalSupply(Arc::clone(binding)));
        Ok(())
    }

    fn drain(&mut self) -> (EffectEntries, Option<TransactionReservation>) {
        self.queued = 0;
        (
            std::mem::take(&mut self.effects),
            self.transaction_reservation.take(),
        )
    }
}

pub(super) struct EffectRecord {
    generation: Weak<GenerationEffects>,
    id: u64,
    owner: Owner,
    label: Cow<'static, str>,
    run: SharedRun<CleanupReport>,
    open: AtomicBool,
    state: Mutex<EffectRecordState>,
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
            queued_entries: state.queued,
        }
    }

    fn new(
        id: u64,
        owner: Owner,
        label: Cow<'static, str>,
        transaction_reservation: TransactionReservation,
        activation: bool,
    ) -> Self {
        Self {
            generation: Arc::downgrade(&transaction_reservation.generation),
            id,
            owner,
            label,
            run: SharedRun::default(),
            open: AtomicBool::new(true),
            state: Mutex::new(EffectRecordState {
                claimed: false,
                activation,
                transaction_reservation: Some(transaction_reservation),
                next_entry: 0,
                effects: Vec::new(),
                queued: 0,
            }),
        }
    }

    pub(super) fn defer(
        &self,
        runtime: &Runtime,
        label: Cow<'static, str>,
        cleanup: Cleanup,
    ) -> Result<()> {
        runtime.validate_effect_label(&label)?;
        self.append(runtime, EffectCleanup::Callback(Some(label), cleanup))
            .map(|_| ())
    }

    pub(super) fn defer_owned(
        self: &Arc<Self>,
        runtime: &Runtime,
        cleanup: EffectCleanup,
    ) -> Result<OwnedEffect> {
        let id = self.append(runtime, cleanup)?;
        Ok(OwnedEffect {
            record: Arc::downgrade(self),
            id,
        })
    }

    fn append(&self, runtime: &Runtime, cleanup: EffectCleanup) -> Result<u64> {
        let mut state = self.open_entries()?;
        let entry = state.reserve(runtime)?;
        Ok(state.push(entry, cleanup))
    }

    pub(super) fn open_entries(&self) -> Result<MutexGuard<'_, EffectRecordState>> {
        let state = self.state.lock().expect("effect record poisoned");
        if !self.is_open() {
            return Err(MetaError::InvalidInput(
                "effect transaction is already closed".to_owned(),
            ));
        }
        Ok(state)
    }

    // Setup closes at publication. Its generation stays live until the
    // Fiber claims cleanup, independently of the lifetime of this record.
    pub(super) fn live_generation(&self) -> Option<&Weak<GenerationEffects>> {
        rsi_counters::observe!(Verification);
        let generation = self.generation.upgrade()?;
        (!generation.retiring.load(Ordering::Acquire)).then_some(&self.generation)
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    // The owner has admitted the entire operation. No other task can see
    // this record or claim it until insertion into the generation.
    fn install_single(
        mut self,
        active: &mut GenerationData,
        reservation: EntryReservation,
        cleanup: EffectCleanup,
    ) -> Arc<Self> {
        let state = self.state.get_mut().expect("new effect record");
        state.effects = vec![(
            1,
            Some(EffectEntry {
                cleanup,
                _reservation: reservation,
            }),
        )];
        state.queued = 1;
        self.open = AtomicBool::new(false);
        let record = Arc::new(self);
        active.transactions.insert(record.id, Arc::clone(&record));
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
            self.run.changed.notify_waiters();
            return true;
        }
        if let Some(generation) = setup {
            // No more appends. Release spare storage from temporary registrations.
            if state.next_entry > state.queued as u64 {
                state.effects.shrink_to_fit();
            }
            if state.queued == 0 {
                // A captured Context can outlive this passive activation.
                state.transaction_reservation.take();
                generation.setup_effect = None;
            }
        }
        false
    }

    pub(super) fn claim_setup(&self) {
        // Only an open setup can race its owner's commit after retirement takes the table.
        if self.is_open() {
            self.state.lock().expect("effect record poisoned").claimed = true;
        }
    }

    fn claim_disposal(&self) -> Option<Arc<Fiber>> {
        if self.run.started.load(Ordering::Acquire) {
            return None;
        }
        let owner = self.owner;
        rsi_counters::observe!(Verification);
        let fiber = self.generation.upgrade()?.fiber.upgrade()?;
        let data = owner.generation_on(&fiber).ok()?;
        // Only closed records reach this path. Claim the shared run before
        // retirement can take the effect table, then release the owner guard.
        if !data
            .active
            .as_ref()
            .is_some_and(|active| active.transactions.contains_key(&self.id))
            || !self.run.try_start()
        {
            return None;
        }
        drop(data);
        Some(fiber)
    }

    pub(super) async fn retire(self: &Arc<Self>, runtime: &Runtime) -> CleanupReport {
        if self.run.try_start() {
            self.drive(runtime, None).await;
        }
        self.run.join().await
    }

    async fn drive(&self, runtime: &Runtime, owner: Option<&Fiber>) {
        let outcome = std::panic::AssertUnwindSafe(self.run_driver(runtime, owner))
            .catch_unwind()
            .await;
        if let Err(payload) = outcome {
            let payload_drop_panicked = drop_catching_unwind(payload);
            runtime.mark_terminal_owned("runtime effect cleanup driver panicked");
            self.finish_after_driver_panic(runtime, owner, payload_drop_panicked);
        }
    }

    async fn run_driver(&self, runtime: &Runtime, owner: Option<&Fiber>) {
        let (mut effects, transaction_reservation) = loop {
            let closed = {
                let mut state = self.state.lock().expect("effect record poisoned");
                if !self.is_open() {
                    break state.drain();
                }
                // Close takes this guard. Arm its wake before releasing it.
                self.run.changed.notified()
            };
            closed.await;
        };
        let maximum_entries = runtime.inner.limits.payloads.maximum_diagnostic_entries;
        let maximum_bytes = runtime.inner.limits.payloads.maximum_diagnostic_bytes;
        let mut report = CleanupReport::default();
        while let Some(effect) = pop_effect(&mut effects) {
            let EffectEntry {
                cleanup,
                _reservation,
            } = effect;
            let failure = match cleanup {
                EffectCleanup::Callback(label, run) => cleanup_error(async move { run().await })
                    .await
                    .map(|error| (label, error)),
                EffectCleanup::Registration(removal) => cleanup_error(removal.cleanup())
                    .await
                    .map(|error| (Some(removal.cleanup_label.clone()), error)),
                EffectCleanup::LocalSupply(binding) => cleanup_error(async move {
                    drop(binding);
                    Ok(())
                })
                .await
                .map(|error| (Some(Cow::Borrowed("withdraw Local service")), error)),
                EffectCleanup::SetupSupply(label, service) => {
                    cleanup_error(service.run_from_effect())
                        .await
                        .map(|error| (Some(Cow::Borrowed(label)), error))
                }
                EffectCleanup::ActiveSupply(service) => cleanup_error(async move {
                    if owner.is_none() {
                        service.retire()
                    } else {
                        Box::pin(service.withdraw(runtime)).await
                    }
                })
                .await
                .map(|error| (None, error)),
            };
            let Some((label, error)) = failure else {
                continue;
            };
            let label = label.unwrap_or_else(|| self.label.clone()).into_owned();
            report.push_bounded(
                diagnostics::bound_owned(label, maximum_bytes),
                error,
                maximum_entries,
                maximum_bytes,
            );
        }
        self.complete(runtime, owner, report, transaction_reservation);
    }

    fn complete(
        &self,
        runtime: &Runtime,
        owner: Option<&Fiber>,
        report: CleanupReport,
        transaction: Option<TransactionReservation>,
    ) {
        runtime.finish_effect_disposal(owner, self.id, &report);
        drop(transaction);
        self.run.finish(report);
    }

    fn finish_after_driver_panic(
        &self,
        runtime: &Runtime,
        owner: Option<&Fiber>,
        payload_drop_panicked: bool,
    ) {
        let (effects, transaction_reservation) = {
            let mut state = self.state.lock().expect("effect record poisoned");
            state.drain()
        };
        let mut report = CleanupReport::default();
        report.push_bounded(
            diagnostics::bound_owned(
                self.label.to_string(),
                runtime.inner.limits.payloads.maximum_diagnostic_bytes,
            ),
            if payload_drop_panicked {
                "effect cleanup driver and panic payload destruction panicked"
            } else {
                "effect cleanup driver panicked"
            },
            runtime.inner.limits.payloads.maximum_diagnostic_entries,
            runtime.inner.limits.payloads.maximum_diagnostic_bytes,
        );
        runtime.finish_effect_disposal(owner, self.id, &report);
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
    pub fn defer(&self, label: impl Into<Cow<'static, str>>, cleanup: Cleanup) -> Result<()> {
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
        let mut state = record.state.lock().expect("effect record poisoned");
        let index = state
            .effects
            .binary_search_by_key(&self.id, |(id, _)| *id)
            .ok()?;
        let entry = state.effects[index].1.take()?;
        // Keep keys ordered for lookup. Reclaim gaps in batches so out-of-order
        // withdrawal neither shifts the tail each time nor pins past entries.
        state.queued -= 1;
        if state.queued <= state.effects.len() / 2 {
            state.effects.retain(|(_, entry)| entry.is_some());
            if !record.is_open() {
                state.effects.shrink_to_fit();
            }
        }
        Some(EffectRetention { _entry: entry })
    }
}

impl EffectTxn {
    /// Adds one cleanup to this open transaction.
    ///
    /// Cleanups execute in reverse registration order. A transaction already
    /// claimed by Fiber retirement remains open to its original setup owner so
    /// that an in-flight setup can still install the exact undo before closing.
    pub fn defer(&mut self, label: impl Into<Cow<'static, str>>, cleanup: Cleanup) -> Result<()> {
        self.record.defer(&self.runtime, label.into(), cleanup)
    }

    pub(super) fn setup_record(&self) -> Arc<EffectRecord> {
        Arc::clone(&self.record)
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
        self.runtime.try_start_effect_disposal(&self.record);
        self.record.run.join().await
    }

    // The caller ran the sole synchronous undo before claiming its wrapper.
    // If retirement already owns the record it will collect the same result.
    pub(super) fn finish_registration(&self, removal: &ownership::RegistrationRemoval) -> bool {
        let Some(fiber) = self.record.claim_disposal() else {
            return false;
        };
        let (entries, transaction) = self
            .record
            .state
            .lock()
            .expect("effect record poisoned")
            .drain();
        drop(entries);
        self.record.complete(
            &self.runtime,
            Some(&fiber),
            removal.completed_report(),
            transaction,
        );
        true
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
    pub(super) fn begin_effect(&self, owner: Owner, label: Cow<'static, str>) -> Result<EffectTxn> {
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
        label: Cow<'static, str>,
        active: &mut GenerationData,
    ) -> Result<EffectTxn> {
        let record = Arc::new(self.prepare_effect(owner, label, active)?);
        if active.published {
            active.transactions.insert(record.id, Arc::clone(&record));
        } else {
            // This oldest record belongs to generation rollback even if
            // activation unwinds. Children and later effects must retire first.
            active.setup_effect = Some(Arc::clone(&record));
        }
        Ok(EffectTxn {
            runtime: self.clone(),
            record,
            armed: true,
            autoabort_on_drop: active.published,
        })
    }

    fn prepare_effect(
        &self,
        owner: Owner,
        label: Cow<'static, str>,
        active: &GenerationData,
    ) -> Result<EffectRecord> {
        let activation = !active.published;
        let reservation = TransactionReservation::reserve(&active.effect_owner, self, activation)?;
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
        Ok(EffectRecord::new(id, owner, label, reservation, activation))
    }

    // The outer operation owns Runtime admission.
    pub(super) fn defer_active(
        &self,
        owner: Owner,
        label: Cow<'static, str>,
        cleanup: EffectCleanup,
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
        label: Cow<'static, str>,
        cleanup: EffectCleanup,
    ) -> Result<EffectHandle> {
        let record = self.prepare_effect(owner, label, active)?;
        let entry = EntryReservation::reserve(&active.effect_owner, self, false)?;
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
        let Some(fiber) = record.claim_disposal() else {
            return false;
        };
        let record = Arc::clone(record);
        let runtime = self.clone();
        self.execution().spawn_detached(async move {
            record.drive(&runtime, Some(&fiber)).await;
        });
        true
    }

    fn finish_effect_disposal(&self, owner: Option<&Fiber>, id: u64, report: &CleanupReport) {
        // IDs are unique to the Runtime. If retirement took the record,
        // it joins the same run and adds this report itself.
        let Some(fiber) = owner else { return };
        let mut data = fiber.data.lock().expect("fiber state poisoned");
        let Some(active) = data.active.as_mut() else {
            return;
        };
        if active.transactions.remove(&id).is_some() && !report.is_clean() {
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
        label: Cow<'static, str>,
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
                return setup
                    .append(&self.runtime, EffectCleanup::Callback(Some(label), cleanup))
                    .map(|_| ());
            }

            let active = data.active.as_mut().expect("active Fiber has a generation");
            let record = self.runtime.prepare_effect(owner, label, active)?;
            let entry = EntryReservation::reserve(&active.effect_owner, &self.runtime, false)?;
            if cancellation.is_cancelled() {
                return Err(stale());
            }
            record.install_single(active, entry, EffectCleanup::Callback(None, cleanup));
            Ok(())
        })
    }
}
