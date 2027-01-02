//! Durable Agent turn scheduler and write-behind ordinary plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use futures_util::{
    FutureExt as _,
    stream::{self, StreamExt as _},
};
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionContract, AgentCompositionError, AgentCompositionPin,
    PreparedFreshSession,
};
use rsi_agent_session_protocol::{
    ActivationOutcome, AgentControlRecord, AgentControlRecordBody, AgentMessage,
    AgentMessageContent, AgentMessageSource, AgentPath, EffectId, EffectKind, ForkOrigin,
    MAXIMUM_DURABLE_AGENT_TREE_NODES, MAXIMUM_FACTS_PER_READ, MAXIMUM_PENDING_AGENT_MESSAGES,
    MAXIMUM_RUNNING_AGENT_TREE_NODES, MAXIMUM_SESSION_FACT_BYTES, MAXIMUM_SESSION_HEADER_BYTES,
    MAXIMUM_TURN_TEXT_BYTES, MessageDiscardReason, MessageId, MessageOptions, MessageTarget,
    SessionFact, SessionFactBody, SessionHeader, SessionId, StepOutcome, StepToolName, TurnId,
    TurnOutcome, WaitResumeCause, validate_identifier,
};
use rsi_agent_store_protocol::{
    AgentActivationGuard, AppendBatch, AppendCommit, AtomicAgentCommit, AtomicAgentCommitResult,
    AtomicSessionAppend, MAXIMUM_SESSIONS_PER_READ, MAXIMUM_STORE_BATCH_BYTES,
    MAXIMUM_STORE_BATCH_FACTS, MailboxSelection, SessionStore, SessionStoreContract,
    StoreActivationPhase, StoreAgentChild, StoreAgentMessage, StoreAgentMessageState, StoreError,
    StoredContextCheckpoint, WriteContextCheckpoint,
};
use rsi_agent_turn_protocol::{
    AgentCallerAuthority, AgentNode, AgentNodeState, AgentWaitResult, CancelResult, CancelTarget,
    ClaimFactPage, ClaimMessage, ContextCheckpoint, ExecutorLease, ForkFactPage, MessageReceipt,
    MessageState, ObservationCursor, PreparedResumeSession, PublishAttempt, Result as TurnResult,
    ResumeAdmissionIssuer, SendAgentMessage, SessionObservation, SessionObservationStream,
    SpawnAgentRequest, SpawnedAgent, SubmitImage, SubmitMessage, SubmitSession, SubmitTurn,
    SubmittedTurn, TurnClaim, TurnClaimIssuer, TurnError, TurnExecution, TurnExecutionContract,
    TurnFinalization, TurnFinalizationContext, TurnFinalizationContract, TurnFinalizationError,
    TurnFinalizationReport, TurnFinalizer, TurnFinalizerLease, TurnObservation, TurnService,
    TurnServiceContract, TurnUpdate,
};
use rsi_agent_turn_protocol::{
    DEFAULT_MAXIMUM_RETAINED_OBSERVATION_BYTES, ObservationRetention, ObservedFact,
};
use rsi_agent_turn_protocol::{SettlementHealth, SettlementSessionError};
use rsi_counters::Mutex;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalService, MetaError, PluginFactory, PreparedActivation,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use smallvec::SmallVec;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::{
    Mutex as AsyncMutex, Notify, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, watch,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::{AbortOnDropHandle, TaskTracker};

pub use rsi_agent_session_protocol::MAXIMUM_LIVE_TURNS;
/// Maximum sessions with live or speculative state retained by one Kernel.
pub const MAXIMUM_ACTIVE_SESSIONS: usize = 256;
/// Maximum speculative Fact bytes retained between durable commits.
pub const MAXIMUM_PENDING_FACT_BYTES: usize = MAXIMUM_STORE_BATCH_BYTES;
/// Normal write-behind interval.
pub const WRITE_BEHIND_INTERVAL: Duration = Duration::from_millis(200);
const DURABLE_OBSERVER_FALLBACK_INTERVAL: Duration = Duration::from_secs(5);
const READY_SCHEDULER_FALLBACK_INTERVAL: Duration = Duration::from_secs(5);
const WAITING_SETTLEMENT_FALLBACK_INTERVAL: Duration = Duration::from_secs(5);

fn rebase_write_behind_tick(scheduled: Instant, now: Instant) -> Instant {
    scheduled.max(now + WRITE_BEHIND_INTERVAL)
}
const MINIMUM_RETRY_BACKOFF: Duration = Duration::from_millis(100);
const MAXIMUM_RETRY_BACKOFF: Duration = Duration::from_secs(5);
const MAXIMUM_CONSECUTIVE_FLUSH_FAILURES: u32 = 8;
const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
const DURABILITY_WAIT_TIMEOUT: Duration = Duration::from_mins(1);
/// Default process-wide speculative Fact byte capacity.
pub const DEFAULT_MAXIMUM_PROCESS_PENDING_FACT_BYTES: usize = 64 * 1024 * 1024;
/// Default process-wide concurrent Store-read materialization capacity.
pub const DEFAULT_MAXIMUM_STORE_READ_BYTES: usize = 64 * 1024 * 1024;
/// Default number of simultaneously attached observers.
pub const DEFAULT_MAXIMUM_ACTIVE_OBSERVERS: usize = 1_024;

/// Process-wide Kernel resource limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelLimits {
    /// Total speculative Fact bytes across all resident sessions.
    #[serde(default = "default_process_pending_fact_bytes")]
    pub maximum_process_pending_fact_bytes: usize,
    /// Total maximum-page reservations across concurrent Store reads.
    #[serde(default = "default_store_read_bytes")]
    pub maximum_store_read_bytes: usize,
    /// Canonical payload bytes retained by observation items and all their clones.
    #[serde(default = "default_retained_observation_bytes")]
    pub maximum_retained_observation_bytes: usize,
    /// Simultaneously attached live observations.
    #[serde(default = "default_active_observers")]
    pub maximum_active_observers: usize,
}

