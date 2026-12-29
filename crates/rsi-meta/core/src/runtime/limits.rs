use crate::{MetaError, Result};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

/// Hard ceiling for any deadline accepted by core.
pub const MAXIMUM_OPERATION_DEADLINE: Duration = Duration::from_hours(24);
/// Hard ceiling that keeps downstream JSON serialization within a bounded stack depth.
pub const MAXIMUM_JSON_DEPTH: usize = 128;
/// Hard ceiling for one synchronous nested Waterfall continuation chain.
pub const MAXIMUM_WATERFALL_LISTENERS_PER_SLOT: usize = 256;

/// Registry and ownership bounds enforced by one Runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TopologyLimits {
    /// Maximum reserved and registered Fibers.
    pub maximum_fibers: usize,
    /// Maximum simultaneously retained stable composition positions, including caller handles.
    pub maximum_composition_positions: usize,
    /// Maximum parent/child depth, counting the first root Fiber as one.
    pub maximum_fiber_depth: usize,
    /// Maximum staged and published service providers.
    pub maximum_services: usize,
    /// Maximum retained requirement edges.
    pub maximum_dependency_edges: usize,
    /// Maximum exact requirements selected by one prepared Fiber attempt.
    pub maximum_requirements_per_fiber: usize,
    /// Maximum effect-owned event listeners.
    pub maximum_event_listeners: usize,
    /// Maximum synchronous Waterfall middleware retained in one exact event slot.
    pub maximum_waterfall_listeners_per_slot: usize,
    /// Maximum cleanup effects owned by one Fiber generation.
    pub maximum_effects_per_fiber: usize,
    /// Maximum cleanup effects retained across the Runtime.
    pub maximum_effects: usize,
    /// Maximum open or committed effect transactions owned by one Fiber generation.
    pub maximum_effect_transactions_per_fiber: usize,
    /// Maximum open or committed effect transactions retained across the Runtime.
    pub maximum_effect_transactions: usize,
    /// Maximum isolation entries retained by one Context.
    pub maximum_context_entries: usize,
    /// Maximum unique Runtime-issued capability entries.
    pub maximum_capability_entries: usize,
    /// Maximum capabilities carried by one Message.
    pub maximum_capabilities_per_message: usize,
    /// Maximum capability references retained in call queues across the Runtime.
    pub maximum_queued_capability_references: usize,
}

impl Default for TopologyLimits {
    fn default() -> Self {
        Self {
            maximum_fibers: 4_096,
            maximum_composition_positions: 16_384,
            maximum_fiber_depth: 256,
            maximum_services: 4_096,
            maximum_dependency_edges: 65_536,
            maximum_requirements_per_fiber: 256,
            maximum_event_listeners: 16_384,
            maximum_waterfall_listeners_per_slot: 256,
            maximum_effects_per_fiber: 4_096,
            maximum_effects: 65_536,
            maximum_effect_transactions_per_fiber: 4_096,
            maximum_effect_transactions: 65_536,
            maximum_context_entries: 256,
            maximum_capability_entries: 65_536,
            maximum_capabilities_per_message: 256,
            maximum_queued_capability_references: 65_536,
        }
    }
}

/// Encoded and retained payload bounds enforced by one Runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PayloadLimits {
    /// Maximum UTF-8 bytes in one factory, service, contract, or event identifier.
    pub maximum_identifier_bytes: usize,
    /// Maximum trusted retained-byte declaration for one opaque prepared state.
    pub maximum_prepared_state_bytes: usize,
    /// Maximum opaque Message bytes or compact JSON-encoded event bytes.
    pub maximum_message_bytes: usize,
    /// Maximum compact JSON-encoded bytes in input or normalized configuration.
    pub maximum_config_bytes: usize,
    /// Maximum identity, desired and normalized configuration, requirement
    /// metadata, and prepared-state bytes retained by Fibers and proofs.
    pub maximum_retained_plugin_bytes: usize,
    /// Maximum logical isolation-key bytes retained by one Context.
    pub maximum_context_bytes: usize,
    /// Maximum logical Message bytes queued across the Runtime.
    pub maximum_buffered_message_bytes: usize,
    /// Maximum nesting depth in one retained JSON value, up to [`MAXIMUM_JSON_DEPTH`].
    pub maximum_json_depth: usize,
    /// Maximum scalar, array, and object nodes in one retained JSON value.
    pub maximum_json_nodes: usize,
    /// Maximum diagnostic entries retained in one report.
    pub maximum_diagnostic_entries: usize,
    /// Maximum UTF-8 bytes retained in one diagnostic report.
    pub maximum_diagnostic_bytes: usize,
}

