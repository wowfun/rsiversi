//! Ordinary durable Agent executor over exact Local dependencies.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod approval;
mod checkpoint;
mod compaction;
mod controlled_work;
mod jobs;
mod manual_compaction;
mod observation;
mod parallelism;
mod review;

use checkpoint::{CheckpointRequest, CheckpointScheduler, run_checkpoint_writer};

use async_trait::async_trait;
use futures_util::{FutureExt as _, StreamExt as _};
use rsi_agent_composition_protocol::AgentCompositionPin;
use rsi_agent_context::{ContextLimits, ContextPage, ModelContextState};
use rsi_agent_session_protocol::{
    EffectId, EffectKind, MAXIMUM_AGENT_DIAGNOSTIC_BYTES, RequestedToolCall, SessionFact,
    SessionFactBody, SessionId, TurnId, TurnOutcome,
};
use rsi_agent_turn_protocol::{
    PublishAttempt, TurnClaim, TurnError, TurnExecution, TurnExecutionContract, TurnFinalization,
    TurnFinalizationContext, TurnFinalizationContract, TurnFinalizationError,
};
use rsi_ai_protocol::{
    DispatchStatus, ErrorKind, FinishReason, ImageAssembler, ImageCall, ImageCallContract,
    ImageEvent, ImageRequest, LanguageCall, LanguageCallContract, LanguageEvent, ModelRef,
    PreparedCallSnapshot, ToolCallKind,
};
use rsi_approval_protocol::{
    Approval, ApprovalContract, ApprovalDecision, ApprovalError, ApprovalRequest, ApprovalSubject,
};
use rsi_counters::Mutex;
use rsi_jobs::{JobScopeAuthority, JobScopeId, Jobs, JobsContract};
use rsi_media_protocol::{Media, MediaContract, MediaRef};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_sandbox::{Sandbox, SandboxContract, SandboxMode};
use rsi_tools_protocol::{
    PreparedToolCall, RetainedToolFailureKind, RetainedToolResult, ToolCall, ToolError,
    ToolExecutionPolicy, ToolInvocation, ToolLaneParkingAuthority, ToolLaneParkingService,
    ToolResult, ToolResultIdentity, ToolScheduling, ToolStart,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

const EXECUTOR_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const STOPPED_DRIVE_GRACE: Duration =
    EXECUTOR_SHUTDOWN_TIMEOUT.saturating_sub(Duration::from_secs(1));
const MAXIMUM_DURABILITY_WAIT_MS: u64 = 5 * 60 * 1_000;
const MAXIMUM_FINALIZATION_WAIT_MS: u64 = 5 * 60 * 1_000;
const MAXIMUM_RETAINED_TOOL_WAIT_MS: u64 = 5 * 60 * 1_000;
const MAXIMUM_EXECUTOR_ACTIVE_TURNS: usize = 256;

tokio::task_local! {
    static EXECUTOR_LANE_PARKING: ToolLaneParkingAuthority;
}

#[derive(Debug)]
struct ExecutorLaneParking {
    admission: Arc<Semaphore>,
    permit: Mutex<Option<OwnedSemaphorePermit>>,
    stop: CancellationToken,
    closed: CancellationToken,
}

impl ExecutorLaneParking {
    fn close(&self) {
        self.closed.cancel();
        self.permit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

#[async_trait]
impl ToolLaneParkingService for ExecutorLaneParking {
    async fn park(&self) -> rsi_tools_protocol::Result<()> {
        let mut current = self
            .permit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.closed.is_cancelled() {
            return Err(ToolError::ShuttingDown);
        }
        let permit = current
            .take()
            .ok_or_else(|| ToolError::InvalidInput("executor lane is already parked".into()))?;
        drop(current);
        drop(permit);
        Ok(())
    }

    async fn resume(&self, cancellation: CancellationToken) -> rsi_tools_protocol::Result<()> {
        let permit = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(ToolError::Cancelled),
            () = self.closed.cancelled() => return Err(ToolError::ShuttingDown),
            () = self.stop.cancelled() => return Err(ToolError::ShuttingDown),
            permit = async { rsi_counters::observe!(Budgets); Arc::clone(&self.admission).acquire_owned().await } => {
                permit.map_err(|_| ToolError::ShuttingDown)?
            }
        };
        let mut current = self
            .permit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if self.closed.is_cancelled() || self.stop.is_cancelled() {
            return Err(ToolError::ShuttingDown);
        }
        if current.is_some() {
            return Err(ToolError::InvalidInput(
                "executor lane resumed more than once".into(),
            ));
        }
        *current = Some(permit);
        Ok(())
    }
}

/// Explicit executor instance configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorConfig {
    /// Independent optional evidence allowance for each Tool invocation.
    #[serde(default = "default_optional_tool_evidence_bytes")]
    pub optional_tool_evidence_bytes: usize,
    /// Require and await the explicitly composed execution observer.
    #[serde(default)]
    pub observe_execution: bool,
    /// Exact registration identity, unique in one Kernel generation.
    pub executor_id: String,
    /// Maximum turns active across distinct Sessions.
    #[serde(default = "default_maximum_active_turns")]
    pub maximum_active_turns: usize,
    /// Maximum concurrent bodies in a model's parallel-safe Tool batch.
    #[serde(default = "default_maximum_parallel_tool_calls")]
    pub maximum_parallel_tool_calls: usize,
    /// Maximum projected Language messages.
    #[serde(default = "default_context_messages")]
    pub max_context_messages: usize,
    /// Maximum projected canonical message bytes.
    #[serde(default = "default_context_bytes")]
    pub max_context_bytes: usize,
    /// Maximum wait for one exact Fact prefix to become durable.
    #[serde(default = "default_durability_wait_ms")]
    pub durability_wait_ms: u64,
    /// Maximum wait for the complete pre-terminal finalizer snapshot.
    #[serde(default = "default_finalization_wait_ms")]
    pub finalization_wait_ms: u64,
    /// Maximum settlement wait after cancellation or during post-terminal retirement.
    #[serde(default = "default_retained_tool_wait_ms")]
    pub retained_tool_wait_ms: u64,
    /// Minimum newly ingested canonical Facts since the last valid checkpoint before writing `.ckpt.zst`.
    #[serde(default = "default_checkpoint_min_facts")]
    pub checkpoint_min_facts: u64,
    /// Minimum newly ingested canonical Fact bytes since the last valid checkpoint before writing `.ckpt.zst`.
    #[serde(default = "default_checkpoint_min_bytes")]
    pub checkpoint_min_bytes: usize,
}

/// Default minimum newly ingested Fact count before background `.ckpt.zst` persistence.
pub const DEFAULT_CHECKPOINT_MIN_FACTS: u64 = 1_024;
/// Default minimum newly ingested canonical Fact bytes before background `.ckpt.zst` persistence.
pub const DEFAULT_CHECKPOINT_MIN_BYTES: usize = 512 * 1024;

const fn default_optional_tool_evidence_bytes() -> usize {
    32 * 1024
}

const fn default_context_messages() -> usize {
    rsi_agent_context::DEFAULT_CONTEXT_MESSAGES
}

const fn default_maximum_active_turns() -> usize {
    1
}

const fn default_maximum_parallel_tool_calls() -> usize {
    10
}

const fn default_context_bytes() -> usize {
    rsi_agent_context::DEFAULT_CONTEXT_BYTES
}

const fn default_durability_wait_ms() -> u64 {
    30_000
}

const fn default_finalization_wait_ms() -> u64 {
    30_000
}

const fn default_retained_tool_wait_ms() -> u64 {
    30_000
}

const fn default_checkpoint_min_facts() -> u64 {
    DEFAULT_CHECKPOINT_MIN_FACTS
}

const fn default_checkpoint_min_bytes() -> usize {
    DEFAULT_CHECKPOINT_MIN_BYTES
}

impl ExecutorConfig {
    fn validate(&self) -> Result<()> {
        if !(1..=rsi_ai_protocol::MAX_CONTENT_BLOCKS).contains(&self.maximum_parallel_tool_calls) {
            return Err(ExecutorError::Invalid(format!(
                "maximum_parallel_tool_calls must be within 1..={}",
                rsi_ai_protocol::MAX_CONTENT_BLOCKS
            )));
        }
        if self.optional_tool_evidence_bytes > 1024 * 1024 {
            return Err(ExecutorError::Invalid(
                "optional_tool_evidence_bytes exceeds 1 MiB".into(),
            ));
        }
        rsi_agent_session_protocol::validate_identifier("executor", &self.executor_id)
            .map_err(|error| ExecutorError::Invalid(error.to_string()))?;
        if self.maximum_active_turns == 0
            || self.maximum_active_turns > MAXIMUM_EXECUTOR_ACTIVE_TURNS
        {
            return Err(ExecutorError::Invalid(format!(
                "maximum_active_turns must be within 1..={MAXIMUM_EXECUTOR_ACTIVE_TURNS}"
            )));
        }
        ContextLimits::new(self.max_context_messages, self.max_context_bytes)
            .map_err(|error| ExecutorError::Invalid(error.to_string()))?;
        if self.durability_wait_ms == 0 || self.durability_wait_ms > MAXIMUM_DURABILITY_WAIT_MS {
            return Err(ExecutorError::Invalid(format!(
                "durability_wait_ms must be within 1..={MAXIMUM_DURABILITY_WAIT_MS}"
            )));
        }
        if self.finalization_wait_ms == 0
            || self.finalization_wait_ms > MAXIMUM_FINALIZATION_WAIT_MS
        {
            return Err(ExecutorError::Invalid(format!(
                "finalization_wait_ms must be within 1..={MAXIMUM_FINALIZATION_WAIT_MS}"
            )));
        }
        if self.retained_tool_wait_ms == 0
            || self.retained_tool_wait_ms > MAXIMUM_RETAINED_TOOL_WAIT_MS
        {
            return Err(ExecutorError::Invalid(format!(
                "retained_tool_wait_ms must be within 1..={MAXIMUM_RETAINED_TOOL_WAIT_MS}"
            )));
        }
        if self.checkpoint_min_facts == 0 {
            return Err(ExecutorError::Invalid(
                "checkpoint_min_facts must be at least 1".into(),
            ));
        }
        if self.checkpoint_min_bytes == 0 {
            return Err(ExecutorError::Invalid(
                "checkpoint_min_bytes must be at least 1".into(),
            ));
        }
        Ok(())
    }

    const fn durability_wait(&self) -> Duration {
        Duration::from_millis(self.durability_wait_ms)
    }

    const fn finalization_wait(&self) -> Duration {
        Duration::from_millis(self.finalization_wait_ms)
    }

    const fn retained_tool_wait(&self) -> Duration {
        Duration::from_millis(self.retained_tool_wait_ms)
    }
}

#[derive(Debug)]
struct RetainedContext {
    session_id: SessionId,
    builder: rsi_agent_context::ContextBuilderIdentity,
    limits: ContextLimits,
    fold: ModelContextState,
}

impl RetainedContext {
    fn into_matching_fold(
        self,
        session_id: &SessionId,
        builder: &rsi_agent_context::ContextBuilderIdentity,
        limits: ContextLimits,
        header: &rsi_agent_session_protocol::SessionHeader,
        accepted_seq: u64,
        live_seq: u64,
    ) -> Option<ModelContextState> {
        (self.session_id == *session_id
            && self.builder == *builder
            && self.limits == limits
            && self.fold.header() == header
            && self.fold.through_seq() < accepted_seq
            && self.fold.through_seq() <= live_seq)
            .then_some(self.fold)
    }
}

#[derive(Debug)]
struct Driver {
    stopped: CancellationToken,
    scope: rsi_meta::Context,
    observer: Option<Arc<dyn rsi_agent_turn_protocol::ExecutionObserver>>,
    evidence: Mutex<evidence::EvidenceCache>,
    retained_context: Mutex<Option<RetainedContext>>,
    turns: Arc<dyn TurnExecution>,
    finalization: Arc<dyn TurnFinalization>,
    language: Arc<dyn LanguageCall>,
    image: Arc<dyn ImageCall>,
    media: Arc<dyn Media>,
    approval: Arc<dyn Approval>,
    sandbox: Arc<dyn Sandbox>,
    jobs: Arc<dyn Jobs>,
    controlled_work: Mutex<BTreeMap<(SessionId, TurnId), RunningTurn>>,
    retirement_tasks: Mutex<Vec<JoinHandle<()>>>,
    observations: observation::Observations,
    parallelism: Arc<parallelism::Parallelism>,
    checkpoints: Arc<CheckpointScheduler>,
    config: ExecutorConfig,
    context_budget: rsi_agent_context::ContextBudget,
}

#[derive(Debug)]
struct RunningTurn {
    claim: Option<TurnClaim>,
    work: Arc<controlled_work::Tracker>,
    tools: BTreeMap<ToolResultIdentity, TrackedTool>,
    region: Option<RegionWork>,
}

#[derive(Debug)]
struct RegionWork {
    cancel: CancellationToken,
    done: CancellationToken,
}

#[derive(Debug)]
struct TrackedTool {
    composition: AgentCompositionPin,
    settlement: controlled_work::Guard,
}

struct PreparedToolEffect {
    intent: Arc<SessionFact>,
    effect_id: EffectId,
    identity: ToolResultIdentity,
    prepared: Box<dyn PreparedToolCall>,
}

enum ToolInput<'a> {
    Model(RequestedToolCall<'a>),
    Prepared(Box<ToolPreparation>),
    Nested(ToolCall),
}

struct PendingToolEffect {
    exempt: bool,
    origin: rsi_agent_session_protocol::ToolOrigin,
    program_role: rsi_tools_protocol::ToolProgramRole,
    effect_id: EffectId,
    identity: ToolResultIdentity,
    name: String,
    arguments: Value,
    approval: Option<rsi_approval_protocol::ApprovalOutcome>,
    parallel_safe: bool,
    prepared: Box<dyn PreparedToolCall>,
}

struct ShortCircuitToolEffect {
    origin: rsi_agent_session_protocol::ToolOrigin,
    program_role: rsi_tools_protocol::ToolProgramRole,
    effect_id: EffectId,
    identity: ToolResultIdentity,
    name: String,
    arguments: Value,
    approval: Option<rsi_approval_protocol::ApprovalOutcome>,
    parallel_safe: bool,
    result: ToolResult,
    cold_receipt: Option<Arc<dyn rsi_tools_protocol::ColdToolReceiptSink>>,
}

enum ToolPreparation {
    Ready(PendingToolEffect),
    ShortCircuit(ShortCircuitToolEffect),
    Rejected(Box<SessionFactBody>),
}

async fn select_drive_or_stop(
    stop: &CancellationToken,
    drive: impl Future<Output = std::result::Result<(), DriveFailure>>,
) -> std::result::Result<(), DriveFailure> {
    tokio::pin!(drive);
    tokio::select! {
        biased;
        result = &mut drive => result,
        () = stop.cancelled() => {
            // Controlled shutdown lets a started attempt settle its accepted prefix.
            // A stuck external component still cannot prevent bounded host shutdown.
            tokio::time::timeout(STOPPED_DRIVE_GRACE, drive).await.unwrap_or(Err(DriveFailure::Stopped))
        },
    }
}

mod contributions;
mod driver;
mod evidence;
mod execution_support;
mod parallel_tools;
mod program;
mod tool_settlement;

use execution_support::{
    CombinedCancellation, DriveFailure, admit_claim_execution, ai_failure,
    apply_finalization_failure, bounded, combine_cancellation, context_failure, failed,
    failure_outcome, fatal, image_ai_failure, image_operation_failure, next_effect_id,
    next_effect_id_with_sample, publish_nonterminal_with_capacity_retry, publish_terminal,
    run_executor_pool, tool_failure,
};

#[derive(Debug)]
enum ModelAttempt {
    Output {
        effect: EffectId,
        settlement_seq: u64,
        attempt: rsi_agent_session_protocol::ModelAttemptLog,
    },
    Incomplete {
        recover: bool,
    },
    Retry(rsi_agent_session_protocol::ScheduledModelRetry),
    ContextLimit,
}

enum AttemptSlot {
    First,
    Scheduled(rsi_agent_session_protocol::ScheduledModelRetry),
    Final,
}

struct ModelStreamContext<'a> {
    profile: &'a rsi_ai_protocol::LanguageProfile,
    origin: &'a mut rsi_ai_protocol::LanguageCallOrigin,
    live: Box<dyn rsi_agent_turn_protocol::ModelAttemptLease>,
    purpose: rsi_agent_session_protocol::ModelEventPurpose,
    claim: &'a TurnClaim,
    effect_id: &'a EffectId,
    snapshot: &'a PreparedCallSnapshot,
    retry_attempt: Option<u8>,
    lowered_cap: bool,
    cancellation: &'a CancellationToken,
    stop: &'a CancellationToken,
}