const fn default_process_pending_fact_bytes() -> usize {
    DEFAULT_MAXIMUM_PROCESS_PENDING_FACT_BYTES
}

const fn default_store_read_bytes() -> usize {
    DEFAULT_MAXIMUM_STORE_READ_BYTES
}

const fn default_retained_observation_bytes() -> usize {
    DEFAULT_MAXIMUM_RETAINED_OBSERVATION_BYTES
}

const fn default_active_observers() -> usize {
    DEFAULT_MAXIMUM_ACTIVE_OBSERVERS
}

impl Default for KernelLimits {
    fn default() -> Self {
        Self {
            maximum_process_pending_fact_bytes: default_process_pending_fact_bytes(),
            maximum_store_read_bytes: default_store_read_bytes(),
            maximum_active_observers: default_active_observers(),
            maximum_retained_observation_bytes: default_retained_observation_bytes(),
        }
    }
}

impl KernelLimits {
    /// Validates the independent process maxima.
    pub fn validate(&self) -> Result<()> {
        for (name, value, maximum) in [
            (
                "maximum_process_pending_fact_bytes",
                self.maximum_process_pending_fact_bytes,
                DEFAULT_MAXIMUM_PROCESS_PENDING_FACT_BYTES,
            ),
            (
                "maximum_store_read_bytes",
                self.maximum_store_read_bytes,
                DEFAULT_MAXIMUM_STORE_READ_BYTES,
            ),
            (
                "maximum_retained_observation_bytes",
                self.maximum_retained_observation_bytes,
                DEFAULT_MAXIMUM_RETAINED_OBSERVATION_BYTES,
            ),
            (
                "maximum_active_observers",
                self.maximum_active_observers,
                DEFAULT_MAXIMUM_ACTIVE_OBSERVERS,
            ),
        ] {
            if value == 0 || value > maximum {
                return Err(KernelError::Capacity(format!(
                    "{name} must be within 1..={maximum}"
                )));
            }
        }
        if self.maximum_retained_observation_bytes < MAXIMUM_SESSION_FACT_BYTES {
            return Err(KernelError::Capacity(
                "observation retention must admit one maximum Fact".into(),
            ));
        }
        if self.maximum_store_read_bytes < MAXIMUM_SESSION_FACT_BYTES {
            return Err(KernelError::Capacity(format!(
                "maximum_store_read_bytes must admit one maximum Fact ({MAXIMUM_SESSION_FACT_BYTES} bytes)"
            )));
        }
        Ok(())
    }
}

struct ValidatedKernelLimits(KernelLimits);

impl ValidatedKernelLimits {
    fn new(limits: KernelLimits) -> Result<Self> {
        limits.validate()?;
        Ok(Self(limits))
    }
}

/// One verified cold result and its owner's cleanup for that exact receipt.
pub struct PluginToolReceipt<'a> {
    /// Result read from the matching durable envelope.
    pub result: rsi_tools_protocol::ToolResult,
    /// Best-effort removal after the replacement Fact is durable. Dropping it preserves the receipt.
    pub release: Box<dyn FnOnce() + Send + 'a>,
}

impl fmt::Debug for PluginToolReceipt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginToolReceipt")
            .field("is_error", &self.result.is_error)
            .finish_non_exhaustive()
    }
}

/// Cold receipt reader consulted before interrupting unfinished started Tool effects.
pub trait PluginToolReceiptReader: fmt::Debug + Send + Sync + 'static {
    /// Look up one started effect, even when the originating plugin is disabled.
    fn read_receipt(
        &self,
        session_id: &SessionId,
        effect_id: &EffectId,
        identity: &rsi_tools_protocol::ToolResultIdentity,
        registration: Option<&str>,
    ) -> Result<Option<PluginToolReceipt<'_>>>;
}

/// Optional Local contract supplying [`PluginToolReceiptReader`] to [`KernelFactory`].
#[derive(Debug)]
pub struct PluginToolReceiptReaderContract;

impl rsi_meta::LocalContract for PluginToolReceiptReaderContract {
    const KEY: &'static str = "rsi.agent.plugin-tool-receipts";
    type Service = dyn PluginToolReceiptReader;
}

/// Millisecond source injected into deterministic tests.
pub trait Clock: fmt::Debug + Send + Sync + 'static {
    /// Returns a nonzero Unix millisecond timestamp.
    fn now_ms(&self) -> u64;
}

/// Host wall clock used for durable Fact timestamps.
#[derive(Debug)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |duration| {
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
            })
            .max(1)
    }
}

/// Cloneable in-process Kernel service.
#[derive(Clone)]
pub struct AgentKernel {
    inner: Arc<KernelInner>,
}

impl fmt::Debug for AgentKernel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentKernel")
            .finish_non_exhaustive()
    }
}

mod model_live;