impl PayloadLimits {
    pub(super) fn check_identifier(&self, kind: &str, bytes: usize) -> Result<()> {
        if rsi_counters::observe!(Budgets, bytes > self.maximum_identifier_bytes) {
            return Err(MetaError::InvalidInput(format!(
                "{kind} identifier exceeds the configured byte limit"
            )));
        }
        Ok(())
    }
}

impl Default for PayloadLimits {
    fn default() -> Self {
        Self {
            maximum_identifier_bytes: 256,
            maximum_prepared_state_bytes: 256 * 1024,
            maximum_message_bytes: 1024 * 1024,
            maximum_config_bytes: 1024 * 1024,
            maximum_retained_plugin_bytes: 64 * 1024 * 1024,
            maximum_context_bytes: 1024 * 1024,
            maximum_buffered_message_bytes: 64 * 1024 * 1024,
            maximum_json_depth: 128,
            maximum_json_nodes: 65_536,
            maximum_diagnostic_entries: 256,
            maximum_diagnostic_bytes: 64 * 1024,
        }
    }
}

/// Concurrent-work and channel bounds enforced by one Runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionLimits {
    /// Maximum configuration preparations executing concurrently.
    pub maximum_concurrent_preparations: usize,
    /// Maximum distinct Fibers reconciling concurrently.
    pub maximum_concurrent_reconciliations: usize,
    /// Maximum admitted live service calls.
    pub maximum_concurrent_service_calls: usize,
    /// Bounded capacity of each request or ordinary response channel.
    pub channel_capacity: usize,
    /// Maximum send futures waiting to atomically enter a Message channel.
    pub maximum_pending_message_sends: usize,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            maximum_concurrent_preparations: 32,
            maximum_concurrent_reconciliations: 32,
            maximum_concurrent_service_calls: 1_024,
            channel_capacity: 32,
            maximum_pending_message_sends: 65_536,
        }
    }
}

/// Operation deadlines enforced by one Runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeadlineLimits {
    /// Absolute wait deadline for one admitted async application or reconfiguration caller.
    pub transition: Duration,
    /// Complete service-stream deadline from admission.
    pub service_call: Duration,
    /// Maximum time one shutdown caller waits for the persistent shutdown run.
    pub shutdown_wait: Duration,
}

impl Default for DeadlineLimits {
    fn default() -> Self {
        Self {
            transition: Duration::from_secs(30),
            service_call: Duration::from_mins(1),
            shutdown_wait: Duration::from_secs(90),
        }
    }
}

/// Immutable capacity and deadline policy enforced by one Runtime.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeLimits {
    /// Registry and ownership bounds.
    pub topology: TopologyLimits,
    /// Encoded and retained payload bounds.
    pub payloads: PayloadLimits,
    /// Concurrent-work and channel bounds.
    pub execution: ExecutionLimits,
    /// Operation deadlines.
    pub deadlines: DeadlineLimits,
}

pub(super) struct ValidatedRuntimeLimits {
    policy: RuntimeLimits,
    pub(super) maximum_attempt_bytes: usize,
}

impl ValidatedRuntimeLimits {
    pub(super) fn new(policy: RuntimeLimits) -> Result<Self> {
        let maximum_attempt_bytes = Self::validate(&policy)?;
        Ok(Self {
            policy,
            maximum_attempt_bytes,
        })
    }