struct ImageStreamContext<'a> {
    claim: &'a TurnClaim,
    effect_id: &'a EffectId,
    expected_outputs: usize,
    stop: &'a CancellationToken,
    combined: CombinedCancellation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ModelRequest {
    #[default]
    Initial,
    ToolFollowup,
    Stopping,
}

#[derive(Debug, Default)]
enum ScannedEnding {
    #[default]
    Open,
    StructuredResult,
    Terminal,
}

#[derive(Debug, Default)]
struct ScannedTurn {
    model: Option<ModelRef>,
    reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    image: Option<(ModelRef, ImageRequest)>,
    ending: ScannedEnding,
    completed_model_without_successor: bool,
    completed_model_source: Option<EffectId>,
    conversation_source: Option<EffectId>,
    region_effect: Option<EffectId>,
    pending_model_calls: BTreeSet<String>,
    max_tokens: bool,
    request: ModelRequest,
    effects: Vec<ResumeEffect>,
    turn_policy: Option<ResolvedTurnPolicy>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ResolvedTurnPolicy {
    sandbox: SandboxMode,
    require_approval: bool,
}

#[derive(Debug)]
enum ResumeEffect {
    Model {
        effect_id: EffectId,
        started: bool,
    },
    Image {
        effect_id: EffectId,
        started: bool,
    },
    Tool {
        intent: Arc<SessionFact>,
        effect_id: EffectId,
        identity: ToolResultIdentity,
        started: bool,
    },
}

#[allow(clippy::too_many_lines)]
fn scan_turn(
    claim: &TurnClaim,
    state: &mut ScannedTurn,
    facts: &[Arc<SessionFact>],
) -> std::result::Result<(), &'static str> {
    for fact in facts {
        match fact.body() {
            SessionFactBody::TurnAccepted {
                turn_id,
                model,
                reasoning_effort,
                sandbox,
                require_approval,
                ..
            } if turn_id == claim.turn_id() => {
                state.model.clone_from(model);
                state.reasoning_effort.clone_from(reasoning_effort);
                state.turn_policy = Some(ResolvedTurnPolicy {
                    sandbox: *sandbox,
                    require_approval: *require_approval,
                });
            }
            SessionFactBody::MessageTurnAccepted {
                turn_id,
                model,
                reasoning_effort,
                sandbox,
                require_approval,
                ..
            } if turn_id == claim.turn_id() => {
                state.model.clone_from(model);
                state.reasoning_effort.clone_from(reasoning_effort);
                state.turn_policy = Some(ResolvedTurnPolicy {
                    sandbox: *sandbox,
                    require_approval: *require_approval,
                });
            }
            SessionFactBody::ImageRequested {
                turn_id,
                model,
                request,
            } if turn_id == claim.turn_id() => {
                state.image = Some((model.clone(), request.clone()));
            }
            SessionFactBody::ModelIntent {
                turn_id,
                effect_id,
                purpose,
                ..
            } if turn_id == claim.turn_id() => {
                if purpose.is_region() {
                    state.region_effect = Some(effect_id.clone());
                    continue;
                }
                if matches!(
                    purpose,
                    rsi_agent_session_protocol::ModelPurpose::Conversation
                ) {
                    state.conversation_source = Some(effect_id.clone());
                    state.request = ModelRequest::ToolFollowup;
                    state.pending_model_calls.clear();
                }
                state.completed_model_without_successor = false;
                state.completed_model_source = None;
                state.effects.push(ResumeEffect::Model {
                    effect_id: effect_id.clone(),
                    started: false,
                });
            }
            SessionFactBody::ModelStarted { turn_id, effect_id } if turn_id == claim.turn_id() => {
                if state.region_effect.as_ref() == Some(effect_id) {
                    continue;
                }
                let Some(ResumeEffect::Model { started, .. }) = state.effects.iter_mut().find(
                    |effect| matches!(effect, ResumeEffect::Model { effect_id: current, .. } if current == effect_id),
                ) else {
                    return Err("model start lacks exact intent");
                };
                *started = true;
            }
            SessionFactBody::ImageIntent {
                turn_id, effect_id, ..
            } if turn_id == claim.turn_id() => {
                state.effects.push(ResumeEffect::Image {
                    effect_id: effect_id.clone(),
                    started: false,
                });
            }
            SessionFactBody::ImageStarted { turn_id, effect_id } if turn_id == claim.turn_id() => {
                let Some(ResumeEffect::Image { started, .. }) = state.effects.iter_mut().find(
                    |effect| matches!(effect, ResumeEffect::Image { effect_id: current, .. } if current == effect_id),
                ) else {
                    return Err("Image start lacks exact intent");
                };
                *started = true;
            }
            SessionFactBody::ModelAttemptSettled {
                turn_id,
                effect_id,
                attempt,
                ..
            } if turn_id == claim.turn_id() => {
                if state.region_effect.as_ref() == Some(effect_id) {
                    state.region_effect = None;
                    continue;
                }
                let Some(index) = state.effects.iter().position(
                    |effect| matches!(effect, ResumeEffect::Model { effect_id: current, started: true, .. } if current == effect_id),
                ) else { return Err("model settlement lacks exact start"); };
                state.effects.remove(index);
                state.completed_model_without_successor = true;
                if state.conversation_source.as_ref() == Some(effect_id) {
                    let terminal = attempt.terminal();
                    if !matches!(
                        terminal,
                        LanguageEvent::Finished {
                            reason: FinishReason::ToolCalls,
                            ..
                        }
                    ) {
                        state.max_tokens |= matches!(
                            terminal,
                            LanguageEvent::Finished {
                                reason: FinishReason::MaxTokens,
                                ..
                            }
                        );
                        state.pending_model_calls.clear();
                        continue;
                    }
                    state.completed_model_source = Some(effect_id.clone());
                    for record in attempt.records() {
                        if let rsi_agent_session_protocol::ModelStreamRecord::Event {
                            e:
                                LanguageEvent::ContentStarted {
                                    content: rsi_ai_protocol::ContentStart::ToolCall { id, .. },
                                    ..
                                },
                            ..
                        } = record
                        {
                            state.pending_model_calls.insert(id.clone());
                        }
                    }
                }
            }
            SessionFactBody::ToolCallsSuperseded {
                turn_id,
                source_model_effect_id,
            } if turn_id == claim.turn_id() => {
                if state.completed_model_source.as_ref() != Some(source_model_effect_id)
                    || state.pending_model_calls.is_empty()
                {
                    return Err("Tool supersession lacks its completed model source");
                }
                state.completed_model_without_successor = false;
                state.pending_model_calls.clear();
            }
            SessionFactBody::ToolRejected {
                turn_id,
                identity,
                origin: rsi_agent_session_protocol::ToolOrigin::Model { .. },
                ..
            } if turn_id == claim.turn_id() => {
                state.pending_model_calls.remove(identity.call_id());
                state.completed_model_without_successor = true;
            }
            SessionFactBody::ToolIntent {
                turn_id,
                effect_id,
                identity,
                origin,
                ..
            } if turn_id == claim.turn_id() => {
                if matches!(origin, rsi_agent_session_protocol::ToolOrigin::Model { .. }) {
                    state.completed_model_without_successor = false;
                    state.pending_model_calls.remove(identity.call_id());
                }
                state.effects.push(ResumeEffect::Tool {
                    intent: Arc::clone(fact),
                    effect_id: effect_id.clone(),
                    identity: identity.clone(),
                    started: false,
                });
            }
            SessionFactBody::ToolStarted {
                turn_id,
                effect_id,
                identity,
            } if turn_id == claim.turn_id() => {
                let Some(ResumeEffect::Tool { started, .. }) = state.effects.iter_mut().find(
                    |effect| matches!(effect, ResumeEffect::Tool { effect_id: current, identity: current_identity, .. } if current == effect_id && current_identity == identity),
                ) else {
                    return Err("Tool start lacks exact intent");
                };
                *started = true;
            }
            SessionFactBody::ToolResult {
                turn_id,
                effect_id,
                identity,
                conclusion,
                result,
                ..
            } if turn_id == claim.turn_id() => {
                let Some(index) = state.effects.iter().position(
                    |effect| matches!(effect, ResumeEffect::Tool { effect_id: current, identity: current_identity, .. } if current == effect_id && current_identity == identity),
                ) else {
                    return Err("Tool result lacks exact start");
                };
                let effect = state.effects.remove(index);
                if conclusion.is_some() {
                    state.ending = ScannedEnding::StructuredResult;
                }
                if result.concludes_turn
                    && let ResumeEffect::Tool { intent, .. } = effect
                    && matches!(intent.body(), SessionFactBody::ToolIntent {
                        origin: rsi_agent_session_protocol::ToolOrigin::Model { effect_id }, ..
                    } if Some(effect_id) == state.conversation_source.as_ref())
                {
                    state.request = ModelRequest::Stopping;
                }
            }
            SessionFactBody::TurnTerminal { turn_id, .. } if turn_id == claim.turn_id() => {
                state.ending = ScannedEnding::Terminal;
                state.completed_model_without_successor = false;
                state.effects.clear();
            }
            SessionFactBody::TurnAccepted { .. }
            | SessionFactBody::MessageTurnAccepted { .. }
            | SessionFactBody::StepStarted { .. }
            | SessionFactBody::InputMessageClaimed { .. }
            | SessionFactBody::StepEnded { .. }
            | SessionFactBody::WorkspaceTouched { .. }
            | SessionFactBody::ImageRequested { .. }
            | SessionFactBody::CancelRequested { .. }
            | SessionFactBody::ModelIntent { .. }
            | SessionFactBody::ModelStarted { .. }
            | SessionFactBody::ImageIntent { .. }
            | SessionFactBody::ImageStarted { .. }
            | SessionFactBody::ImageOutput { .. }
            | SessionFactBody::ModelAttemptSettled { .. }
            | SessionFactBody::ToolIntent { .. }
            | SessionFactBody::ToolRejected { .. }
            | SessionFactBody::ToolStarted { .. }
            | SessionFactBody::ToolResult { .. }
            | SessionFactBody::ToolCallsSuperseded { .. }
            | SessionFactBody::TurnTerminal { .. }
            | SessionFactBody::ToolContextsClaimed { .. }
            | SessionFactBody::StepInputsPrepared { .. }
            | SessionFactBody::ImportedExchange { .. }
            | SessionFactBody::ManualCompaction { .. }
            | SessionFactBody::ContextCompactionInstalled { .. }
            | SessionFactBody::PluginContextCompacted { .. }
            | SessionFactBody::StepPrepared { .. } => {}
        }
    }
    Ok(())
}