struct KernelInner {
    event_context: Option<rsi_meta::Context>,
    subagents: Option<Arc<dyn rsi_settings_protocol::SettingsScope>>,
    auto_review: Option<auto_review::ReviewSettings>,
    model_live: model_live::Models,
    execution_messages: execution_admission::Messages,
    tasks: TaskTracker,
    store: Arc<dyn SessionStore>,
    evidence_cache: Mutex<evidence::Cache>,
    composition: Arc<dyn AgentComposition>,
    resume_issuer: ResumeAdmissionIssuer,
    claim_issuer: TurnClaimIssuer,
    clock: Arc<dyn Clock>,
    state: Mutex<KernelState>,
    submission_admission: SubmissionAdmission,
    commands: commands::CommandRequests,
    continuation_issuer: rsi_agent_turn_protocol::ContinuationIssuer,
    continuations:
        Mutex<BTreeMap<(SessionId, String), rsi_agent_turn_protocol::WeakContinuationLease>>,
    projection_admission: Arc<Semaphore>,
    projection_flights: Arc<Mutex<Vec<projection::Flight>>>,
    ready_activation: Mutex<ready::ReadySchedulerState>,
    claim_changed: Notify,
    session_changes: SessionWatchHub,
    flush_requested: Notify,
    settlement_requested: Notify,
    settlement_health: Mutex<SettlementHealth>,
    activity_observer_failures: AtomicU64,
    activity_observer_drop_panics: AtomicU64,
    stop_settlement: CancellationToken,
    stop_worker: CancellationToken,
    limits: KernelLimits,
    process_pending_bytes: AtomicUsize,
    process_pending_changed: Notify,
    observers: observer_resources::ObserverResources,
    observation_retention: ObservationRetention,
    store_read_admission: Arc<Semaphore>,
}

type SubmissionSessions = Mutex<BTreeMap<SessionId, Weak<SubmissionKey>>>;
type SubmissionKeys = SmallVec<[Arc<SubmissionKey>; 3]>;
const MAXIMUM_PENDING_SUBMISSIONS: usize = MAXIMUM_ACTIVE_SESSIONS;

struct SubmissionKey {
    id: SessionId,
    // True after a complete Step selection until the next input admission.
    mutex: Arc<AsyncMutex<bool>>,
    registry: Weak<SubmissionSessions>,
    maintenance: Mutex<Option<MaintenanceOwner>>,
}

enum MaintenanceOwner {
    Compaction(CancellationToken),
    Callback(CallbackState),
}

struct CallbackState {
    stop: CancellationToken,
    finished: CancellationToken,
    deferred: bool,
}

impl Drop for SubmissionKey {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let mut sessions = registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if sessions
                .get(&self.id)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
            {
                sessions.remove(&self.id);
            }
        }
    }
}

// Fields drop in declaration order: unlock before withdrawing the key owner.
struct SubmissionGuard {
    steps_drained: OwnedMutexGuard<bool>,
    key: Arc<SubmissionKey>,
}

struct SubmissionAdmission {
    slots: Arc<Semaphore>,
    pending: Semaphore,
    sessions: Arc<SubmissionSessions>,
    closed: CancellationToken,
}