    pub(super) fn validate(limits: &RuntimeLimits) -> Result<usize> {
        rsi_counters::observe!(Verification);
        validate_nonzero(limits)?;
        let maximum_attempt_bytes = validate_relationships(limits)?;
        validate_tokio_bounds(limits)?;
        validate_deadlines(limits)?;
        Ok(maximum_attempt_bytes)
    }
}

impl Deref for ValidatedRuntimeLimits {
    type Target = RuntimeLimits;

    fn deref(&self) -> &Self::Target {
        &self.policy
    }
}

fn validate_nonzero(limits: &RuntimeLimits) -> Result<()> {
    let topology = &limits.topology;
    let payloads = &limits.payloads;
    let execution = &limits.execution;
    let capacities = [
        topology.maximum_fibers,
        topology.maximum_composition_positions,
        topology.maximum_fiber_depth,
        topology.maximum_services,
        topology.maximum_dependency_edges,
        topology.maximum_requirements_per_fiber,
        topology.maximum_event_listeners,
        topology.maximum_waterfall_listeners_per_slot,
        topology.maximum_effects_per_fiber,
        topology.maximum_effects,
        topology.maximum_effect_transactions_per_fiber,
        topology.maximum_effect_transactions,
        topology.maximum_context_entries,
        topology.maximum_capability_entries,
        topology.maximum_capabilities_per_message,
        topology.maximum_queued_capability_references,
        payloads.maximum_identifier_bytes,
        payloads.maximum_prepared_state_bytes,
        payloads.maximum_message_bytes,
        payloads.maximum_config_bytes,
        payloads.maximum_retained_plugin_bytes,
        payloads.maximum_context_bytes,
        payloads.maximum_buffered_message_bytes,
        payloads.maximum_json_depth,
        payloads.maximum_json_nodes,
        payloads.maximum_diagnostic_entries,
        payloads.maximum_diagnostic_bytes,
        execution.maximum_concurrent_preparations,
        execution.maximum_concurrent_reconciliations,
        execution.maximum_concurrent_service_calls,
        execution.channel_capacity,
        execution.maximum_pending_message_sends,
    ];
    let deadlines = [
        limits.deadlines.transition,
        limits.deadlines.service_call,
        limits.deadlines.shutdown_wait,
    ];
    if capacities.contains(&0) || deadlines.iter().any(Duration::is_zero) {
        return Err(MetaError::InvalidInput(
            "runtime capacity limits and deadlines must be nonzero".to_owned(),
        ));
    }
    Ok(())
}

fn validate_relationships(limits: &RuntimeLimits) -> Result<usize> {
    let payloads = &limits.payloads;
    if limits.topology.maximum_waterfall_listeners_per_slot > MAXIMUM_WATERFALL_LISTENERS_PER_SLOT {
        return Err(MetaError::InvalidInput(format!(
            "Waterfall listener limit exceeds the implementation maximum of {MAXIMUM_WATERFALL_LISTENERS_PER_SLOT}"
        )));
    }
    if payloads.maximum_json_depth > MAXIMUM_JSON_DEPTH {
        return Err(MetaError::InvalidInput(format!(
            "JSON depth limit exceeds the implementation maximum of {MAXIMUM_JSON_DEPTH}"
        )));
    }
    let two_identifiers = payloads
        .maximum_identifier_bytes
        .checked_mul(2)
        .ok_or_else(|| MetaError::InvalidInput("plugin identity limits overflow".to_owned()))?;
    let maximum_requirement_bytes = two_identifiers
        .checked_add(std::mem::size_of::<crate::ContractVersion>())
        .and_then(|bytes| bytes.checked_mul(limits.topology.maximum_requirements_per_fiber))
        .ok_or_else(|| MetaError::InvalidInput("requirement payload limits overflow".to_owned()))?;
    let maximum_attempt_bytes = payloads
        .maximum_config_bytes
        .checked_add(payloads.maximum_prepared_state_bytes)
        .and_then(|bytes| bytes.checked_add(maximum_requirement_bytes))
        .ok_or_else(|| MetaError::InvalidInput("plugin payload limits overflow".to_owned()))?;
    let retained_per_plugin = two_identifiers
        .checked_add(payloads.maximum_config_bytes)
        .and_then(|retained| retained.checked_add(payloads.maximum_config_bytes))
        .and_then(|retained| retained.checked_add(maximum_attempt_bytes))
        .and_then(|retained| retained.checked_add(maximum_attempt_bytes))
        .ok_or_else(|| MetaError::InvalidInput("plugin payload limits overflow".to_owned()))?;
    if retained_per_plugin > payloads.maximum_retained_plugin_bytes
        || limits.topology.maximum_requirements_per_fiber > limits.topology.maximum_dependency_edges
        || payloads.maximum_message_bytes > payloads.maximum_buffered_message_bytes
        || limits.topology.maximum_capabilities_per_message
            > limits.topology.maximum_queued_capability_references
    {
        return Err(MetaError::InvalidInput(
            "a maximum plugin or Message payload exceeds its aggregate Runtime budget".to_owned(),
        ));
    }
    Ok(maximum_attempt_bytes)
}