/// Closed executor preparation failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ExecutorError {
    /// Invalid bounded configuration or identity generation.
    #[error("invalid Agent executor: {0}")]
    Invalid(String),
}

/// Executor result.
pub type Result<T> = std::result::Result<T, ExecutorError>;

/// Ordinary executor factory over Turn, AI, Media, and effect-owner Local contracts.
#[derive(Clone, Debug, Default)]
pub struct ExecutorFactory {
    /// An embedding Host may hold claims until its initial provider registrations finish.
    pub startup: Option<tokio::sync::watch::Receiver<bool>>,
}

fn executor_config_retained_bytes(config: &ExecutorConfig) -> rsi_meta::Result<usize> {
    std::mem::size_of::<ExecutorConfig>()
        .checked_add(config.executor_id.len())
        .ok_or_else(|| MetaError::InvalidInput("executor retained byte count overflowed".into()))
}

#[async_trait]
#[allow(clippy::too_many_lines)]
impl PluginFactory for ExecutorFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: ExecutorConfig = ExecutorConfig::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        let retained = executor_config_retained_bytes(&config)?;
        let observe = config.observe_execution;
        let prepared = PreparedActivation::unchanged_with_state(config, retained)
            .requiring_local::<rsi_agent_context::ContextBudgetContract>()
            .requiring_local::<TurnExecutionContract>()
            .requiring_local::<TurnFinalizationContract>()
            .requiring_local::<LanguageCallContract>()
            .requiring_local::<ImageCallContract>()
            .requiring_local::<MediaContract>()
            .requiring_local::<ApprovalContract>()
            .requiring_local::<SandboxContract>()
            .requiring_local::<JobsContract>();
        Ok(if observe {
            prepared.requiring_local::<rsi_agent_turn_protocol::ExecutionObserverContract>()
        } else {
            prepared
        })
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<ExecutorConfig>()?;
        let parallelism =
            parallelism::Parallelism::attach(plan.context(), config.maximum_parallel_tool_calls)
                .await?;
        let context_budget = plan
            .local::<rsi_agent_context::ContextBudgetContract>()?
            .as_ref()
            .clone();
        let turns = plan.local::<TurnExecutionContract>()?;
        let finalization = plan.local::<TurnFinalizationContract>()?;
        let lease = turns
            .register_with_lanes(config.executor_id.clone(), config.maximum_active_turns)
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let checkpoint_turns = Arc::clone(&turns);
        let checkpoints = Arc::new(CheckpointScheduler::new());
        let stop = CancellationToken::new();
        let driver = Arc::new(Driver {
            stopped: stop.clone(),
            scope: plan.context().clone(),
            observer: if config.observe_execution {
                Some(plan.local::<rsi_agent_turn_protocol::ExecutionObserverContract>()?)
            } else {
                None
            },
            evidence: Mutex::new(evidence::EvidenceCache::default()),
            retained_context: Mutex::new(None),
            turns,
            finalization,
            language: plan.local::<LanguageCallContract>()?,
            image: plan.local::<ImageCallContract>()?,
            media: plan.local::<MediaContract>()?,
            approval: plan.local::<ApprovalContract>()?,
            sandbox: plan.local::<SandboxContract>()?,
            jobs: plan.local::<JobsContract>()?,
            controlled_work: Mutex::new(BTreeMap::new()),
            retirement_tasks: Mutex::new(Vec::new()),
            observations: observation::Observations::default(),
            parallelism,
            checkpoints: Arc::clone(&checkpoints),
            context_budget,
            config,
        });
        plan.provide_local::<rsi_agent_turn_protocol::ManualCompactorContract>(driver.clone())?;
        let task_stop = stop.clone();
        let task_driver = Arc::clone(&driver);
        let startup = self.startup.clone();
        let mut worker = tokio::spawn(async move {
            if let Some(mut ready) = startup {
                tokio::select! {
                    biased;
                    () = task_stop.cancelled() => return Ok(()),
                    started = ready.wait_for(|started| *started) => if started.is_err() { return Ok(()) },
                }
            }
            let result = run_executor_pool(task_driver, task_stop).await;
            drop(lease);
            result
        });
        let checkpoint_scheduler = Arc::clone(&checkpoints);
        let mut checkpoint_worker = tokio::spawn(async move {
            run_checkpoint_writer(checkpoint_turns, checkpoint_scheduler).await;
        });
        plan.defer(
            "shutdown Agent executor",
            Box::new(move || {
                Box::pin(async move {
                    stop.cancel();
                    let deadline = tokio::time::Instant::now() + EXECUTOR_SHUTDOWN_TIMEOUT;
                    let mut failures = Vec::new();
                    let pool_cleaned = match tokio::time::timeout_at(deadline, &mut worker).await {
                        Ok(Ok(Ok(()))) => true,
                        Ok(Ok(Err(error))) => {
                            failures.push(error);
                            true
                        }
                        Ok(Err(error)) => {
                            failures.push(format!("Agent executor worker failed: {error}"));
                            false
                        }
                        Err(_) => {
                            failures.push("Agent executor worker shutdown timed out".into());
                            false
                        }
                    };
                    if !pool_cleaned {
                        worker.abort();
                        let _ = worker.await;
                        driver.abort_retirement_tasks().await;
                    }
                    checkpoints.close();
                    match tokio::time::timeout_at(deadline, &mut checkpoint_worker).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            failures.push(format!("Agent checkpoint worker failed: {error}"));
                        }
                        Err(_) => {
                            failures.push("Agent checkpoint worker shutdown timed out".into());
                            checkpoint_worker.abort();
                            let _ = checkpoint_worker.await;
                        }
                    }
                    if failures.is_empty() {
                        Ok(())
                    } else {
                        Err(failures.join("; "))
                    }
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests;