impl SubmissionAdmission {
    fn new() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(MAXIMUM_ACTIVE_SESSIONS)),
            pending: Semaphore::new(MAXIMUM_PENDING_SUBMISSIONS),
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
            closed: CancellationToken::new(),
        }
    }

    async fn acquire(&self, session: &SessionId) -> TurnResult<SubmissionAdmissionLease> {
        self.acquire_without_input(session)
            .await
            .map(SubmissionAdmissionLease::for_input)
    }

    // Only an already admitted mutation may enter after producer shutdown.
    async fn acquire_retained(
        &self,
        session: &SessionId,
        _proof: &mutation::AgentMutationLease,
    ) -> TurnResult<SubmissionAdmissionLease> {
        self.reserve(|| smallvec::smallvec![self.register(session)])
            .await
            .map(SubmissionAdmissionLease::for_input)
    }

    async fn acquire_pair(
        &self,
        session: &SessionId,
        parent: Option<&SessionId>,
    ) -> TurnResult<SubmissionAdmissionLease> {
        match parent {
            Some(parent) => self.acquire_all(&mut [session, parent]).await,
            None => self.acquire(session).await,
        }
    }

    fn register(&self, id: &SessionId) -> Arc<SubmissionKey> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(key) = sessions.get(id).and_then(Weak::upgrade) {
            return key;
        }
        let key = Arc::new(SubmissionKey {
            id: id.clone(),
            mutex: Arc::new(AsyncMutex::new(false)),
            registry: Arc::downgrade(&self.sessions),
            maintenance: Mutex::default(),
        });
        sessions.insert(id.clone(), Arc::downgrade(&key));
        key
    }

    fn lookup(&self, id: &SessionId) -> Option<Arc<SubmissionKey>> {
        self.sessions
            .lock()
            .expect("submission registry lock")
            .get(id)
            .and_then(Weak::upgrade)
    }

    async fn acquire_all(
        &self,
        sessions: &mut [&SessionId],
    ) -> TurnResult<SubmissionAdmissionLease> {
        sessions.sort_unstable();
        self.acquire_keys(|| {
            sessions
                .chunk_by(|a, b| a == b)
                .map(|group| self.register(group[0]))
                .collect()
        })
        .await
        .map(SubmissionAdmissionLease::for_input)
    }

    // These operations cannot enqueue messages.
    async fn acquire_without_input(
        &self,
        session: &SessionId,
    ) -> TurnResult<SubmissionAdmissionLease> {
        self.acquire_keys(|| smallvec::smallvec![self.register(session)])
            .await
    }

    async fn acquire_resident(
        &self,
        key: Arc<SubmissionKey>,
    ) -> TurnResult<SubmissionAdmissionLease> {
        self.acquire_keys(|| smallvec::smallvec![key]).await
    }

    async fn acquire_keys(
        &self,
        keys: impl FnOnce() -> SubmissionKeys,
    ) -> TurnResult<SubmissionAdmissionLease> {
        use std::task::Poll;

        let mut lease = std::pin::pin!(self.reserve(keys));
        let mut closed = std::pin::pin!(self.closed.cancelled());
        std::future::poll_fn(|cx| {
            // Shutdown wins on every poll. Only a blocked reservation needs a wakeup.
            if self.closed.is_cancelled() {
                return Poll::Ready(Err(TurnError::ShuttingDown));
            }
            if let ready @ Poll::Ready(_) = lease.as_mut().poll(cx) {
                return ready;
            }
            closed
                .as_mut()
                .poll(cx)
                .map(|()| Err(TurnError::ShuttingDown))
        })
        .await
    }

    async fn before_deadline<T>(
        deadline: Instant,
        waiting: std::pin::Pin<&mut impl Future<Output = T>>,
    ) -> Option<T> {
        tokio::select! {
            biased;
            ready = waiting => Some(ready),
            // Construct the timer only after the FIFO acquisition yields.
            () = async { tokio::time::sleep_until(deadline).await } => None,
        }
    }

    async fn reserve(
        &self,
        keys: impl FnOnce() -> SubmissionKeys,
    ) -> TurnResult<SubmissionAdmissionLease> {
        rsi_counters::observe!(Budgets);
        let _pending = self
            .pending
            .try_acquire()
            .map_err(|_| TurnError::Capacity)?;
        let mut deadline = Instant::now() + DURABILITY_WAIT_TIMEOUT;
        let keys = keys();
        let mut guards = SmallVec::with_capacity(keys.len());
        for key in keys {
            rsi_counters::observe!(Locking);
            let waiting = Arc::clone(&key.mutex).lock_owned();
            tokio::pin!(waiting);
            let guard = if let Some(guard) = Self::before_deadline(deadline, waiting.as_mut()).await
            {
                guard
            } else {
                if !matches!(
                    *key.maintenance.lock().expect("maintenance lock"),
                    Some(MaintenanceOwner::Compaction(_))
                ) {
                    return Err(TurnError::Capacity);
                }
                // Do not lose FIFO position to a later command while an idle compaction runs.
                let guard = waiting.await;
                deadline = Instant::now() + DURABILITY_WAIT_TIMEOUT;
                guard
            };
            guards.push(SubmissionGuard {
                steps_drained: guard,
                key,
            });
        }
        rsi_counters::observe!(Budgets);
        let slot = Self::before_deadline(
            deadline,
            std::pin::pin!(Arc::clone(&self.slots).acquire_owned()),
        )
        .await
        .ok_or(TurnError::Capacity)?
        .map_err(|_| TurnError::ShuttingDown)?;
        Ok(SubmissionAdmissionLease {
            guards,
            _slot: slot,
        })
    }

    fn close(&self) {
        self.closed.cancel();
    }
}

impl SubmissionKey {
    fn with_callback<T>(&self, action: impl FnOnce(&mut CallbackState) -> T) -> Option<T> {
        match self.maintenance.lock().expect("maintenance lock").as_mut() {
            Some(MaintenanceOwner::Callback(callback)) => Some(action(callback)),
            _ => None,
        }
    }

    fn defer_claim(&self) -> bool {
        self.with_callback(|callback| callback.deferred = true)
            .is_some()
    }
}

struct SubmissionAdmissionLease {
    guards: SmallVec<[SubmissionGuard; 1]>,
    _slot: OwnedSemaphorePermit,
}

impl SubmissionAdmissionLease {
    fn for_input(mut self) -> Self {
        for guard in &mut self.guards {
            *guard.steps_drained = false;
        }
        self
    }

    fn steps_drained(&mut self, id: &SessionId) -> &mut bool {
        &mut self
            .guards
            .iter_mut()
            .find(|guard| guard.key.id == *id)
            .expect("admitted Session")
            .steps_drained
    }

    fn key(&self, id: &SessionId) -> &Arc<SubmissionKey> {
        &self
            .guards
            .iter()
            .find(|guard| guard.key.id == *id)
            .expect("admitted Session")
            .key
    }
}

struct KernelState {
    accepting: bool,
    controlled_work: controlled_work::Registry,
    sessions: BTreeMap<SessionId, SessionRuntime>,
    loading_sessions: BTreeMap<SessionId, Arc<SessionLoad>>,
    fresh_reservations: BTreeSet<SessionId>,
    executors: BTreeMap<String, u64>,
    executor_lanes: BTreeMap<String, usize>,
    next_executor_registration: u64,
    finalizers: finalization::Registry,
    tree_lanes: BTreeMap<SessionId, (usize, Weak<Semaphore>)>,
    next_claim: u64,
    claim_queue: VecDeque<(SessionId, TurnId)>,
    queued: BTreeSet<(SessionId, TurnId)>,
}

struct SessionLoad {
    result: std::sync::OnceLock<TurnResult<()>>,
    completed: Notify,
}

struct FreshReservationGuard {
    inner: Arc<KernelInner>,
    session_id: SessionId,
}

struct ResumeAdmissionGuard {
    inner: Arc<KernelInner>,
    session_id: SessionId,
    cold_sandbox: Option<(u64, rsi_sandbox::SandboxMode)>,
}