fn validate_tokio_bounds(limits: &RuntimeLimits) -> Result<()> {
    let execution = &limits.execution;
    let response_capacity = execution.channel_capacity.checked_add(1).ok_or_else(|| {
        MetaError::InvalidInput("service response channel capacity overflow".to_owned())
    })?;
    if response_capacity > Semaphore::MAX_PERMITS
        || execution.maximum_concurrent_preparations > Semaphore::MAX_PERMITS
        || execution.maximum_concurrent_reconciliations > Semaphore::MAX_PERMITS
    {
        return Err(MetaError::InvalidInput(
            "runtime limit exceeds a Tokio primitive maximum".to_owned(),
        ));
    }
    Ok(())
}

fn validate_deadlines(limits: &RuntimeLimits) -> Result<()> {
    let deadlines = [
        limits.deadlines.transition,
        limits.deadlines.service_call,
        limits.deadlines.shutdown_wait,
    ];
    if deadlines
        .iter()
        .any(|deadline| *deadline > MAXIMUM_OPERATION_DEADLINE)
    {
        return Err(MetaError::InvalidInput(format!(
            "runtime deadlines must not exceed {} seconds",
            MAXIMUM_OPERATION_DEADLINE.as_secs()
        )));
    }
    Ok(())
}

/// One logical Runtime resource's current and historical usage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceUsageSnapshot {
    /// Currently reserved units.
    pub current: usize,
    /// Configured maximum units.
    pub limit: usize,
    /// Largest observed current value.
    pub high_watermark: usize,
    /// Failed reservation attempts, saturating at `u64::MAX`.
    pub rejected: u64,
}

/// Point-in-time usage of Runtime-owned logical global resources.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeResourceSnapshot {
    /// Concurrent identity/configuration/requirement/state preparations.
    pub preparations: ResourceUsageSnapshot,
    /// Prepared and registered Fiber slots.
    pub fibers: ResourceUsageSnapshot,
    /// Retained factory identity, desired and normalized configuration,
    /// requirement metadata, and declared opaque-state bytes. An opaque-state
    /// charge remains until its attempt retires even after activation takes it.
    pub retained_plugin_bytes: ResourceUsageSnapshot,
    /// Prepared and registered requirement edges.
    pub dependency_edges: ResourceUsageSnapshot,
    /// Staged and published service providers.
    pub services: ResourceUsageSnapshot,
    /// Cleanup effects retained by live generations and cleanup runs.
    pub effects: ResourceUsageSnapshot,
    /// Open or committed wrapper-first effect transactions.
    pub effect_transactions: ResourceUsageSnapshot,
    /// Effect-owned typed Local event listeners.
    pub listeners: ResourceUsageSnapshot,
    /// Unique Runtime-issued capability entries.
    pub capability_entries: ResourceUsageSnapshot,
    /// Capability references retained in request and response queues.
    pub queued_capability_references: ResourceUsageSnapshot,
    /// Admitted service calls whose caller has not released its terminal lease.
    pub service_calls: ResourceUsageSnapshot,
    /// Message bytes retained in request and response queues.
    pub buffered_message_bytes: ResourceUsageSnapshot,
    /// Send futures waiting without partially owning queue resources.
    pub pending_message_sends: ResourceUsageSnapshot,
    /// Fiber reconciliation transitions holding a global execution slot.
    pub reconciliations: ResourceUsageSnapshot,
    /// Runtime-owned reconciliation scheduler workers; the limit is always one.
    pub scheduler_workers: ResourceUsageSnapshot,
    /// Runtime-owned cleanup runs that have not completed.
    pub cleanup_runs: ResourceUsageSnapshot,
}