impl Drop for ResumeAdmissionGuard {
    fn drop(&mut self) {
        let mut state = lock_state(&self.inner);
        let remove = state
            .sessions
            .get_mut(&self.session_id)
            .is_some_and(|session| {
                session.admission_reservations -= 1;
                session.admission_reservations == 0
                    && session.turns.is_empty()
                    && session.pending.is_empty()
                    && session.creation.is_none()
                    && !session.flush_inflight
            });
        if remove {
            state.sessions.remove(&self.session_id);
        }
    }
}

impl Drop for FreshReservationGuard {
    fn drop(&mut self) {
        lock_state(&self.inner)
            .fresh_reservations
            .remove(&self.session_id);
    }
}

struct SessionLoadGuard {
    inner: Arc<KernelInner>,
    session_id: SessionId,
    load: Option<Arc<SessionLoad>>,
}

impl SessionLoadGuard {
    fn finish(mut self, state: &mut KernelState) -> Arc<SessionLoad> {
        // Only this leader or shutdown may withdraw the entry. Shutdown
        // closes admission before taking the outstanding loads.
        state.loading_sessions.remove(&self.session_id);
        self.load.take().expect("active hydration owns the load")
    }
}

impl Drop for SessionLoadGuard {
    fn drop(&mut self) {
        let Some(load) = self.load.take() else {
            return;
        };
        load.complete(Err(TurnError::Invariant(
            "session hydration owner was cancelled before completion".into(),
        )));
        lock_state(&self.inner)
            .loading_sessions
            .remove(&self.session_id);
    }
}

impl SessionLoad {
    fn pending() -> Self {
        Self {
            result: std::sync::OnceLock::new(),
            completed: Notify::new(),
        }
    }

    async fn wait(&self) -> TurnResult<()> {
        loop {
            let completed = self.completed.notified();
            if let Some(result) = self.result.get() {
                return result.clone();
            }
            completed.await;
        }
    }

    fn complete(&self, result: TurnResult<()>) {
        if self.result.set(result).is_ok() {
            self.completed.notify_waiters();
        }
    }
}

struct PendingCreation {
    controls: Vec<AgentControlRecord>,
    _resources: rsi_agent_composition_protocol::DomainBaseline,
}

struct SessionRuntime {
    submission_key: Arc<SubmissionKey>,
    review: Option<Arc<auto_review::Authority>>,
    program_scope: std::sync::OnceLock<Arc<rsi_agent_turn_protocol::ProgramScope>>,
    workspace_environment: Option<rsi_agent_session_protocol::WorkspaceId>,
    working_directory: Option<Arc<rsi_agent_session_protocol::ExecutionCoordinates>>,
    header: Arc<SessionHeader>,
    composition: AgentCompositionPin,
    generation_rejection: Option<String>,
    generation_rebuilding: bool,
    generation_attempt: Option<generations::Attempt>,
    generation_deferred_turn: Option<TurnId>,
    durable_seq: u64,
    pending: VecDeque<Arc<SessionFact>>,
    pending_bytes: usize,
    creation: Option<PendingCreation>,
    turns: BTreeMap<TurnId, TurnControl>,
    turn_order: Vec<TurnId>,
    updates: watch::Sender<LiveWatermarks>,
    flush_status: watch::Sender<FlushStatus>,
    // Only busy Sessions with an idle waiter need this completion signal.
    activity: Option<watch::Sender<()>>,
    flush_inflight: bool,
    retry_failures: u32,
    retry_not_before: Option<Instant>,
    permanent_flush_error: Option<String>,
    admission_reservations: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FlushStatus {
    durable_seq: u64,
    permanent_error: Option<String>,
}

struct DurabilityWait {
    status: Option<watch::Receiver<FlushStatus>>,
    through_seq: u64,
}

impl DurabilityWait {
    fn new(session: &SessionRuntime, through_seq: u64) -> Self {
        Self {
            status: (through_seq > session.durable_seq).then(|| session.flush_status.subscribe()),
            through_seq: through_seq.max(session.durable_seq),
        }
    }

    fn tail(session: &SessionRuntime) -> TurnResult<Self> {
        if let Some(error) = &session.permanent_flush_error {
            return Err(TurnError::Flush(error.clone()));
        }
        Ok(Self::new(
            session,
            session.live_seq().map_err(turn_kernel_error)?,
        ))
    }
}

struct PreparedFlushBatch {
    batch: AppendBatch,
    baseline: Vec<AgentControlRecord>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LiveWatermarks {
    live_seq: u64,
    durable_seq: u64,
}

struct TurnControl {
    review: Option<Arc<auto_review::Authority>>,
    pending_inputs: BTreeMap<u64, u32>,
    latest_human_seq: u64,
    prepared_human_seq: u64,
    input_rejected: bool,
    execution: Option<rsi_execution::ExecutionLease>,
    output_contract: Option<rsi_agent_session_protocol::OutputContract>,
    claim_composition: Option<AgentCompositionPin>,
    conclusion: Option<(u64, rsi_agent_session_protocol::ToolConclusion)>,

    tool_source: Option<Arc<tool_origin::ToolSource>>,
    first_model_intent_seq: Option<u64>,
    unconfirmed_summary: Option<(EffectId, u64)>,
    region: Option<Arc<RegionEffect>>,
    selected_tools: Option<Arc<[StepToolName]>>,
    application: Option<Arc<[rsi_agent_session_protocol::ApplicationToolBinding]>>,

    accepted_at_ms: u64,
    accepted_seq: u64,
    activation_id: Option<rsi_agent_session_protocol::ActivationId>,
    current_step: Option<rsi_agent_session_protocol::StepId>,
    terminal_seq: Option<u64>,
    cancel_requested: bool,
    resident_cancellation: Option<CancellationToken>,
    claim: Option<ClaimOwner>,
    prepared_lane: Option<Arc<TreeClaimLane>>,
    effects: BTreeMap<EffectId, ActiveEffect>,
}

impl Drop for TurnControl {
    fn drop(&mut self) {
        if self.resident_cancellation.is_some() {
            if let Some(owner) = &self.claim {
                owner.mutations.live_fence.store(false, Ordering::Release);
            }
            for effect in self.effects.values() {
                if let ActiveEffect::Model {
                    started_fence: Some(fence),
                    ..
                } = effect
                {
                    fence.store(false, Ordering::Release);
                }
            }
        }
    }
}

#[derive(Clone)]
struct DurableMessageEntry {
    delivery: rsi_agent_session_protocol::MessageDelivery,
    message: AgentMessage,
    root_session_id: SessionId,
    target: MessageTarget,
    wake_required: bool,
    accepted_control_seq: u64,
    state: MessageState,
}

struct ClaimOwner {
    background: std::sync::OnceLock<TurnResult<Arc<rsi_jobs::BackgroundJobs>>>,
    jobs: Option<Weak<dyn rsi_agent_turn_protocol::TurnJobStatusSource>>,
    identity: rsi_agent_turn_protocol::TurnClaimIdentity,
    registration: u64,
    mutations: Arc<mutation::ClaimMutationGate>,
    tree_lane: Arc<TreeClaimLane>,
}

struct TreeClaimLane {
    pool: Arc<Semaphore>,
    permit: Mutex<Option<OwnedSemaphorePermit>>,
}

#[derive(Clone)]
struct RegionEffect {
    id: EffectId,
    stage: RegionStage,
}

#[derive(Clone, Copy, PartialEq)]
enum RegionStage {
    Prepared,
    Started,
    Settled(u64),
}

#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
enum ActiveEffect {
    Model {
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
        started: bool,
        started_fence: Option<Arc<AtomicBool>>,
    },
    Image {
        started: bool,
        next_index: u32,
    },
    Tool {
        intent_seq: u64,
        name: String,
        source_selection: Arc<rsi_agent_session_protocol::ModelSelection>,
        source_tools: Option<Arc<[StepToolName]>>,
        identity: rsi_tools_protocol::ToolResultIdentity,
        started: bool,
        parallel_safe: bool,
        origin: rsi_agent_session_protocol::ToolOrigin,
        program_role: rsi_tools_protocol::ToolProgramRole,
        next_program_ordinal: u32,
    },
}

impl TurnControl {
    fn cancellation(&self) -> &CancellationToken {
        self.resident_cancellation
            .as_ref()
            .expect("the resident Turn owns cancellation")
    }

    // Both live acceptance and recovery have selected an acceptance Fact.
    fn accepted(header: &SessionHeader, fact: &SessionFact) -> Self {
        let mut control = Self::new(fact.timestamp_ms(), fact.seq());
        match fact.body() {
            SessionFactBody::TurnAccepted { .. } => {
                control.pending_inputs.insert(fact.seq(), 1);
                control.latest_human_seq = fact.seq();
            }
            SessionFactBody::MessageTurnAccepted {
                activation_id,
                message_ids,
                ..
            } => {
                control.activation_id = Some(activation_id.clone());
                control.output_contract = header
                    .initial_output()
                    .filter(|output| message_ids.contains(&output.message_id))
                    .map(|output| output.contract.clone());
            }
            _ => {}
        }
        control
    }

    fn application_binding(
        &self,
        name: &str,
    ) -> Option<&rsi_agent_session_protocol::ApplicationToolBinding> {
        rsi_agent_session_protocol::ApplicationToolBinding::find(self.application.as_deref()?, name)
    }

    fn new(accepted_at_ms: u64, accepted_seq: u64) -> Self {
        Self {
            pending_inputs: BTreeMap::new(),
            latest_human_seq: 0,
            prepared_human_seq: 0,
            input_rejected: false,
            execution: None,
            output_contract: None,
            claim_composition: None,
            conclusion: None,
            review: None,
            tool_source: None,
            first_model_intent_seq: None,
            unconfirmed_summary: None,
            region: None,
            selected_tools: None,
            application: None,

            accepted_at_ms,
            accepted_seq,
            activation_id: None,
            current_step: None,
            terminal_seq: None,
            cancel_requested: false,
            resident_cancellation: Some(CancellationToken::new()),
            claim: None,
            prepared_lane: None,
            effects: BTreeMap::new(),
        }
    }
}

impl SessionRuntime {
    fn message_turn(&self) -> Option<(&TurnId, &TurnControl)> {
        self.turns
            .iter()
            .find(|(_, turn)| turn.activation_id.is_some() && turn.terminal_seq.is_none())
    }

    fn steer_target(&self) -> Option<&TurnId> {
        let (id, turn) = self.message_turn()?;
        (!turn.cancel_requested).then_some(id)
    }

    fn has_open_turn(&self) -> bool {
        self.turns.values().any(|turn| turn.terminal_seq.is_none())
    }

    fn fresh(
        prepared: PreparedFreshSession,
        controls: Vec<AgentControlRecord>,
        review: Option<Arc<auto_review::Authority>>,
        key: Arc<SubmissionKey>,
    ) -> Self {
        let workspace = prepared.workspace_environment().cloned();
        let (header, composition, resources) = prepared.into_parts();
        let mut session = Self::new(header, composition, 0, key);
        session.review = review;
        session.workspace_environment = workspace;
        session.creation = Some(PendingCreation {
            controls,
            _resources: resources,
        });
        session
    }