#[derive(Debug)]
pub(super) struct EffectLedgers {
    pub(super) entries: ResourceLedger,
    pub(super) transactions: ResourceLedger,
}

pub(super) struct RuntimeResources {
    pub(super) preparations: ExecutionSlots,
    pub(super) fibers: Arc<ResourceLedger>,
    pub(super) retained_plugin_bytes: Arc<ResourceLedger>,
    pub(super) dependency_edges: Arc<ResourceLedger>,
    pub(super) services: Arc<ResourceLedger>,
    pub(super) effects: Arc<EffectLedgers>,
    pub(super) listeners: Arc<ResourceLedger>,
    pub(super) capability_entries: Arc<ResourceLedger>,
    pub(super) queued_capability_references: Arc<ResourceLedger>,
    pub(super) service_calls: Arc<ResourceLedger>,
    pub(super) buffered_message_bytes: Arc<ResourceLedger>,
    pub(super) pending_message_sends: Arc<ResourceLedger>,
    pub(super) reconciliations: ExecutionSlots,
    pub(super) scheduler_running: AtomicBool,
    cleanup_runs: AtomicUsize,
    cleanup_peak: AtomicUsize,
}

impl RuntimeResources {
    pub(super) fn new(limits: &RuntimeLimits) -> Self {
        Self {
            preparations: ExecutionSlots::new(limits.execution.maximum_concurrent_preparations),
            fibers: Arc::new(ResourceLedger::new(limits.topology.maximum_fibers)),
            retained_plugin_bytes: Arc::new(ResourceLedger::new(
                limits.payloads.maximum_retained_plugin_bytes,
            )),
            dependency_edges: Arc::new(ResourceLedger::new(
                limits.topology.maximum_dependency_edges,
            )),
            services: Arc::new(ResourceLedger::new(limits.topology.maximum_services)),
            effects: Arc::new(EffectLedgers {
                entries: ResourceLedger::new(limits.topology.maximum_effects),
                transactions: ResourceLedger::new(limits.topology.maximum_effect_transactions),
            }),
            listeners: Arc::new(ResourceLedger::new(limits.topology.maximum_event_listeners)),
            capability_entries: Arc::new(ResourceLedger::new(
                limits.topology.maximum_capability_entries,
            )),
            queued_capability_references: Arc::new(ResourceLedger::new(
                limits.topology.maximum_queued_capability_references,
            )),
            service_calls: Arc::new(ResourceLedger::new(
                limits.execution.maximum_concurrent_service_calls,
            )),
            buffered_message_bytes: Arc::new(ResourceLedger::new(
                limits.payloads.maximum_buffered_message_bytes,
            )),
            pending_message_sends: Arc::new(ResourceLedger::new(
                limits.execution.maximum_pending_message_sends,
            )),
            reconciliations: ExecutionSlots::new(
                limits.execution.maximum_concurrent_reconciliations,
            ),
            scheduler_running: AtomicBool::new(false),
            cleanup_runs: AtomicUsize::new(0),
            cleanup_peak: AtomicUsize::new(0),
        }
    }