    fn new(
        header: impl Into<Arc<SessionHeader>>,
        composition: AgentCompositionPin,
        durable_seq: u64,
        key: Arc<SubmissionKey>,
    ) -> Self {
        let (updates, _) = watch::channel(LiveWatermarks {
            live_seq: durable_seq,
            durable_seq,
        });
        let (flush_status, _) = watch::channel(FlushStatus {
            durable_seq,
            permanent_error: None,
        });
        Self {
            submission_key: key,
            header: header.into(),
            review: None,
            program_scope: std::sync::OnceLock::new(),
            working_directory: None,
            workspace_environment: None,
            composition,
            generation_rejection: None,
            generation_rebuilding: false,
            generation_attempt: None,
            generation_deferred_turn: None,
            durable_seq,
            pending: VecDeque::new(),
            pending_bytes: 0,
            creation: None,
            turns: BTreeMap::new(),
            turn_order: Vec::new(),
            updates,
            flush_status,
            activity: None,
            flush_inflight: false,
            retry_failures: 0,
            retry_not_before: None,
            permanent_flush_error: None,
            admission_reservations: 0,
        }
    }

    fn live_seq(&self) -> Result<u64> {
        self.durable_seq
            .checked_add(
                u64::try_from(self.pending.len())
                    .map_err(|_| KernelError::Invariant("pending Fact count exceeds u64".into()))?,
            )
            .ok_or_else(|| KernelError::Invariant("live Fact sequence exhausted".into()))
    }

    fn oldest_claimable(&self) -> Option<&TurnId> {
        let head = self.turn_order.first()?;
        self.turns.get(head)?.terminal_seq.is_none().then_some(head)
    }

    fn pending_terminal_seq(&self) -> Option<u64> {
        self.turns.get(self.turn_order.first()?)?.terminal_seq
    }

    fn remove_turn(&mut self, turn_id: &TurnId) {
        self.turns.remove(turn_id);
        self.turn_order.retain(|id| id != turn_id);
        if self.turns.is_empty() {
            self.activity = None;
        }
    }

    fn publish_flush_status(&self) {
        self.flush_status.send_replace(FlushStatus {
            durable_seq: self.durable_seq,
            permanent_error: self.permanent_flush_error.clone(),
        });
    }

    fn publish_durable(&self) {
        self.publish_flush_status();
        publish_live_watermarks(self);
    }

    fn notify_flush_failure(&mut self) {
        self.publish_flush_status();
        self.activity = None;
    }
}

/// Returns whether the committed prefix ended a Turn.
fn apply_committed_flush(
    session: &mut SessionRuntime,
    commit: AppendCommit,
    process_pending_bytes: &AtomicUsize,
) -> bool {
    let mut committed_cancellations = Vec::new();
    let mut terminal = None;
    let mut released = 0;
    while session
        .pending
        .front()
        .is_some_and(|fact| fact.seq() <= commit.durable_seq)
    {
        let fact = session.pending.pop_front().expect("front existed");
        released += fact.encoded_len();
        match fact.body() {
            SessionFactBody::CancelRequested { turn_id, .. } => {
                if let Some(turn) = session.turns.get(turn_id) {
                    committed_cancellations.push(turn.cancellation());
                }
            }
            SessionFactBody::TurnTerminal { turn_id, .. } => terminal = Some(turn_id.clone()),
            _ => {}
        }
    }
    if released != 0 {
        session.pending_bytes -= released;
        process_pending_bytes.fetch_sub(released, Ordering::AcqRel);
    }
    session.creation = None;
    session.retry_failures = 0;
    session.retry_not_before = None;
    session.durable_seq = commit.durable_seq;
    session.publish_durable();
    for cancellation in committed_cancellations {
        cancellation.cancel();
    }
    if let Some(turn_id) = terminal {
        session.remove_turn(&turn_id);
        return true;
    }
    false
}

mod admission;
mod auto_review;
mod captured_history;
mod commands;
mod continuation;
mod contributions;
mod controlled_work;
mod domains;
mod ending;
mod evidence;
mod execution;
mod execution_admission;
mod finalization;
mod fork_domains;
mod fork_history;
mod generations;
mod human_wait;
mod inbox;
mod jobs;
mod lifecycle;
mod maintenance;
mod manual_compaction;
mod notifications;
mod projection;
mod reconciliation;
mod resource;
mod structured;
use notifications::{SessionWatch, SessionWatchHub};
mod completion_reply;
mod observation;
mod plugin_records;
mod queue_mutation;
mod recovery;
mod store_reads;
mod tool_origin;
mod turn_service;
mod turn_state;
mod working_directory;

use observation::{
    activation_outcome, activation_terminal_controls, completion_message, completion_message_id,
    control_tail, durable_observation_next, fill_observation_page, list_direct_agent_children,
    message_receipt, observation_next, observe_agent_wait_change, read_facts_bounded,
    read_header_bounded, read_mailbox_selection, read_observed_facts, read_turn_boundary_bounded,
    read_turn_facts_bounded, read_validated_header_bounded,
};
use recovery::{
    is_terminal_fact, load_control_state, read_stored_outcome, repair_unfinished_session,
};
use turn_state::{
    apply_executor_body, apply_recovered_fact, bounded_diagnostic, canonicalize_terminal,
    clone_turn_control, deregister_executor, enqueue, install_staged_turn, kernel_turn_error,
    lock_state, next_fact, publish_live_watermarks, push_pending, reserve_pending,
    submission_conflict, turn_composition_error, turn_kernel_error, turn_not_found,
    turn_store_error,
};

struct ObservationState {
    inner: Weak<KernelInner>,
    session_id: SessionId,
    cursor: u64,
    durable_target: u64,
    live_target: u64,
    receiver: watch::Receiver<LiveWatermarks>,
    flush_status: Option<watch::Receiver<FlushStatus>>,
    durable_facts: VecDeque<ObservedFact>,
    ended: bool,
    _observer_lease: ObserverLease,
}

enum ObservationPageKind {
    Control,
    Fact,
}

struct DurableObservationState {
    inner: Weak<KernelInner>,
    session_id: SessionId,
    control_seq: u64,
    fact_seq: u64,
    pending: VecDeque<SessionObservation>,
    watch: SessionWatch,
    next_page: ObservationPageKind,
    read_controls: bool,
    recheck_at: Instant,
    read_facts: bool,
    stopped: bool,
    _observer_lease: ObserverLease,
}

mod observer_resources;
use observer_resources::{ObserverKind, ObserverLease};
pub use observer_resources::{ObserverSnapshot, ObserverUsage};

enum ObservationSignal {
    Update(std::result::Result<(), watch::error::RecvError>),
    Flush(std::result::Result<(), watch::error::RecvError>),
}

/// Closed Kernel construction and durable-worker failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum KernelError {
    /// Session protocol rejected an internally constructed durable value.
    #[error(transparent)]
    Session(#[from] rsi_agent_session_protocol::SessionError),
    /// Mechanical Store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A durable session's Agent preset could not produce a healthy generation.
    #[error("Agent composition failed: {0}")]
    Composition(String),
    /// Configured process-wide resource admission was exhausted or invalid.
    #[error("Agent Kernel capacity failed: {0}")]
    Capacity(String),
    /// Speculative suffix could not become durable.
    #[error("Agent flush failed: {0}")]
    Flush(String),
    /// Kernel state became contradictory.
    #[error("Agent Kernel invariant failed: {0}")]
    Invariant(String),
    /// Bounded final shutdown failed.
    #[error("Agent Kernel shutdown failed: {0}")]
    Shutdown(String),
}

/// Kernel result.
pub type Result<T> = std::result::Result<T, KernelError>;

/// Ordinary Kernel factory requiring exact Agent Store and composition supplies.
#[derive(Clone, Copy, Debug, Default)]
pub struct KernelFactory;

#[async_trait]
impl PluginFactory for KernelFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let limits = if desired.is_null() {
            KernelLimits::default()
        } else {
            rsi_counters::observe!(Serialization, KernelLimits::deserialize(desired))
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?
        };
        let validated = ValidatedKernelLimits::new(limits)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        Ok(PreparedActivation::unchanged_with_state(
            validated,
            std::mem::size_of::<ValidatedKernelLimits>(),
        )
        .requiring_local::<SessionStoreContract>()
        .requiring_local::<AgentCompositionContract>())
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let limits = plan.take_state::<ValidatedKernelLimits>()?;
        let plugin_receipts = plan
            .context()
            .lookup_local::<PluginToolReceiptReaderContract>();
        let kernel = AgentKernel::recover_with_validated_limits(
            plan.local::<SessionStoreContract>()?,
            plan.local::<AgentCompositionContract>()?,
            Arc::new(SystemClock),
            limits,
            Some(plan.context().clone()),
            plugin_receipts.as_deref(),
        )
        .await
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        lock_state(&kernel.inner).finalizers.runtime = Some(plan.context().runtime_identity());
        let kernel = Arc::new(kernel);
        plan.provide_locals([
            LocalService::new::<TurnServiceContract>(kernel.clone()),
            LocalService::new::<TurnExecutionContract>(kernel.clone()),
            LocalService::new::<TurnFinalizationContract>(kernel.clone()),
            LocalService::new::<rsi_agent_turn_protocol::SessionCommandsContract>(kernel.clone()),
            LocalService::new::<rsi_agent_turn_protocol::SessionProjectionsContract>(
                kernel.clone(),
            ),
            LocalService::new::<rsi_agent_turn_protocol::SessionContinuationsContract>(
                kernel.clone(),
            ),
            LocalService::new::<rsi_agent_turn_protocol::TurnJobsContract>(kernel.clone()),
            LocalService::new::<rsi_agent_turn_protocol::SessionResourcesContract>(kernel.clone()),
        ])?;

        let worker = kernel.start_workers();
        plan.defer(
            "shutdown Agent Kernel",
            Box::new(move || {
                Box::pin(async move {
                    kernel
                        .shutdown(worker)
                        .await
                        .map_err(|error| error.to_string())
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests;

mod mutation;

/// Owned flush and settlement tasks. Dropping their handles aborts both workers.
#[must_use = "transfer these workers to shutdown for an orderly drain"]
#[derive(Debug)]
pub struct KernelWorkers {
    flush: AbortOnDropHandle<()>,
    settlement: AbortOnDropHandle<()>,
}

impl KernelWorkers {
    /// Stops and joins the workers without a final flush, as on an abrupt stop.
    /// Admitted commit tasks retain their ownership independently.
    pub async fn abort(self) {
        self.flush.abort();
        self.settlement.abort();
        let _ = self.flush.await;
        let _ = self.settlement.await;
    }
}

mod ready;

#[cfg(test)]
#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
mod execution_fixture;