    // The scheduler serializes cleanup per registered Fiber and joins each
    // run. These two values are only observations, never admission or drain.
    pub(super) fn begin_cleanup(&self) -> CleanupRun<'_> {
        let current = self.cleanup_runs.fetch_add(1, Ordering::Relaxed) + 1;
        observe_peak(&self.cleanup_peak, current);
        CleanupRun(&self.cleanup_runs)
    }

    pub(super) fn snapshot(&self) -> RuntimeResourceSnapshot {
        let cleanup_runs = self.cleanup_runs.load(Ordering::Relaxed);
        let running = self.scheduler_running.load(Ordering::Acquire);
        let reconciliations = self.reconciliations.snapshot();
        RuntimeResourceSnapshot {
            preparations: self.preparations.snapshot(),
            fibers: self.fibers.snapshot(),
            retained_plugin_bytes: self.retained_plugin_bytes.snapshot(),
            dependency_edges: self.dependency_edges.snapshot(),
            services: self.services.snapshot(),
            effects: self.effects.entries.snapshot(),
            effect_transactions: self.effects.transactions.snapshot(),
            listeners: self.listeners.snapshot(),
            capability_entries: self.capability_entries.snapshot(),
            queued_capability_references: self.queued_capability_references.snapshot(),
            service_calls: self.service_calls.snapshot(),
            buffered_message_bytes: self.buffered_message_bytes.snapshot(),
            pending_message_sends: self.pending_message_sends.snapshot(),
            scheduler_workers: ResourceUsageSnapshot {
                current: usize::from(running),
                limit: 1,
                // Every worker dispatches its first transition before retiring.
                high_watermark: usize::from(running || reconciliations.high_watermark > 0),
                rejected: 0,
            },
            reconciliations,
            cleanup_runs: ResourceUsageSnapshot {
                current: cleanup_runs,
                limit: self.fibers.limit,
                high_watermark: self.cleanup_peak.load(Ordering::Relaxed).max(cleanup_runs),
                rejected: 0,
            },
        }
    }

    pub(super) async fn wait_zero(&self) {
        // Runtime admission and the scheduler have already drained their slots.
        for ledger in [
            self.fibers.as_ref(),
            &self.retained_plugin_bytes,
            &self.dependency_edges,
            &self.services,
            &self.effects.entries,
            &self.effects.transactions,
            &self.listeners,
            &self.capability_entries,
            &self.queued_capability_references,
            &self.service_calls,
            &self.buffered_message_bytes,
            &self.pending_message_sends,
        ] {
            while ledger.current.load(Ordering::Acquire) != 0 {
                ledger.zero.notified().await;
            }
        }
    }
}

#[derive(Debug, Default)]
struct ResourceHistory {
    high_watermark: AtomicUsize,
    rejected: AtomicU64,
}

pub(super) struct CleanupRun<'a>(&'a AtomicUsize);

impl Drop for CleanupRun<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn observe_peak(peak: &AtomicUsize, current: usize) {
    if current > peak.load(Ordering::Relaxed) {
        peak.fetch_max(current, Ordering::Relaxed);
    }
}

impl ResourceHistory {
    fn reject(&self) {
        let _ = self
            .rejected
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                Some(n.saturating_add(1))
            });
    }

    fn snapshot(&self, current: usize, limit: usize) -> ResourceUsageSnapshot {
        ResourceUsageSnapshot {
            current,
            limit,
            high_watermark: self.high_watermark.load(Ordering::Relaxed).max(current),
            rejected: self.rejected.load(Ordering::Relaxed),
        }
    }
}

pub(super) struct ExecutionSlots {
    limit: usize,
    permits: Arc<Semaphore>,
    history: ResourceHistory,
}

impl ExecutionSlots {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            permits: Arc::new(Semaphore::new(limit)),
            history: ResourceHistory::default(),
        }
    }

    pub(super) fn available(&self) -> usize {
        self.permits.available_permits()
    }

    fn current(&self) -> usize {
        self.limit - self.available()
    }

    pub(super) fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        rsi_counters::observe!(Budgets);
        if let Ok(permit) = Arc::clone(&self.permits).try_acquire_owned() {
            observe_peak(&self.history.high_watermark, self.current());
            Some(permit)
        } else {
            self.history.reject();
            None
        }
    }

    pub(super) async fn acquire(&self) -> OwnedSemaphorePermit {
        rsi_counters::observe!(Budgets);
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .expect("Runtime execution slots are never closed");
        observe_peak(&self.history.high_watermark, self.current());
        permit
    }

    fn snapshot(&self) -> ResourceUsageSnapshot {
        self.history.snapshot(self.current(), self.limit)
    }
}

#[derive(Debug)]
pub(crate) struct ResourceLedger {
    limit: usize,
    current: AtomicUsize,
    history: ResourceHistory,
    zero: Notify,
}

impl ResourceLedger {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            current: AtomicUsize::new(0),
            history: ResourceHistory::default(),
            zero: Notify::new(),
        }
    }

    pub(crate) fn try_reserve(self: &Arc<Self>, amount: usize) -> Option<ResourceReservation> {
        self.try_charge(amount).then(|| ResourceReservation {
            ledger: Arc::clone(self),
            amount,
        })
    }

    pub(super) fn try_charge(&self, amount: usize) -> bool {
        rsi_counters::observe!(Budgets);
        let mut current = self.current.load(Ordering::Acquire);
        loop {
            if amount > self.limit - current {
                self.record_rejection();
                return false;
            }
            let next = current + amount;
            match self.current.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    observe_peak(&self.history.high_watermark, next);
                    return true;
                }
                Err(observed) => current = observed,
            }
        }
    }

    pub(crate) fn record_rejection(&self) {
        self.history.reject();
    }

    pub(super) fn release(&self, amount: usize) {
        if amount == 0 {
            return;
        }
        let previous = self.current.fetch_sub(amount, Ordering::AcqRel);
        debug_assert!(previous >= amount, "resource reservation underflow");
        if previous == amount {
            // Only the shared shutdown driver waits here. A permit also
            // covers release between its count check and the first poll.
            self.zero.notify_one();
        }
    }

    fn snapshot(&self) -> ResourceUsageSnapshot {
        self.history
            .snapshot(self.current.load(Ordering::Acquire), self.limit)
    }
}

#[derive(Debug)]
pub(crate) struct ResourceReservation {
    ledger: Arc<ResourceLedger>,
    amount: usize,
}

impl ResourceReservation {
    pub(super) fn shrink_to(&mut self, amount: usize) {
        assert!(amount <= self.amount, "a reservation may only shrink");
        let released = self.amount - amount;
        self.amount = amount;
        self.ledger.release(released);
    }

    pub(super) fn split(&mut self, amount: usize) -> Self {
        self.amount = self
            .amount
            .checked_sub(amount)
            .expect("split belongs to the existing reservation");
        Self {
            ledger: Arc::clone(&self.ledger),
            amount,
        }
    }
}

impl Drop for ResourceReservation {
    fn drop(&mut self) {
        self.ledger.release(self.amount);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_plugin_budget_covers_two_desired_values_and_two_attempts() {
        let mut limits = RuntimeLimits::default();
        limits.payloads.maximum_identifier_bytes = 1;
        limits.payloads.maximum_config_bytes = 1;
        limits.payloads.maximum_prepared_state_bytes = 1;
        limits.topology.maximum_requirements_per_fiber = 1;
        limits.topology.maximum_dependency_edges = 1;

        let requirement = 2 + std::mem::size_of::<crate::ContractVersion>();
        let exact = 2 + 2 + 2 * (1 + 1 + requirement);
        limits.payloads.maximum_retained_plugin_bytes = exact - 1;
        assert!(matches!(
            ValidatedRuntimeLimits::new(limits.clone()),
            Err(MetaError::InvalidInput(_))
        ));

        limits.payloads.maximum_retained_plugin_bytes = exact;
        assert!(ValidatedRuntimeLimits::new(limits).is_ok());
    }
}
