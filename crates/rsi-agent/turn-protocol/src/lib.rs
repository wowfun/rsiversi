//! Process-local submit, cancel, observation, outcome, and executor contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use futures_util::Stream;
use rsi_agent_composition_protocol::{AgentCompositionPin, PreparedFreshSession};
use rsi_agent_session_protocol::{
    ActivationId, AgentControlRecord, AgentMessage, AgentPath, CancelReason, DomainStateView,
    EffectId, ForkTurnSelection, MessageDiscardReason, MessageId, SessionFact, SessionFactBody,
    SessionHeader, SessionId, StepId, StepToolName, TurnId, TurnOutcome, validate_identifier,
    validate_safe_diagnostic,
};
use rsi_meta_contract::LocalContract;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

mod command;
mod review;
pub use review::*;
mod controlled_work;
mod execution_observer;
pub use controlled_work::{ControlledWork, ControlledWorkReporter, ControlledWorkStatus};
pub use execution_observer::{
    ExecutionInterval, ExecutionObservationEnd, ExecutionObservationStart, ExecutionObserver,
    ExecutionObserverContract,
};
/// Provider-neutral, resolved language selection for one response.
#[derive(Debug, Clone)]
pub struct ReviewerRoute {
    /// Exact deployment, model and effort.
    pub selection: rsi_agent_session_protocol::ModelSelection,
    /// Calibration from the selected language profile.
    pub calibration: rsi_ai_protocol::ReviewCalibration,
}

/// Product choices for a prepared human prompt and an isolated automatic review.
/// The hook receives no Turn authority and must not block the executor.
pub trait ModelSupport: fmt::Debug + Send + Sync + 'static {
    /// Offers the original human text after input preparation selects its primary route.
    fn first_prompt(
        &self,
        header: &SessionHeader,
        turn_id: &TurnId,
        primary: &rsi_ai_protocol::ModelRef,
        text: &str,
    );

    /// Selects the reviewer or denies automatic review when the route is unavailable.
    fn reviewer(
        &self,
        header: &SessionHeader,
        primary: rsi_ai_protocol::ModelRef,
    ) -> Option<ReviewerRoute>;
}

/// Optional Host-owned language policy.
#[derive(Debug)]
pub struct ModelSupportContract;
impl LocalContract for ModelSupportContract {
    const KEY: &'static str = "rsi.agent.model-support";
    type Service = dyn ModelSupport;
}

mod initial_input;
pub use initial_input::{InitialTurnInput, initial_turn_input};
mod job_preview;
mod jobs;
pub use job_preview::{
    JobPreview, JobPreviewPage, JobPreviewRequest, JobPreviewStream, MAXIMUM_JOB_PREVIEW_BYTES,
};
pub use jobs::{
    MAXIMUM_TURN_JOBS_BYTES, MAXIMUM_TURN_JOBS_ITEMS, TurnJobStatusSource, TurnJobs,
    TurnJobsContract, TurnJobsPage, TurnJobsRequest,
};
mod subagent;
pub use subagent::SubagentModelPolicy;
mod program;
pub use program::*;
mod continuation;
pub use continuation::{
    ContinuationAction, ContinuationBinding, ContinuationIssuer, ContinuationLease,
    ContinuationReservation, SessionContinuations, SessionContinuationsContract,
    WeakContinuationLease,
};
mod projection;
mod resource;
pub use projection::{
    ActivityRevision, ResidentActivity, ResidentActivityPage, ResidentComposition,
    SessionActivityEvent, SessionProjectionChanges, SessionProjections, SessionProjectionsContract,
};
pub use resource::{SessionResources, SessionResourcesContract};
mod domain;
pub use command::{SessionCommands, SessionCommandsContract};
mod model_live;
mod observation;
pub use domain::{DomainMutation, DomainMutationReceipt, DomainPublication, DomainReadGuard};
pub use model_live::*;
pub use observation::{
    DEFAULT_MAXIMUM_RETAINED_OBSERVATION_BYTES, ObservationRetention, ObservedControl,
    ObservedFact, ObservedModel,
};

/// Kernel-owned issuer for exact resume admissions.
///
/// This public type is an integration seam between the Turn protocol and its
/// Kernel implementation. Application callers obtain tokens through
/// [`TurnService::prepare_resume`] and never need an issuer.
#[doc(hidden)]
#[derive(Clone)]
pub struct ResumeAdmissionIssuer {
    seal: Arc<()>,
}

impl ResumeAdmissionIssuer {
    /// Creates one issuer identity for one Turn-service instance.
    pub fn new() -> Self {
        Self { seal: Arc::new(()) }
    }

    /// Issues one move-only admission after validating Header/pin identity.
    pub fn issue(
        &self,
        header: SessionHeader,
        composition: AgentCompositionPin,
        composition_seq: Option<u64>,
    ) -> Result<PreparedResumeSession> {
        if composition.header_preset_id() != header.agent_preset_id()
            || composition
                .selection()
                .preset()
                .unwrap_or(header.agent_preset_id())
                != composition.preset_id()
        {
            return Err(TurnError::Invariant(
                "resume Header and composition preset identities differ".into(),
            ));
        }
        Ok(PreparedResumeSession {
            inner: Box::new(PreparedResumeSessionInner {
                execution: None,
                header,
                composition,
                composition_seq,
                issuer_seal: Arc::clone(&self.seal),
            }),
        })
    }

    /// Borrows parts only when this issuer created the token.
    pub fn inspect<'a>(
        &self,
        prepared: &'a PreparedResumeSession,
    ) -> Result<(&'a SessionHeader, &'a AgentCompositionPin)> {
        if !Arc::ptr_eq(&self.seal, &prepared.inner.issuer_seal) {
            return Err(TurnError::Invalid(
                "resume admission belongs to a different Turn service".into(),
            ));
        }
        Ok((&prepared.inner.header, &prepared.inner.composition))
    }

    /// Consumes parts only when this issuer created the token.
    pub fn consume(
        &self,
        prepared: PreparedResumeSession,
    ) -> Result<(SessionHeader, AgentCompositionPin)> {
        if !Arc::ptr_eq(&self.seal, &prepared.inner.issuer_seal) {
            return Err(TurnError::Invalid(
                "resume admission belongs to a different Turn service".into(),
            ));
        }
        let inner = *prepared.inner;
        Ok((inner.header, inner.composition))
    }
}

impl Default for ResumeAdmissionIssuer {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ResumeAdmissionIssuer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ResumeAdmissionIssuer(..)")
    }
}

/// Move-only authoritative Header and Agent-generation pin for one resume.
pub struct PreparedResumeSession {
    inner: Box<PreparedResumeSessionInner>,
}

struct PreparedResumeSessionInner {
    composition_seq: Option<u64>,
    execution: Option<rsi_execution::ExecutionLease>,
    header: SessionHeader,
    composition: AgentCompositionPin,
    issuer_seal: Arc<()>,
}

impl PreparedResumeSession {
    /// Current executable preset, including an owner's pre-Turn selection.
    pub fn preset_id(&self) -> &rsi_agent_session_protocol::AgentPresetId {
        self.inner.composition.preset_id()
    }
    /// Latest Domain or generation selection validated for a cold admission.
    pub fn composition_seq(&self) -> Option<u64> {
        self.inner.composition_seq
    }

    /// Binds this invocation to an exact live target owner; coordinates confer no authority.
    pub fn with_execution(mut self, execution: rsi_execution::ExecutionLease) -> Result<Self> {
        if execution.binding().location() != self.inner.header.coordinates().location() {
            return Err(TurnError::Invalid(
                "submission execution location differs".into(),
            ));
        }
        self.inner.execution = Some(execution);
        Ok(self)
    }
    /// Borrows the optional execution owner supplied at live ingress.
    pub fn execution(&self) -> Option<&rsi_execution::ExecutionLease> {
        self.inner.execution.as_ref()
    }

    /// Returns the authoritative durable Header selected by preparation.
    pub const fn header(&self) -> &SessionHeader {
        &self.inner.header
    }
}

impl fmt::Debug for PreparedResumeSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedResumeSession")
            .field("header", &self.inner.header)
            .field("composition", &self.inner.composition)
            .finish_non_exhaustive()
    }
}

/// Fresh or durable session selected by one submission.
#[derive(Debug)]
pub enum SubmitSession {
    /// First turn creates this prepared immutable header atomically on flush.
    Fresh(PreparedFreshSession),
    /// Existing durable session prepared by the same Turn-service instance.
    Resume(PreparedResumeSession),
}

impl SubmitSession {
    /// Retains the caller's exact execution owner on this frozen submission only.
    pub fn with_execution(self, execution: rsi_execution::ExecutionLease) -> Result<Self> {
        match self {
            Self::Fresh(prepared) => prepared
                .with_execution(execution)
                .map(Self::Fresh)
                .map_err(|error| TurnError::Invalid(error.to_string())),
            Self::Resume(prepared) => prepared.with_execution(execution).map(Self::Resume),
        }
    }
    /// Borrows the execution lease independently of the immutable composition pin.
    pub fn execution(&self) -> Option<&rsi_execution::ExecutionLease> {
        match self {
            Self::Fresh(prepared) => prepared.execution(),
            Self::Resume(prepared) => prepared.execution(),
        }
    }

    /// Returns the selected session identity.
    pub fn session_id(&self) -> &SessionId {
        match self {
            Self::Fresh(prepared) => prepared.header().session_id(),
            Self::Resume(prepared) => prepared.header().session_id(),
        }
    }

    /// Returns the exact immutable header selected for submission.
    pub fn header(&self) -> &SessionHeader {
        match self {
            Self::Fresh(prepared) => prepared.header(),
            Self::Resume(prepared) => prepared.header(),
        }
    }
}

/// One idempotent user turn submission.
#[derive(Debug)]
pub struct SubmitTurn {
    /// Fresh header or existing durable identity.
    pub session: SubmitSession,
    /// Caller-preallocated durable turn identity.
    pub turn_id: TurnId,
    /// Exact user text.
    pub text: String,
    /// Optional exact model override for this turn only.
    pub model: Option<rsi_ai_protocol::ModelRef>,
    /// Effort for the explicit Turn route; absent requests its default.
    pub reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    /// Optional sandbox override for this invocation only.
    pub sandbox: Option<rsi_sandbox::SandboxMode>,
}

/// One direct Image request submitted as its own durable turn.
#[derive(Debug)]
pub struct SubmitImage {
    /// Fresh header or existing durable identity.
    pub session: SubmitSession,
    /// Caller-preallocated durable turn identity.
    pub turn_id: TurnId,
    /// Exact invocation-scoped Image route.
    pub model: rsi_ai_protocol::ModelRef,
    /// Complete bounded provider-neutral request.
    pub request: rsi_ai_protocol::ImageRequest,
}

/// Durable idempotent turn-acceptance receipt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmittedTurn {
    /// Exact session identity.
    pub session_id: SessionId,
    /// Exact turn identity.
    pub turn_id: TurnId,
    /// Durable Fact sequence assigned to `TurnAccepted`.
    pub accepted_seq: u64,
}

/// Durable state of one admitted mailbox message.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageState {
    /// Accepted but not yet claimed or discarded.
    #[serde(deserialize_with = "deserialize_empty_message_state")]
    Pending,
    /// Entered one exact execution boundary.
    Claimed {
        /// Owning Agent activation.
        activation_id: ActivationId,
        /// Turn created or resumed by the claim.
        turn_id: TurnId,
        /// Step which received the input.
        step_id: StepId,
        /// Fact sequence containing the model-visible input.
        claimed_fact_seq: u64,
    },
    /// Will never enter model context.
    Discarded {
        /// Closed durable reason.
        reason: MessageDiscardReason,
        /// Control sequence containing the discard.
        control_seq: u64,
    },
}

fn deserialize_empty_message_state<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<(), D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    <Empty as serde::Deserialize>::deserialize(deserializer).map(|_| ())
}

/// Durable receipt for one accepted mailbox message.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageReceipt {
    /// Exact target session.
    pub session_id: SessionId,
    /// Caller-preallocated message identity.
    pub message_id: MessageId,
    /// Durable control sequence containing acceptance.
    pub accepted_control_seq: u64,
    /// Durable Fact tail observed when this receipt was produced.
    pub observed_fact_seq: u64,
    /// State observed when the receipt was produced.
    pub state: MessageState,
}

impl MessageReceipt {
    /// Revalidates the cross-field sequence relationships in one durable receipt.
    pub fn validate(&self) -> Result<()> {
        if self.accepted_control_seq == 0 {
            return Err(TurnError::Invariant(
                "message receipt has no durable acceptance sequence".into(),
            ));
        }
        match &self.state {
            MessageState::Claimed {
                claimed_fact_seq, ..
            } if *claimed_fact_seq == 0 => Err(TurnError::Invariant(
                "claimed message receipt has no entered Fact sequence".into(),
            )),
            MessageState::Claimed {
                claimed_fact_seq, ..
            } if *claimed_fact_seq > self.observed_fact_seq => Err(TurnError::Invariant(
                "claimed message receipt entered after its observed Fact tail".into(),
            )),
            MessageState::Discarded { control_seq, .. }
                if *control_seq <= self.accepted_control_seq =>
            {
                Err(TurnError::Invariant(
                    "discarded message receipt precedes its acceptance".into(),
                ))
            }
            MessageState::Pending
            | MessageState::Claimed { .. }
            | MessageState::Discarded { .. } => Ok(()),
        }
    }
}

/// One message admission before execution preparation and claim.
#[derive(Debug)]
pub struct SubmitMessage {
    /// Fresh header or existing durable identity.
    pub session: SubmitSession,
    /// Validated mixed-content message.
    pub message: AgentMessage,
    /// Immutable delivery intent; the Kernel resolves Human steering atomically.
    pub delivery: rsi_agent_session_protocol::MessageDelivery,
}

/// Exact durable boundary which claims one pending next-Turn message.
#[derive(Debug)]
pub struct ClaimMessage {
    /// Prepared authoritative target session.
    pub session: PreparedResumeSession,
    /// Pending message selected by its durable identity.
    pub message_id: MessageId,
    /// Caller-preallocated activation identity.
    pub activation_id: ActivationId,
    /// Durable path of this activation within its Agent tree.
    pub path: AgentPath,
    /// Caller-preallocated Turn identity.
    pub turn_id: TurnId,
    /// Caller-preallocated first Step identity.
    pub step_id: StepId,
}

/// Trusted, cancellable source used only for a fresh child admission.
#[async_trait]
pub trait SpawnRoleResolver: fmt::Debug + Send + Sync + 'static {
    /// Resolves one current definition; exact accepted retries never invoke this.
    async fn resolve(
        &self,
        coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
        execution: Option<&rsi_execution::ExecutionLease>,
        reference: &rsi_agent_session_protocol::SpawnRoleReference,
        cancellation: CancellationToken,
    ) -> Result<rsi_agent_session_protocol::SpawnRoleSeed>;
}
/// Inline configuration or a reference to an editable definition.
#[derive(Clone, Debug)]
pub enum SpawnRoleSelection {
    /// Already resolved immutable configuration.
    Inline(rsi_agent_session_protocol::DelegationRole),
    /// Trusted process-local source; the resolver is never serialized.
    Reference {
        /// Stable requested definition identity.
        reference: rsi_agent_session_protocol::SpawnRoleReference,
        /// Source capability owned by the calling contribution.
        resolver: Arc<dyn SpawnRoleResolver>,
    },
}
impl From<rsi_agent_session_protocol::DelegationRole> for SpawnRoleSelection {
    fn from(role: rsi_agent_session_protocol::DelegationRole) -> Self {
        Self::Inline(role)
    }
}
impl SpawnRoleSelection {
    /// Validates static input without source I/O.
    pub fn validate(&self) -> rsi_agent_session_protocol::Result<()> {
        match self {
            Self::Inline(role) => role.validate(),
            Self::Reference { reference, .. } => reference.validate(),
        }
    }
    /// Returns an inline role, absent for dynamically resolved references.
    pub fn inline(&self) -> Option<&rsi_agent_session_protocol::DelegationRole> {
        match self {
            Self::Inline(role) => Some(role),
            Self::Reference { .. } => None,
        }
    }
}

/// One source-authorized durable child creation request.
/// Exact retries recover the original child and initial message without another write.
#[derive(Clone, Debug)]
pub struct SpawnAgentRequest {
    /// Validated initial-activation contract; model adapters enforce their smaller schema budget.
    pub output_contract: Option<rsi_agent_session_protocol::OutputContract>,
    /// Configured role selected by the trusted Tool adapter, never a model permission object.
    pub role: Option<SpawnRoleSelection>,
    /// Explicit child route; absent inherits the producing request's route and effort.
    pub model: Option<rsi_ai_protocol::ModelRef>,
    /// Explicit child effort, allowed only with an explicit child model.
    pub reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    /// Execution cancellation checked before final source admission.
    pub cancellation: CancellationToken,
    /// Exact live calling Agent authority.
    pub caller: AgentCallerAuthority,
    /// Deterministic preallocated child session identity.
    pub child_session_id: SessionId,
    /// Stable sibling-unique model-facing task name.
    pub task_name: String,
    /// Deterministic initial mailbox message identity.
    pub message_id: MessageId,
    /// Self-contained initial child task.
    pub message: String,
    /// Completed parent Turns to inherit. A delegating Tool also carries its pre-Step prefix unless selection is None.
    pub fork_turns: ForkTurnSelection,
}

/// Complete validated child result with its exact durable reference.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentResult {
    /// Exact initial-activation result and validated schema/value digests.
    pub reference: rsi_agent_session_protocol::AgentResultRef,
    /// Complete schema-validated value; model adapters apply presentation bounds.
    pub value: serde_json::Value,
}

/// Durable receipt for one ready continuable child.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpawnedAgent {
    /// Exact child session identity.
    pub session_id: SessionId,
    /// Stable path assigned within the tree.
    pub path: AgentPath,
    /// Initial durable mailbox receipt.
    pub message: MessageReceipt,
}

/// One source-authorized Agent-to-Agent message.
#[derive(Clone, Debug)]
pub struct SendAgentMessage {
    /// Execution cancellation checked before final source admission.
    pub cancellation: CancellationToken,
    /// Exact live calling Agent authority.
    pub caller: AgentCallerAuthority,
    /// Another Session in the caller's Agent tree.
    pub target_session_id: SessionId,
    /// Deterministic preallocated mailbox identity.
    pub message_id: MessageId,
    /// Exact text delivered to the target.
    pub message: String,
}

/// Authorized source and exact selection for an independent unpublished fork.
#[derive(Debug)]
pub struct PrepareFork {
    /// Source Header already authorized by the application boundary.
    pub source: SessionHeader,
    /// Fresh caller-allocated identity.
    pub session_id: SessionId,
    /// Creation clock sampled by the owning application.
    pub created_at_ms: u64,
    /// Exact target generation selector.
    pub agent_preset_id: rsi_agent_session_protocol::AgentPresetId,
    /// Before an accepted source Turn or through a completed source Turn.
    pub point: rsi_agent_session_protocol::ForkPoint,
    /// Local completed Turns selected at that cut.
    pub turns: rsi_agent_session_protocol::ForkTurnSelection,
    /// Revocation or draft-owner cancellation interrupts preparation, including a pending preset pin.
    pub cancellation: tokio_util::sync::CancellationToken,
}

/// Unseeded Agent creation by an enabled plugin of a trusted application.
#[derive(Debug)]
pub struct CreatePluginChild {
    /// Parent authority captured at the plugin's entry point.
    pub source: PluginChildSource,
    /// Optional canonical local execution directory, authorized by the Host.
    pub directory: Option<rsi_agent_session_protocol::ExecutionCoordinates>,
    /// Fresh identity allocated by the caller.
    pub session_id: SessionId,
    /// Name within this parent's tree.
    pub task_name: String,
    /// External or native package identity obtained by the hosting runtime.
    pub plugin: String,
    /// Optional composition for this child.
    pub preset: Option<rsi_agent_session_protocol::AgentPresetId>,
}

/// A trusted plugin can run independently or within a model Tool invocation.
#[derive(Debug)]
pub enum PluginChildSource {
    /// Exact parent Header authorized by the application.
    Session(Box<SessionHeader>),
    /// Capability supplied by the executor for this plugin Tool.
    Tool(Arc<AgentCallerAuthority>),
}

/// Bounded runtime settlement diagnostics, independent of startup recovery.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SettlementHealth {
    /// Most recent enumerator or global invariant failure; clears after a complete healthy scan.
    pub global_error: Option<String>,
    /// Cumulative failure count, saturating at `u64::MAX`.
    pub failures: u64,
    /// At most 64 unresolved Session failures, oldest first.
    pub recent_errors: Vec<SettlementSessionError>,
}

/// Read-only evidence of ready-scheduler failures, including recovered failures.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReadySchedulerHealth {
    /// Cumulative failure count, saturating at `u64::MAX`.
    pub failures: u64,
    /// Most recent diagnostic, bounded to the Agent diagnostic byte limit.
    pub last_error: Option<String>,
}

/// Read-only evidence of contained post-commit `SessionActivityEvent` observer panics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ActivityObserverHealth {
    /// Cumulative observer callback panics caught during post-commit delivery, saturating at `u64::MAX`.
    pub failures: u64,
    /// Subset of observer panics whose panic payload destructor also panicked, saturating at `u64::MAX`.
    pub payload_drop_panics: u64,
}

/// One bounded session-local settlement diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettlementSessionError {
    /// Exact failing Session.
    pub session_id: SessionId,
    /// UTF-8 diagnostic bounded to 4 KiB.
    pub diagnostic: String,
}

/// Observable durable scheduling state of a tree member.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentNodeState {
    /// A durable Turn is currently open.
    Running,
    /// No Turn is open and a waking message is pending.
    Ready,
    /// No Turn is open and no waking message is pending.
    Idle,
}

/// One bounded durable Agent roster row.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct AgentNode {
    /// Exact Session identity.
    pub session_id: SessionId,
    /// Exact durable direct parent, absent for the root.
    pub parent_session_id: Option<SessionId>,
    /// Stable tree path.
    pub path: AgentPath,
    /// Stable sibling-unique task name, absent for the root.
    pub task_name: Option<String>,
    /// Current durable scheduling state.
    pub state: AgentNodeState,
}

/// One tree observation with the current shared delegation limit.
#[derive(Debug)]
pub struct AgentRoster {
    /// Root and all descendants, ordered by tree path.
    pub agents: Vec<AgentNode>,
    /// Descendants occupying capacity, including those with a pending wake.
    pub running: usize,
    /// Configured live descendant limit for new delegations.
    pub limit: usize,
}

/// Result of waiting for input at the caller's next Step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentWaitResult {
    /// New input is pending, without claiming it.
    Input,
    /// The bounded deadline elapsed without a change.
    TimedOut,
}

/// Cursor spanning independent Agent-control and Fact streams.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationCursor {
    /// Last observed durable Agent-control sequence.
    pub control_seq: u64,
    /// Last observed durable Fact sequence.
    pub fact_seq: u64,
}

/// One durable reconnectable session observation.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionObservation {
    /// Agent-control record and its durable sequence.
    Control {
        /// Exact record.
        record: ObservedControl,
        /// Final Fact cursor of the append that committed this control.
        fact_cursor: u64,
        /// Durable control watermark.
        durable_control_seq: u64,
    },
    /// Model-visible Fact and its durable sequence.
    Fact {
        /// Exact Fact.
        fact: ObservedFact,
        /// Durable Fact watermark.
        durable_fact_seq: u64,
    },
}

/// Detachable stream of reconnectable control and Fact observations.
pub type SessionObservationStream =
    Pin<Box<dyn Stream<Item = Result<SessionObservation>> + Send + 'static>>;

/// Coalesced process-local notifications that a root's durable membership changed.
/// Subscribe before collecting a tree snapshot; no payload history is retained.
pub type TreeMembershipChanges = Pin<Box<dyn Stream<Item = ()> + Send + 'static>>;

/// Cancellation of an exact identity, or a newly captured Session inbox/Turn cut.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum CancelTarget {
    /// Discard one accepted, unclaimed message.
    Message(MessageId),
    /// Request cancellation of one accepted Turn.
    Turn(TurnId),
    /// Clear the captured pending inbox without cancelling Turns or changing suspension.
    Inbox,
    /// Pause the inbox and cancel all currently accepted Turns, optionally retaining queued input.
    Session {
        /// Retain pending messages while suspending their scheduling.
        keep_inbox: bool,
    },
}

/// Durable cancellation admission, independent of executor cleanup.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelResult {
    /// Whether this call accepted a new cancellation or inbox transition.
    pub accepted: bool,
    /// Whether an exact Message or Turn target was already terminal; false for Session stops.
    pub already_terminal: bool,
}

/// One live observation update.
#[derive(Clone, Debug, PartialEq)]
pub enum TurnUpdate {
    /// A nonterminal Fact entered the live interval, or a terminal Fact became durable.
    /// `durable_seq` may lag only a nonterminal Fact.
    Fact {
        /// Exact Fact.
        fact: ObservedFact,
        /// Durable watermark at publication time.
        durable_seq: u64,
    },
    /// Store durability advanced without introducing a new live Fact.
    Durable {
        /// Exact contiguous durable watermark.
        durable_seq: u64,
    },
}

/// Detachable stream of live updates. Dropping it does not cancel the turn.
pub type TurnObservation = Pin<Box<dyn Stream<Item = Result<TurnUpdate>> + Send + 'static>>;

/// Exclusive exact-Session submission reservation for maintenance.
/// Retain through durable retirement; dropping before that merely releases admission.
pub trait SessionRetirement: fmt::Debug + Send + Sync {
    /// Releases only selected idle residency after Store confirms tombstones.
    fn release_residency(&self);
}

/// Admission result for an argument-free command on a published session.
#[derive(Debug)]
pub enum ManualCompactionAdmission {
    /// A turn, waking input or competing operation already owns admission.
    Busy,
    /// This command has already crossed the paid boundary.
    Recorded(CompactionOutcome),
    /// Exclusive ownership of one idle cut, released on drop.
    Idle(Box<dyn IdleCompaction>),
}

/// An idle cut and its authority to publish paid summary stages.
#[async_trait]
pub trait IdleCompaction: fmt::Debug + Send + Sync {
    /// Generation and session captured together under prompt admission.
    fn composition(&self) -> &AgentCompositionPin;
    /// Replays this cut using the selected builder and executor's resource limits.
    async fn context(
        &self,
        limits: rsi_agent_context::ContextLimits,
        budget: rsi_agent_context::ContextBudget,
    ) -> Result<rsi_agent_context::ModelContextState>;
    /// Stop requests and kernel shutdown interrupt this explicit command.
    fn cancellation(&self) -> CancellationToken;
    /// Commits the complete pre-dispatch prefix.
    async fn start(
        &mut self,
        effect: &EffectId,
        prepared: rsi_agent_session_protocol::PreparedManualCompaction,
    ) -> Result<Vec<Arc<SessionFact>>>;
    /// Commits the normalized stream and its actual installation decision atomically.
    async fn settle(
        self: Box<Self>,
        attempt: rsi_agent_session_protocol::ModelAttemptLog,
        fold: rsi_agent_context::ModelContextState,
    ) -> Result<CompactionOutcome>;
}

/// Result of explicit maintenance. Only an installed summary changes context.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionOutcome {
    /// A prompt, turn or command already owns the Session.
    Busy,
    /// All available history was protected or there was no history.
    NoChange,
    /// The summary passed source, completeness and shrink checks.
    Compacted,
    /// An actual provider attempt ended without an applicable summary.
    Failed,
    /// Stop won, or a previous start has no known settlement.
    Interrupted,
    /// A paid start is recorded and settlement has not been observed.
    Started,
}

impl CompactionOutcome {
    /// Reads the strongest outcome that the durable command stage proves.
    pub fn recorded(fact: &SessionFact) -> Option<Self> {
        use rsi_agent_session_protocol::ManualCompactionEvent;
        let SessionFactBody::ManualCompaction { event, .. } = fact.body() else {
            return None;
        };
        Some(match event {
            ManualCompactionEvent::Settled { attempt } => match attempt.terminal() {
                rsi_ai_protocol::LanguageEvent::Failed { error, .. }
                    if error.kind() == rsi_ai_protocol::ErrorKind::Cancelled =>
                {
                    Self::Interrupted
                }
                _ => Self::Failed,
            },
            ManualCompactionEvent::Installed => Self::Compacted,
            _ => Self::Started,
        })
    }

    /// Shared human command feedback for interactive clients.
    pub const fn message(self) -> &'static str {
        match self {
            Self::Busy => "Session is busy. Run /compact after the current work finishes.",
            Self::NoChange => "No eligible history to compact.",
            Self::Compacted => "Compacted conversation history.",
            Self::Failed => "Compaction finished without installing a summary.",
            Self::Interrupted => "Compaction interrupted. The previous context is available.",
            Self::Started => "Compaction started. Its outcome has not been recorded.",
        }
    }
}

/// Host owner of a Workspace registration and its per-Turn readmission.
#[async_trait]
pub trait WorkspaceEnvironment: fmt::Debug + Send + Sync {
    /// Resolves only on the supplied execution lease. Missing directories grant nothing.
    async fn readmit(
        &self,
        workspace: &rsi_agent_session_protocol::WorkspaceId,
        header: &SessionHeader,
        execution: &rsi_execution::ExecutionLease,
    ) -> Result<Vec<std::path::PathBuf>>;
}

/// Session service consulted once at the start of a registered Turn.
#[derive(Debug)]
pub struct WorkspaceEnvironmentContract;
impl LocalContract for WorkspaceEnvironmentContract {
    const KEY: &'static str = "rsi.agent.workspace-environment";
    type Service = dyn WorkspaceEnvironment;
}

/// Optional Host archive membership shared by every model route.
#[async_trait]
pub trait SessionArchive: fmt::Debug + Send + Sync {
    /// Whether the Session or an ancestor in its subagent lineage is archived.
    async fn is_archived(&self, header: &SessionHeader) -> Result<bool>;
}

/// Archive owner consulted before opening a model attempt.
#[derive(Debug)]
pub struct SessionArchiveContract;
impl LocalContract for SessionArchiveContract {
    const KEY: &'static str = "rsi.agent.session-archive";
    type Service = dyn SessionArchive;
}

/// Retained conversation coordinates of a trusted plugin's explicit selection.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionRegion {
    /// Open Turn in the observed Session.
    pub turn_id: TurnId,
    /// Native Fact prefix from which the plugin's surface was derived.
    pub through_seq: u64,
    /// Inclusive positions after the system prompt.
    pub start: u32,
    /// Inclusive final position.
    pub end: u32,
}

/// Executor-selected language route, context limits and summary dispatch.
#[async_trait]
pub trait ManualCompactor: fmt::Debug + Send + Sync {
    /// Installs the trusted plugin's supplied content under the exact open Turn.
    async fn install_plugin_checkpoint(
        &self,
        session: &SessionId,
        turn: &TurnId,
        effect: EffectId,
        checkpoint: rsi_agent_session_protocol::PluginCheckpoint,
    ) -> Result<()>;
    /// Executes at most one paid summary under a live idle reservation.
    async fn compact(
        &self,
        lease: Box<dyn IdleCompaction>,
        model: rsi_agent_session_protocol::ModelSelection,
    ) -> Result<CompactionOutcome>;
    /// Summarizes the selected interval using the driver's current execution claim.
    async fn compact_region(
        self: Arc<Self>,
        session: &SessionId,
        region: CompactionRegion,
        model: rsi_agent_session_protocol::ModelSelection,
    ) -> Result<EffectId>;
}

/// Current executor's manual compaction capability.
#[derive(Debug)]
pub struct ManualCompactorContract;
impl LocalContract for ManualCompactorContract {
    const KEY: &'static str = "rsi.agent.manual-compaction";
    type Service = dyn ManualCompactor;
}

/// A plugin callback owns the idle driver until this lease drops.
pub trait SessionMaintenance: fmt::Debug + Send + Sync {
    /// A Session stop or Host shutdown requests cooperative cancellation.
    fn cancellation(&self) -> CancellationToken;
}

/// Application-facing process-local Turn service.
#[async_trait]
pub trait TurnService: fmt::Debug + Send + Sync + 'static {
    /// Reserves an idle driver while leaving ordinary mailbox admission open.
    async fn begin_maintenance(&self, _id: &SessionId) -> Result<Box<dyn SessionMaintenance>> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Cancellation signal for the current callback, including on an unpublished draft.
    fn maintenance_cancellation(&self, _id: &SessionId) -> Option<CancellationToken> {
        None
    }
    /// Selects a local working directory or recovers a missing selection at its creation directory.
    async fn working_directory(
        &self,
        header: &SessionHeader,
        path: Option<&str>,
    ) -> Result<rsi_agent_session_protocol::ExecutionCoordinates> {
        if path.is_some() || header.is_redirected() {
            return Err(TurnError::ExecutionUnavailable);
        }
        Ok(header.coordinates().clone())
    }
    /// Materializes a plugin-owned child without submitting a prompt.
    async fn create_plugin_child(&self, _request: CreatePluginChild) -> Result<SessionHeader> {
        Err(TurnError::Invalid(
            "plugin child creation is unavailable".into(),
        ))
    }
    /// Transfers an owned diff bundle for publication and commits its summary after observation.
    async fn record_workspace_changes(
        &self,
        _session: &SessionId,
        _turn: &TurnId,
        _request: rsi_agent_session_protocol::DomainRequestId,
        _summary: rsi_agent_session_protocol::DomainStateValue,
        _bundle: Vec<u8>,
    ) -> Result<()> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Serializes operator feedback for one finalized local assistant message.
    async fn change_message_feedback(
        &self,
        _session: &SessionId,
        _change: rsi_agent_session_protocol::MessageFeedbackChange,
    ) -> Result<rsi_agent_session_protocol::MessageFeedbackOutcome> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Reads the current `rsi.plugin-records` snapshot for a published Session.
    async fn plugin_records(
        &self,
        _session: &SessionId,
    ) -> Result<rsi_agent_session_protocol::PluginRecordsView> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Reads and verifies one immutable CAS segment of `rsi.plugin-records`.
    async fn read_plugin_record_segment(
        &self,
        _session: &SessionId,
        _request: rsi_agent_session_protocol::PluginRecordSegmentRequest,
        _draft: Option<rsi_agent_composition_protocol::DomainBaseline>,
    ) -> Result<rsi_agent_session_protocol::PluginRecordSegmentPage> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Appends CAS-backed records and/or checkpoint to `rsi.plugin-records` while idle or active.
    async fn append_plugin_records(
        &self,
        _session: &SessionId,
        _request: rsi_agent_session_protocol::AppendPluginRecordsRequest,
    ) -> Result<rsi_agent_session_protocol::PluginRecordsAppendOutcome> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Atomically competes with ordinary prompt admission for an idle session.
    async fn reserve_manual_compaction(
        &self,
        _id: &SessionId,
        _command: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<ManualCompactionAdmission> {
        Err(TurnError::Invalid("manual compaction unavailable".into()))
    }
    /// Resident generation status; absent for a Session that is not loaded.
    async fn generation_status(
        &self,
        session: &SessionId,
    ) -> Result<Option<SessionGenerationStatus>> {
        let _ = session;
        Ok(None)
    }
    /// Waits for this Session's driver to have no Turn, activation or waking input.
    /// An idle observation does not reserve the next admission.
    async fn wait_idle(&self, session_id: &SessionId) -> Result<()> {
        let _ = session_id;
        Err(TurnError::Invalid(
            "Session idle waiting is unavailable".into(),
        ))
    }
    /// Captures history and transformed domains without publishing a new Session.
    async fn prepare_fork(&self, request: PrepareFork) -> Result<PreparedFreshSession> {
        let _ = request;
        Err(TurnError::Invalid(
            "independent fork preparation is unavailable".into(),
        ))
    }
    /// Reserves idle exact identities; unknown ownership fails closed.
    fn prepare_retirement(&self, sessions: &[SessionId]) -> Result<Box<dyn SessionRetirement>> {
        let _ = sessions;
        Err(TurnError::Invalid(
            "Session retirement ownership is unavailable".into(),
        ))
    }

    /// Reads retained process-local settlement evidence without loading history.
    fn controlled_work(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> Result<Option<ControlledWork>> {
        let _ = (session, turn);
        Ok(None)
    }
    /// Reads bounded settlement health without triggering Store I/O.
    fn settlement_health(&self) -> SettlementHealth {
        SettlementHealth::default()
    }
    /// Reads ready-scheduler failure evidence without triggering Store I/O.
    fn ready_health(&self) -> ReadySchedulerHealth {
        ReadySchedulerHealth::default()
    }
    /// Reads post-commit activity-observer panic counts without triggering Store I/O.
    fn activity_observer_health(&self) -> ActivityObserverHealth {
        ActivityObserverHealth::default()
    }
    /// Pins the authoritative resident or current-cold generation for resume.
    ///
    /// Preparation does not reserve resident capacity or materialize Facts.
    /// Dropping the returned token has no Store semantics.
    async fn prepare_resume(&self, session_id: &SessionId) -> Result<PreparedResumeSession>;
    /// Pin for owner configuration, including leaving an unavailable mode.
    async fn prepare_configuration(&self, session_id: &SessionId) -> Result<PreparedResumeSession> {
        self.prepare_resume(session_id).await
    }
    /// Subscribes before the root exists so a fresh Session can observe its first publication.
    fn watch_tree_membership(&self, root: &SessionId) -> Result<TreeMembershipChanges> {
        let _ = root;
        Err(TurnError::Invalid(
            "tree membership observation is unavailable".into(),
        ))
    }
    /// Lists the requested Session followed by its durable descendants in Store order.
    /// A child selection excludes its ancestors and siblings.
    async fn tree_sessions(&self, session_id: &SessionId) -> Result<Vec<SessionId>> {
        let _ = session_id;
        Err(TurnError::Invalid(
            "this Turn service does not expose Agent tree membership".into(),
        ))
    }
    /// Creates one durable, ready, continuable fork child.
    async fn spawn_agent(&self, request: SpawnAgentRequest) -> Result<SpawnedAgent> {
        let _ = request;
        Err(TurnError::Invalid(
            "this Turn service does not support subagents".into(),
        ))
    }
    /// Reads an exact structured result only after its successful final Completion.
    async fn read_agent_result(
        &self,
        caller: &AgentCallerAuthority,
        locator: &rsi_agent_session_protocol::AgentResultLocator,
    ) -> Result<AgentResult> {
        let _ = (caller, locator);
        Err(TurnError::Invalid(
            "this Turn service does not expose structured results".into(),
        ))
    }
    /// Sends one durable message across an authorized adjacent Agent edge.
    async fn send_agent_message(&self, request: SendAgentMessage) -> Result<MessageReceipt> {
        let _ = request;
        Err(TurnError::Invalid(
            "this Turn service does not support Agent messaging".into(),
        ))
    }
    /// Invokes a state-only Agent contribution on the root of the caller's tree.
    /// The Kernel binds the caller Session ID as `actor` and the supplied value
    /// as `input`. One started Tool effect names one immutable operation.
    async fn agent_command(
        &self,
        caller: Arc<AgentCallerAuthority>,
        command: rsi_agent_session_protocol::ContributionId,
        input: serde_json::Value,
    ) -> Result<DomainMutationReceipt> {
        let _ = (caller, command, input);
        Err(TurnError::Invalid(
            "this Turn service does not support Agent commands".into(),
        ))
    }
    /// Returns the sorted distinct explicit child routes for this caller.
    fn subagent_models(
        &self,
        _caller: &AgentCallerAuthority,
    ) -> Result<Vec<rsi_ai_protocol::ModelRef>> {
        Ok(Vec::new())
    }

    /// Lists the caller's complete Agent tree in path order.
    async fn list_agents(&self, _caller: &AgentCallerAuthority) -> Result<AgentRoster> {
        Err(TurnError::Invalid(
            "this Turn service does not support Agent listing".into(),
        ))
    }
    /// Waits for fresh next-Step input, scoped to this root Tool invocation.
    async fn wait_agent(
        &self,
        caller: &AgentCallerAuthority,
        timeout: std::time::Duration,
        cancellation: CancellationToken,
    ) -> Result<AgentWaitResult> {
        let _ = (caller, timeout, cancellation);
        Err(TurnError::Invalid(
            "this Turn service does not support Agent waiting".into(),
        ))
    }
    /// Requests cancellation of one exact descendant's current Turn only.
    async fn interrupt_agent(
        &self,
        caller: &AgentCallerAuthority,
        target_session_id: &SessionId,
        cancellation: CancellationToken,
    ) -> Result<CancelResult> {
        let _ = (caller, target_session_id, cancellation);
        Err(TurnError::Invalid(
            "this Turn service does not support Agent interruption".into(),
        ))
    }
    /// Durably accepts one mailbox message without promising a Turn identity.
    async fn submit_message(&self, request: SubmitMessage) -> Result<MessageReceipt> {
        let _ = request;
        Err(TurnError::Invalid(
            "this Turn service does not support durable messages".into(),
        ))
    }
    /// Reads the latest durable state for one message.
    async fn message_status(
        &self,
        session_id: &SessionId,
        message_id: &MessageId,
    ) -> Result<MessageReceipt> {
        let _ = (session_id, message_id);
        Err(TurnError::Invalid(
            "this Turn service does not support durable messages".into(),
        ))
    }
    /// Resumes an inbox only at the caller's displayed Control sequence.
    async fn resume_queue(
        &self,
        _session: &SessionId,
        _request: rsi_agent_session_protocol::QueueResumeRequest,
    ) -> Result<rsi_agent_session_protocol::QueueResumeReceipt> {
        Err(TurnError::Invalid(
            "this Turn service does not support queue resume".into(),
        ))
    }
    /// Edits Human input or withdraws pending input without cancelling a claimed Turn.
    async fn mutate_queue(
        &self,
        session: &SessionId,
        request: rsi_agent_session_protocol::FrozenQueueMutation,
        execution: Option<rsi_execution::ExecutionLease>,
    ) -> Result<rsi_agent_session_protocol::QueueMutationReceipt> {
        let _ = (session, request, execution);
        Err(TurnError::Invalid(
            "this Turn service does not support queue mutations".into(),
        ))
    }
    /// Resolves an unknown mutation reply without allocating another operation identity.
    async fn queue_mutation_status(
        &self,
        session: &SessionId,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>> {
        let _ = (session, operation);
        Err(TurnError::Invalid(
            "this Turn service does not support queue mutation lookup".into(),
        ))
    }
    /// Atomically makes one pending next-Turn message model-visible.
    async fn claim_message(&self, request: ClaimMessage) -> Result<SubmittedTurn> {
        let _ = request;
        Err(TurnError::Invalid(
            "this Turn service does not support durable message claims".into(),
        ))
    }
    /// Observes coalesced live model prefixes independently of durable cursors.
    async fn observe_models(&self, session_id: &SessionId) -> Result<ModelLiveStream> {
        let _ = session_id;
        Err(TurnError::Invalid(
            "live model observation is unsupported".into(),
        ))
    }
    /// Observes durable control and Fact streams after independent cursors.
    async fn observe_session(
        &self,
        session_id: &SessionId,
        cursor: ObservationCursor,
    ) -> Result<SessionObservationStream> {
        let _ = (session_id, cursor);
        Err(TurnError::Invalid(
            "this Turn service does not support session observations".into(),
        ))
    }
    /// Cancels an exact Message or Turn, or captures and stops the current Session inbox and Turns.
    async fn cancel_target(
        &self,
        session_id: &SessionId,
        target: CancelTarget,
        reason: Option<CancelReason>,
    ) -> Result<CancelResult> {
        match target {
            CancelTarget::Turn(turn_id) => self.cancel(session_id, &turn_id, reason).await,
            CancelTarget::Message(_) => Err(TurnError::Invalid(
                "this Turn service cannot cancel unclaimed messages".into(),
            )),
            CancelTarget::Inbox => Err(TurnError::Invalid(
                "this Turn service cannot clear a Session inbox".into(),
            )),
            CancelTarget::Session { .. } => Err(TurnError::Invalid(
                "this Turn service cannot stop a Session inbox".into(),
            )),
        }
    }
    /// Accepts one turn into a fresh or existing session's live interval.
    async fn submit(&self, request: SubmitTurn) -> Result<SubmittedTurn>;
    /// Accepts one direct Image operation into a fresh or existing session.
    async fn submit_image(&self, request: SubmitImage) -> Result<SubmittedTurn>;
    /// Idempotently requests cancellation of one exact accepted turn.
    async fn cancel(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        reason: Option<CancelReason>,
    ) -> Result<CancelResult>;
    /// Observes Facts and watermarks strictly after one live sequence.
    async fn observe(&self, session_id: &SessionId, after_seq: u64) -> Result<TurnObservation>;
    /// Returns a terminal outcome only after its complete prefix is durable.
    async fn outcome(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<Option<TurnOutcome>>;
    /// Reads the immutable durable or current-process lazy header.
    async fn session_header(&self, session_id: &SessionId) -> Result<SessionHeader>;
    /// Reads complete opaque domain states without requiring execution codecs.
    async fn domain_states(&self, session_id: &SessionId) -> Result<Vec<DomainStateView>> {
        let _ = session_id;
        Err(TurnError::Invalid(
            "domain state reads are unsupported".into(),
        ))
    }
    /// Reads one current domain and the durable control sequence of the same observation.
    async fn domain_state(
        &self,
        _session_id: &SessionId,
        _domain: &str,
    ) -> Result<Option<(u64, DomainStateView)>> {
        Err(TurnError::Invalid(
            "domain state reads are unsupported".into(),
        ))
    }
    /// Resolves an exact domain request after a lost acknowledgement without replaying effects.
    async fn domain_request(
        &self,
        session_id: &SessionId,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<DomainMutationReceipt>> {
        let _ = (session_id, request_id);
        Err(TurnError::Invalid(
            "domain request reads are unsupported".into(),
        ))
    }
}

/// Nominal application-facing Turn service contract.
#[derive(Debug)]
pub struct TurnServiceContract;

impl LocalContract for TurnServiceContract {
    const KEY: &'static str = "rsi.agent.turns";
    type Service = dyn TurnService;
}

/// Process-local scope for explicit background Jobs of an immutable Session Header.
pub fn session_job_scope(header_sha256: &str) -> rsi_jobs::Result<rsi_jobs::JobScopeId> {
    rsi_jobs::JobScopeId::new("rsi.agent.session", [header_sha256])
}

/// Exact executor claim over one oldest nonterminal turn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TurnClaim {
    initial_activation: bool,
    workspace_environment: Option<rsi_agent_session_protocol::WorkspaceId>,
    working_directory: Option<Arc<rsi_agent_session_protocol::ExecutionCoordinates>>,
    execution: Option<rsi_execution::ExecutionLease>,
    identity: TurnClaimIdentity,
}

impl TurnClaim {
    /// Registration inherited through the Session's initial generation.
    pub fn workspace_environment(&self) -> Option<&rsi_agent_session_protocol::WorkspaceId> {
        self.workspace_environment.as_ref()
    }

    /// Freezes the directories for this Turn through the Session owner.
    pub async fn readmit_workspace(&mut self, owner: &dyn WorkspaceEnvironment) -> Result<()> {
        if let (Some(workspace), Some(execution)) =
            (self.workspace_environment.take(), &self.execution)
        {
            let roots = owner.readmit(&workspace, self.header(), execution).await?;
            self.execution = Some(execution.with_workspace_roots(roots));
        }
        Ok(())
    }

    /// Coordinates selected for this Step's workspace reads, approval and Tool dispatch.
    pub fn working_coordinates(&self) -> &rsi_agent_session_protocol::ExecutionCoordinates {
        self.working_directory
            .as_deref()
            .unwrap_or_else(|| self.header().coordinates())
    }

    /// Shared coordinate override captured for this Step's callbacks.
    pub fn directory_override(
        &self,
    ) -> Option<Arc<rsi_agent_session_protocol::ExecutionCoordinates>> {
        self.working_directory.clone()
    }
    /// Borrows the exact caller-bound provider tuple retained by this claim.
    pub fn execution(&self) -> Option<&rsi_execution::ExecutionLease> {
        self.execution.as_ref()
    }

    /// Borrows this exact issuance without its execution or workspace state.
    #[doc(hidden)]
    pub fn identity(&self) -> &TurnClaimIdentity {
        &self.identity
    }

    /// Returns the registered executor identity.
    pub fn executor_id(&self) -> &str {
        self.identity.executor_id()
    }

    /// Returns the Kernel-issued process-local claim generation.
    pub fn claim_id(&self) -> u64 {
        self.identity.claim_id()
    }

    /// Returns the exact session identity.
    pub fn session_id(&self) -> &SessionId {
        &self.identity.0.session_id
    }

    /// Returns the exact turn identity.
    pub fn turn_id(&self) -> &TurnId {
        &self.identity.0.turn_id
    }

    /// Compares exact resident Header ownership independently of issuer admission.
    pub fn shares_header(&self, header: &Arc<SessionHeader>) -> bool {
        Arc::ptr_eq(&self.identity.0.header, header)
    }

    /// Shares the immutable Header with callbacks for this claim.
    pub fn shared_header(&self) -> Arc<SessionHeader> {
        self.identity.0.header.clone()
    }

    /// Borrows the immutable session header.
    pub fn header(&self) -> &SessionHeader {
        &self.identity.0.header
    }

    /// Returns the durable acceptance timestamp used by elapsed budgets.
    pub fn accepted_at_ms(&self) -> u64 {
        self.identity.0.accepted_at_ms
    }

    /// Returns the exact Fact sequence of the acceptance boundary.
    pub fn accepted_seq(&self) -> u64 {
        self.identity.0.accepted_seq
    }

    /// Whether this cut contains just the opening of a single-message activation.
    pub fn initial_activation(&self) -> bool {
        self.initial_activation
    }

    /// Returns the highest live Fact sequence captured by this claim.
    pub fn live_seq(&self) -> u64 {
        self.identity.0.live_seq
    }

    fn agent_caller(&self) -> AgentCallerAuthority {
        AgentCallerAuthority {
            claim: self.clone(),
            tool_origin: None,
            source_tools: None,
        }
    }
}

/// An immutable issuance shared with the Kernel's live owner.
#[doc(hidden)]
#[derive(Clone)]
pub struct TurnClaimIdentity(Arc<IssuedTurn>);

struct IssuedTurn {
    executor_id: String,
    claim_id: u64,
    session_id: SessionId,
    turn_id: TurnId,
    header: Arc<SessionHeader>,
    accepted_at_ms: u64,
    accepted_seq: u64,
    live_seq: u64,
    issuer_seal: Arc<()>,
}

impl TurnClaimIdentity {
    /// Returns the registered executor.
    pub fn executor_id(&self) -> &str {
        &self.0.executor_id
    }

    /// Returns the process-local claim generation.
    pub fn claim_id(&self) -> u64 {
        self.0.claim_id
    }
}

impl fmt::Debug for TurnClaimIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TurnClaimIdentity(..)")
    }
}

impl PartialEq for TurnClaimIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for TurnClaimIdentity {}

/// Kernel-only issuer for sealed process-local claims.
#[doc(hidden)]
#[derive(Clone)]
pub struct TurnClaimIssuer {
    seal: Arc<()>,
}

impl TurnClaimIssuer {
    /// Updates the workspace of this issuer's execution snapshot at a Step or Tool boundary.
    pub fn set_working_directory(
        &self,
        claim: &mut TurnClaim,
        directory: Option<Arc<rsi_agent_session_protocol::ExecutionCoordinates>>,
    ) -> Result<()> {
        if !self.validates(claim) {
            return Err(TurnError::StaleClaim);
        }
        claim.working_directory = directory;
        Ok(())
    }
    /// Prepares a receipt for this issuer's exact claim and Fact batch.
    /// The issuing service must expose it only after accepting the entire batch.
    pub fn published(
        &self,
        claim: &TurnClaim,
        facts: Vec<Arc<SessionFact>>,
    ) -> Result<PublishedFacts> {
        if !self.validates(claim) {
            return Err(TurnError::StaleClaim);
        }
        Ok(PublishedFacts {
            claim: claim.clone(),
            facts,
        })
    }
    /// Binds the execution tuple and initial-history proof at the same Kernel cut.
    pub fn bind_execution(
        &self,
        mut claim: TurnClaim,
        execution: Option<&rsi_execution::ExecutionLease>,
        workspace_environment: Option<rsi_agent_session_protocol::WorkspaceId>,
        initial_activation: bool,
    ) -> Result<TurnClaim> {
        if !self.validates(&claim) {
            return Err(TurnError::StaleClaim);
        }
        match execution {
            Some(lease)
                if lease.binding().location() == claim.header().coordinates().location() => {}
            None if *claim.header().coordinates().location()
                == rsi_execution::ExecutionLocation::Local => {}
            _ => return Err(TurnError::ExecutionUnavailable),
        }
        claim.initial_activation = initial_activation;
        claim.workspace_environment = workspace_environment;
        claim.execution = execution.map(|lease| lease.with_workspace_roots(Vec::new()));
        Ok(claim)
    }

    /// Creates one issuer identity for one Turn service instance.
    pub fn new() -> Self {
        Self { seal: Arc::new(()) }
    }

    /// Issues one immutable claim sharing the resident session Header owner.
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        &self,
        executor_id: String,
        claim_id: u64,
        session_id: SessionId,
        turn_id: TurnId,
        header: Arc<SessionHeader>,
        accepted_at_ms: u64,
        accepted_seq: u64,
        live_seq: u64,
    ) -> TurnClaim {
        TurnClaim {
            initial_activation: false,
            workspace_environment: None,
            working_directory: None,
            execution: None,
            identity: TurnClaimIdentity(Arc::new(IssuedTurn {
                executor_id,
                claim_id,
                session_id,
                turn_id,
                header,
                accepted_at_ms,
                accepted_seq,
                live_seq,
                issuer_seal: Arc::clone(&self.seal),
            })),
        }
    }

    /// Revalidates the private issuer identity.
    pub fn validates(&self, claim: &TurnClaim) -> bool {
        Arc::ptr_eq(&self.seal, &claim.identity.0.issuer_seal)
    }

    /// Binds an eligible terminal Session tail to this execution service.
    pub fn checkpoint_target<'a>(
        &'a self,
        session_id: &'a SessionId,
        durable_seq: u64,
    ) -> CheckpointTarget<'a> {
        CheckpointTarget {
            session_id,
            durable_seq,
            issuer: &self.seal,
        }
    }

    /// Admits a maintenance read only on the service which selected the target.
    pub fn checkpoint_session<'a>(&self, target: &CheckpointTarget<'a>) -> Result<&'a SessionId> {
        Arc::ptr_eq(&self.seal, target.issuer)
            .then_some(target.session_id)
            .ok_or(TurnError::StaleClaim)
    }

    /// Derives a caller authority only from this issuer's exact live claim.
    pub fn agent_caller(&self, claim: &TurnClaim) -> Result<AgentCallerAuthority> {
        if !self.validates(claim) {
            return Err(TurnError::StaleClaim);
        }
        Ok(claim.agent_caller())
    }

    /// Seals a Tool origin after the issuing Kernel authenticates its active effect.
    pub fn tool_caller(
        &self,
        claim: &TurnClaim,
        (effect_id, intent_fact_seq): (&EffectId, u64),
        identity: rsi_tools_protocol::ToolResultIdentity,
        selection: Arc<rsi_agent_session_protocol::ModelSelection>,
        source_tools: Option<Arc<[StepToolName]>>,
        model_intent_seq: u64,
    ) -> Result<AgentCallerAuthority> {
        let mut caller = self.agent_caller(claim)?;
        caller.tool_origin = Some(StartedToolOrigin {
            model_intent_seq,
            intent_fact_seq,
            effect_id: effect_id.clone(),
            identity,
            selection,
        });
        caller.source_tools = source_tools;
        Ok(caller)
    }
}

impl Default for TurnClaimIssuer {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for TurnClaimIssuer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TurnClaimIssuer(..)")
    }
}

/// One claim-filtered page plus the exact live sequence scanned through.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaimFactPage {
    /// Facts visible to the claimed turn in increasing sequence order.
    pub facts: Vec<Arc<SessionFact>>,
    /// Highest live sequence examined, including Facts hidden by claim isolation.
    pub through_seq: u64,
}

/// Remaining local history needed to justify checkpoint maintenance.
/// Either count or encoded bytes suffice. The default requests any nonempty suffix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckpointMinimum {
    /// Remaining number of canonical Facts.
    pub facts: u64,
    /// Remaining canonical bytes.
    pub bytes: usize,
}

/// A terminal Session's stable durable tail, selected without reading Fact bodies.
#[derive(Debug)]
pub struct CheckpointTarget<'a> {
    session_id: &'a SessionId,
    durable_seq: u64,
    issuer: &'a Arc<()>,
}

impl CheckpointTarget<'_> {
    /// Last Fact of the eligible prefix, including any queued turns.
    pub const fn durable_seq(&self) -> u64 {
        self.durable_seq
    }
}

/// One bounded inherited parent-Fact page for a forked claim.
#[derive(Clone, Debug, PartialEq)]
pub struct ForkFactPage {
    /// Parent Facts after the supplied parent cursor.
    pub facts: Vec<Arc<SessionFact>>,
    /// Highest parent sequence examined through the immutable fork boundary.
    pub through_parent_seq: u64,
}

/// Operation-owned authenticated inherited history for one execution claim.
#[async_trait]
pub trait ForkHistoryReader: fmt::Debug + Send + Sync {
    /// Immutable source Headers in replay order, oldest first; each origin owns
    /// its interval's terminal cut.
    fn sources(&self) -> &[SessionHeader];
    /// Reads a bounded page within one captured source interval.
    /// Checkpoint admission is checked before and after the read, including the
    /// final page; readers return `None` when maintenance authority becomes stale.
    async fn read_facts(
        &self,
        source: &SessionId,
        after_parent_seq: u64,
        limit: usize,
    ) -> Result<Option<ForkFactPage>>;
}

/// Unforgeable caller identity injected into trusted Agent control Tools.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentCallerAuthority {
    claim: TurnClaim,
    tool_origin: Option<StartedToolOrigin>,
    source_tools: Option<Arc<[StepToolName]>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StartedToolOrigin {
    intent_fact_seq: u64,
    model_intent_seq: u64,
    effect_id: EffectId,
    identity: rsi_tools_protocol::ToolResultIdentity,
    selection: Arc<rsi_agent_session_protocol::ModelSelection>,
}

impl AgentCallerAuthority {
    /// The producing Conversation intent seals this Tool batch's paired cut.
    pub fn fork_point(
        &self,
        selection: ForkTurnSelection,
    ) -> rsi_agent_session_protocol::ForkPoint {
        use rsi_agent_session_protocol::ForkPoint;
        match &self.tool_origin {
            Some(source) if selection != ForkTurnSelection::None => ForkPoint::BeforeStep {
                turn_id: self.turn_id().clone(),
                model_intent_seq: source.model_intent_seq,
            },
            _ => ForkPoint::before(self.turn_id()),
        }
    }

    /// Coordinates used when this Tool invocation was admitted.
    pub fn working_coordinates(&self) -> &rsi_agent_session_protocol::ExecutionCoordinates {
        self.claim.working_coordinates()
    }
    /// Borrows the producing Step's frozen subset; absent means its full catalog.
    pub fn source_tools(&self) -> Option<&[StepToolName]> {
        self.source_tools.as_deref()
    }
    /// Borrows the original caller's execution owner without resolving a replacement.
    pub fn execution(&self) -> Option<&rsi_execution::ExecutionLease> {
        self.claim.execution()
    }

    /// Returns the exact invocation for start and settlement checks under this claim.
    pub fn tool_invocation(&self) -> Option<(&EffectId, u64)> {
        self.tool_origin
            .as_ref()
            .map(|origin| (&origin.effect_id, origin.intent_fact_seq))
    }

    /// Returns the effect label for display and correlation.
    pub fn tool_effect_id(&self) -> Option<&EffectId> {
        self.tool_origin.as_ref().map(|origin| &origin.effect_id)
    }

    /// Borrows the identity recorded by the exact started Tool intent and start.
    pub fn tool_identity(&self) -> Option<&rsi_tools_protocol::ToolResultIdentity> {
        self.tool_origin.as_ref().map(|origin| &origin.identity)
    }

    /// Returns the authenticated producing request's model and effective effort.
    pub fn source_selection(&self) -> Option<&rsi_agent_session_protocol::ModelSelection> {
        self.tool_origin
            .as_ref()
            .map(|origin| origin.selection.as_ref())
    }

    /// Returns the exact calling Agent session.
    pub fn session_id(&self) -> &SessionId {
        self.claim.session_id()
    }

    /// Returns the exact calling Turn.
    pub fn turn_id(&self) -> &TurnId {
        self.claim.turn_id()
    }

    /// Returns the immutable calling session Header.
    pub fn header(&self) -> &SessionHeader {
        self.claim.header()
    }

    /// Borrows the sealed live Turn claim for its issuing service only.
    #[doc(hidden)]
    pub const fn claim(&self) -> &TurnClaim {
        &self.claim
    }
}

/// The exact durable Facts of a Turn ending, in publication order.
#[derive(Debug, PartialEq)]
pub enum TurnEnding {
    /// The Turn had no open Step.
    Terminal(Arc<SessionFact>),
    /// The open Step closed in the same transaction as the Turn.
    StepAndTerminal([Arc<SessionFact>; 2]),
}

impl TurnEnding {
    /// Borrows all committed ending Facts for incremental projection.
    pub fn facts(&self) -> &[Arc<SessionFact>] {
        match self {
            Self::Terminal(terminal) => std::slice::from_ref(terminal),
            Self::StepAndTerminal(facts) => facts,
        }
    }

    /// Borrows the final Turn outcome.
    pub fn terminal(&self) -> &SessionFact {
        match self {
            Self::Terminal(terminal) | Self::StepAndTerminal([_, terminal]) => terminal,
        }
    }
}

/// Sealed acceptance receipt sharing the exact Facts and claim that were published.
#[derive(Debug, PartialEq)]
pub struct PublishedFacts {
    claim: TurnClaim,
    facts: Vec<Arc<SessionFact>>,
}
impl PublishedFacts {
    /// Shared accepted Facts; receipt ownership adds no body copy.
    pub fn facts(&self) -> &[Arc<SessionFact>] {
        &self.facts
    }
    /// Consumes the receipt when only the accepted Facts are needed.
    pub fn into_facts(self) -> Vec<Arc<SessionFact>> {
        self.facts
    }
    /// Borrows the exact issuing claim for settlement identity validation.
    /// The owner must match its live lease and validate the claim against current
    /// Kernel state; this acceptance receipt alone does not prove durability.
    pub fn claim(&self) -> &TurnClaim {
        &self.claim
    }
}

/// Explicit result of attempting to publish one owned body batch.
#[derive(Debug, PartialEq)]
pub enum PublishAttempt {
    /// The complete batch entered the live interval.
    Published(PublishedFacts),
    /// Capacity requires a durable flush; no body entered the live interval.
    FlushRequired {
        /// Canonical bodies recovered from the unpublished candidate Facts.
        unpublished: Vec<SessionFactBody>,
    },
}

/// Opaque Context-owned checkpoint crossing only the process-local Kernel seam.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextCheckpoint {
    /// Immutable Session header fingerprint.
    pub header_fingerprint: String,
    /// Exact durable sequence folded into the checkpoint.
    pub through_seq: u64,
    /// Versioned Context-owned bytes.
    pub bytes: rsi_api_protocol::RetainedBytes,
}

impl ContextCheckpoint {
    /// Restore a matching durable prefix. Invalid caches fall back to replay,
    /// while memory pressure is propagated to avoid a second materialization.
    pub fn restore_into(
        &self,
        state: &mut rsi_agent_context::ModelContextState,
    ) -> rsi_agent_context::Result<bool> {
        if state.header_fingerprint() != self.header_fingerprint {
            return Ok(false);
        }
        match state.restore_if(&self.bytes, |through_seq| through_seq == self.through_seq) {
            Ok(()) => Ok(true),
            Err(error @ rsi_agent_context::ContextError::Capacity) => Err(error),
            Err(_) => Ok(false),
        }
    }
}

/// Single-use human wait ownership, including both released execution permits.
#[async_trait]
pub trait HumanWait: fmt::Debug + Send + 'static {
    /// Reacquires permits ; cancellation closes the wait.
    /// A one-minute durability timeout stops this waiter; owned cleanup continues
    /// until the parked activation's durable resume is confirmed.
    async fn resume(self: Box<Self>, cancellation: CancellationToken) -> Result<()>;
}

/// Resolution after exact Session rules and ordinary Tool policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApprovalMode {
    /// Do not ask an answerer.
    Never,
    /// Ask the configured live service.
    Ask,
}

/// Session policy captured for a prepared action under a live Turn claim.
#[derive(Debug, Eq, PartialEq)]
pub struct ToolApprovalPolicy {
    /// Unmatched approval resolution. Never takes precedence over rules.
    pub mode: ApprovalMode,
    /// Independently remembered exact rules.
    pub rules: Vec<rsi_agent_session_protocol::PermissionRule>,
}

impl ToolApprovalPolicy {
    /// Selection without the Session permission editor.
    pub fn configured(header: &SessionHeader) -> Self {
        let mode = match header.settings().approval_prompt_policy() {
            rsi_agent_session_protocol::ApprovalPromptPolicy::Ask => ApprovalMode::Ask,
            rsi_agent_session_protocol::ApprovalPromptPolicy::Never => ApprovalMode::Never,
        };
        Self {
            mode,
            rules: Vec::new(),
        }
    }
}

/// Executor-facing Kernel port.
#[async_trait]
pub trait TurnExecution: fmt::Debug + Send + Sync + 'static {
    /// Live automatic review policy for the claimed Turn.
    fn response_policy(&self, claim: &TurnClaim) -> Result<Option<ResponsePolicy>> {
        if claim
            .header()
            .settings()
            .permission()
            .is_some_and(rsi_agent_session_protocol::SessionPermission::is_auto)
        {
            return Err(TurnError::Invalid(
                rsi_agent_session_protocol::auto_review::UNAVAILABLE.into(),
            ));
        }
        Ok(None)
    }

    /// Record the pending batch before any reviewer call.
    async fn begin_review(
        &self,
        _claim: &TurnClaim,
        _source: &EffectId,
        _reviewer: Option<rsi_agent_session_protocol::ModelSelection>,
    ) -> Result<ResponseReview> {
        Err(TurnError::StaleClaim)
    }

    /// Reads claim-visible review inputs through the committed model settlement.
    /// A successful page advances the cursor even if it has no visible inputs.
    async fn read_review_facts(
        &self,
        _claim: &TurnClaim,
        _after_seq: u64,
        _fact_anchor: u64,
    ) -> Result<rsi_agent_session_protocol::auto_review::TranscriptPage> {
        Err(TurnError::StaleClaim)
    }

    /// Durably settle this exact response before granting any Tool start.
    async fn finish_review(
        &self,
        _claim: &TurnClaim,
        _source: &EffectId,
        _resolution: ResponseResolution,
    ) -> Result<()> {
        Err(TurnError::StaleClaim)
    }

    /// Resolves whether a required Tool approval may ask an answerer for this claim.
    async fn approval_policy(
        &self,
        claim: &TurnClaim,
        _origin: &rsi_agent_session_protocol::ToolOrigin,
    ) -> Result<ToolApprovalPolicy> {
        if self
            .composition(claim)?
            .domains()
            .contains(rsi_agent_session_protocol::SessionPermission::DOMAIN)
        {
            return Err(TurnError::ExecutionUnavailable);
        }
        Ok(ToolApprovalPolicy::configured(claim.header()))
    }
    /// Checks or changes the workspace on behalf of the exact active extension Tool.
    async fn tool_working_directory(
        &self,
        _caller: &AgentCallerAuthority,
        _path: Option<&str>,
    ) -> Result<rsi_agent_session_protocol::ExecutionCoordinates> {
        Err(TurnError::ExecutionUnavailable)
    }
    /// Snapshots current workspace coordinates before a model Step or Tool group.
    async fn refresh_working_directory(&self, _claim: &mut TurnClaim) -> Result<()> {
        Ok(())
    }
    /// Reports transient Context replay activity without durable history or per-page events.
    fn set_composition_rebuilding(&self, claim: &TurnClaim, rebuilding: bool) -> Result<()> {
        let _ = (claim, rebuilding);
        Ok(())
    }
    /// Records a bounded Context reconstruction rejection without changing selection.
    fn reject_composition(&self, claim: &TurnClaim, reason: &str) -> Result<()> {
        let _ = (claim, reason);
        Ok(())
    }
    /// Captures a successor at a settled request boundary, retaining mutation admission.
    /// The caller validates its Context reconstruction before consuming `commit`.
    /// No candidate means the recipe is unchanged or the source owns a fixed pin.
    async fn prepare_composition(
        &self,
        claim: &TurnClaim,
    ) -> Result<Option<Box<dyn PreparedCompositionUpdate>>> {
        let _ = claim;
        Ok(None)
    }
    /// Opens the claim's single live Session stream before model dispatch.
    fn open_model_attempt(
        &self,
        claim: &TurnClaim,
        effect_id: EffectId,
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> Result<Box<dyn ModelAttemptLease>>;

    /// Publishes one exact claim's read-only controlled-work observation.
    fn publish_controlled_work(&self, claim: &TurnClaim, source: ControlledWork) -> Result<()> {
        let _ = (claim, source);
        Ok(())
    }
    /// Publishes an optional read-only Jobs source for this exact claim.
    /// The Executor retains the strong owner; an unsupported provider exposes no view.
    fn publish_job_status(
        &self,
        claim: &TurnClaim,
        source: std::sync::Weak<dyn TurnJobStatusSource>,
    ) -> Result<()> {
        let _ = (claim, source);
        Ok(())
    }
    /// Parks both execution permits around a human interaction.
    async fn park_human_wait(
        &self,
        claim: &TurnClaim,
        executor: rsi_tools_protocol::ToolLaneParkingAuthority,
    ) -> Result<Box<dyn HumanWait>>;
    /// Registers executor availability until the returned lease drops.
    fn register(&self, executor_id: String) -> Result<ExecutorLease>;
    /// Registers executor availability along with its configured active-turn concurrency
    /// so per-tree admission reserves an independent Session lane when `maximum_active_turns >= 2`.
    fn register_with_lanes(
        &self,
        executor_id: String,
        maximum_active_turns: usize,
    ) -> Result<ExecutorLease> {
        let _ = maximum_active_turns;
        self.register(executor_id)
    }
    /// Waits for and claims one oldest available nonterminal turn.
    ///
    /// `Ok(None)` is the orderly registration-close result. Any error is
    /// terminal for this exact executor registration, so callers stop every
    /// sibling claim lane rather than retrying an unspecified failure.
    async fn claim(
        &self,
        executor_id: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<TurnClaim>>;
    /// Returns the exact immutable Agent composition pinned by this claim.
    fn composition(&self, claim: &TurnClaim) -> Result<AgentCompositionPin>;
    /// Derives the unforgeable Agent Tool caller from one live exact claim.
    fn agent_caller(&self, claim: &TurnClaim) -> Result<AgentCallerAuthority> {
        let _ = claim;
        Err(TurnError::Invalid(
            "this Turn executor does not expose Agent Tool caller authority".into(),
        ))
    }
    /// Derives authority from an authenticated, started Tool effect.
    fn tool_caller(
        &self,
        claim: &TurnClaim,
        invocation: (&EffectId, u64),
    ) -> Result<AgentCallerAuthority> {
        let _ = (claim, invocation);
        Err(TurnError::Invalid(
            "this executor does not expose Tool caller authority".into(),
        ))
    }
    /// Supplies the authenticated Tool caller and its optional Session background owner.
    fn tool_start_authorities(
        &self,
        claim: &TurnClaim,
        invocation: (&EffectId, u64),
    ) -> Result<ToolStartAuthorities> {
        self.tool_caller(claim, invocation)
            .map(|caller| ToolStartAuthorities {
                caller,
                background: None,
                program: None,
            })
    }
    /// Authenticates and retains the inherited intervals for one reconstruction.
    async fn open_fork_history(&self, claim: &TurnClaim) -> Result<Arc<dyn ForkHistoryReader>>;
    /// Atomically enters every pending next-Step message at one safe model boundary.
    async fn claim_pending_step_messages(&self, claim: &TurnClaim) -> Result<usize>;
    /// Reads current bounded domains for an exact started Tool, including after cancellation.
    /// This does not open a Step or acquire new execution authority.
    async fn tool_settlement_domains(
        &self,
        claim: &TurnClaim,
        invocation: (&EffectId, u64),
    ) -> Result<Vec<DomainStateView>> {
        let _ = (claim, invocation);
        Err(TurnError::Invalid(
            "Tool settlement domain reads are unsupported".into(),
        ))
    }
    /// Opens or reuses and flushes the charged request Step. Reads only the requested domain.
    async fn request_step(
        &self,
        claim: &TurnClaim,
        domain: Option<&str>,
        pending: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> Result<(StepId, Option<DomainStateView>)> {
        let _ = (claim, domain, pending, cancellation);
        Err(TurnError::Invalid(
            "request Step capture is unsupported".into(),
        ))
    }
    /// Captures a durable Fact/control horizon and complete domain state at a safe boundary.
    /// Opens a charged Step for a direct Turn when necessary. The reader expires with the
    /// exact claim or supplied stage cancellation; no callback executes under admission.
    /// Rejects cancelled or ending Turns, including an already recorded budget exhaustion.
    async fn contribution_context(
        &self,
        claim: &TurnClaim,
        pending: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> Result<rsi_agent_composition_protocol::ContributionContext> {
        let _ = (claim, pending, cancellation);
        Err(TurnError::Invalid(
            "execution contributions are unsupported".into(),
        ))
    }
    /// Lends a bounded durable prefix to this exact started Tool, independently of Step preparation.
    async fn tool_history(
        &self,
        caller: &AgentCallerAuthority,
        cancellation: CancellationToken,
    ) -> Result<rsi_agent_composition_protocol::CapturedFactHistory> {
        let _ = (caller, cancellation);
        Err(TurnError::Invalid("Tool history is unsupported".into()))
    }
    /// Reads policy state in the producing model's open Step or under the sole
    /// started program coordinator. This snapshot grants no mutation authority.
    async fn tool_policy_context(
        &self,
        claim: &TurnClaim,
        origin: &rsi_agent_session_protocol::ToolOrigin,
        cancellation: CancellationToken,
    ) -> Result<rsi_agent_composition_protocol::ContributionContext> {
        let _ = (claim, origin, cancellation);
        Err(TurnError::Invalid(
            "tool policy snapshots are unsupported".into(),
        ))
    }
    /// Publishes an ordinary charged Step closure. Turn finalization uses `finish_turn`.
    async fn close_current_step(&self, claim: &TurnClaim, outcome: &TurnOutcome) -> Result<()>;
    /// Durably closes the current Step and Turn in one bounded ending transaction.
    /// Kernel adds any required budget marker and advances mailbox/tree settlement.
    async fn finish_turn(&self, claim: &TurnClaim, outcome: &TurnOutcome) -> Result<TurnEnding>;
    /// Reads bounded live Facts after a cursor, including a speculative suffix.
    /// The durable prefix and pending suffix share one captured read horizon.
    /// The page may include that suffix even if it becomes durable during I/O.
    /// A concurrent flush cannot turn an unexhausted horizon into an unchanged
    /// cursor, even when all scanned Facts are hidden by claim isolation.
    async fn read_facts(
        &self,
        claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> Result<ClaimFactPage>;
    /// Selects the unchanged durable tail for an issued terminal claim.
    /// Either remaining minimum admits a nonempty suffix. No Facts are read.
    async fn checkpoint_target<'a>(
        &'a self,
        claim: &'a TurnClaim,
        after_seq: u64,
        minimum: CheckpointMinimum,
    ) -> Result<Option<CheckpointTarget<'a>>> {
        let _ = (claim, after_seq, minimum);
        Ok(None)
    }
    /// Reads one bounded, unfiltered page while the selected tail remains stable.
    async fn read_checkpoint_facts(
        &self,
        target: &CheckpointTarget<'_>,
        after_seq: u64,
    ) -> Result<Option<Vec<Arc<SessionFact>>>> {
        let _ = (target, after_seq);
        Ok(None)
    }
    /// Opens inherited history for a durably terminal, stable checkpoint claim.
    async fn open_checkpoint_fork_history(
        &self,
        claim: &TurnClaim,
    ) -> Result<Option<Arc<dyn ForkHistoryReader>>> {
        let _ = claim;
        Ok(None)
    }
    /// Reads one optional Context checkpoint cache.
    /// Admission follows the Store worker and is charged at its validated
    /// exact-length allocation boundary; returned bytes retain the credit.
    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> Result<Option<ContextCheckpoint>> {
        let _ = (session_id, reservation);
        Ok(None)
    }
    /// Installs a checkpoint only at an unchanged durable and live tail.
    ///
    /// `Ok(false)` means checkpoint maintenance is disabled, the tail changed,
    /// or the claim is not durably terminal;
    /// Store failures remain typed errors so callers can choose an explicit
    /// fail-soft cache policy without losing diagnostics at this seam.
    async fn write_context_checkpoint(
        &self,
        claim: &TurnClaim,
        checkpoint: ContextCheckpoint,
    ) -> Result<bool> {
        let _ = (claim, checkpoint);
        Ok(false)
    }
    /// Commits exact-generation domain proposals and their optional Facts as one durable request.
    /// Kernel assigns the claimed Turn as source and charges complete canonical records.
    async fn commit_domains(
        &self,
        claim: &TurnClaim,
        mutation: DomainMutation,
    ) -> Result<DomainPublication> {
        let _ = (claim, mutation);
        Err(TurnError::Invalid(
            "domain mutation admission is unsupported".into(),
        ))
    }
    /// Commits domain work authenticated by the exact still-started Tool effect.
    /// The owning Tool supplies its typed proposal; Kernel retains the caller seal
    /// through mutation admission and canonical commit.
    async fn commit_tool_domains(
        &self,
        caller: &AgentCallerAuthority,
        mutation: DomainMutation,
    ) -> Result<DomainMutationReceipt> {
        let _ = (caller, mutation);
        Err(TurnError::Invalid(
            "Tool domain mutation admission is unsupported".into(),
        ))
    }
    /// Publishes validated bodies as the next live Facts without claiming durability.
    /// An intent and its matching start may share an ordered publication.
    /// Executors must flush through the start before invoking an external effect.
    /// Activation terminals must use `finish_turn`; only direct Turns
    /// may publish a raw `TurnTerminal` body.
    async fn publish(
        &self,
        claim: &TurnClaim,
        bodies: Vec<SessionFactBody>,
    ) -> Result<PublishAttempt>;
    /// Waits until the exact live prefix is durable or returns its flush failure.
    async fn flush(&self, claim: &TurnClaim, through_seq: u64) -> Result<u64>;
    /// Returns a cancellation token that fires after a durable cancel request.
    fn cancellation(&self, claim: &TurnClaim) -> Result<CancellationToken>;
    /// Retires one exact claim, requeuing only nonterminal work after admitted mutations drain.
    fn release(&self, claim: &TurnClaim) -> Result<()>;
}

/// An unpublished successor with its exact Session state and admission retained.
#[async_trait]
pub trait PreparedCompositionUpdate: fmt::Debug + Send {
    /// Candidate executable pin, already narrowed for the exact claim.
    fn composition(&self) -> AgentCompositionPin;
    /// Atomically selects the candidate and returns its claim pin after durable proof.
    async fn commit(self: Box<Self>) -> Result<AgentCompositionPin>;
}

/// Current resident executable selection and transient preparation diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionGenerationStatus {
    /// Last committed recipe selected by this resident Session.
    pub selection: rsi_agent_session_protocol::GenerationSelection,
    /// Latest rejected candidate, cleared by successful adoption.
    pub rejection: Option<String>,
    /// A candidate is reconstructing Context before publication.
    pub rebuilding: bool,
}

/// Nominal executor-facing Kernel contract.
#[derive(Debug)]
pub struct TurnExecutionContract;

impl LocalContract for TurnExecutionContract {
    const KEY: &'static str = "rsi.agent.turn_execution";
    type Service = dyn TurnExecution;
}

/// One effect-owned pre-terminal hook.
#[derive(Clone, Debug)]
pub struct TurnFinalizationContext {
    /// Exact session identity.
    pub session_id: SessionId,
    /// Exact turn identity.
    pub turn_id: TurnId,
    /// Exact optional Jobs authority shared with Tool execution.
    pub job_scope: Option<rsi_jobs::JobScopeAuthority>,
}

/// Bounded reason why otherwise completed work must not publish success.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TurnCompletionBlocker {
    code: String,
    message: String,
}

impl TurnCompletionBlocker {
    /// Creates one validated stable completion blocker.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> FinalizationResult<Self> {
        let blocker = Self {
            code: code.into(),
            message: message.into(),
        };
        validate_identifier("turn completion blocker", &blocker.code)
            .map_err(|error| TurnFinalizationError::Invalid(error.to_string()))?;
        validate_safe_diagnostic("turn completion blocker message", &blocker.message)
            .map_err(|error| TurnFinalizationError::Invalid(error.to_string()))?;
        Ok(blocker)
    }

    /// Returns the stable blocker code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Returns the bounded safe blocker summary.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Successful result from one hook or a complete finalizer snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TurnFinalizationReport {
    completion_blocker: Option<TurnCompletionBlocker>,
}

impl TurnFinalizationReport {
    /// Returns an unblocked finalization report.
    pub const fn complete() -> Self {
        Self {
            completion_blocker: None,
        }
    }

    /// Returns a report containing one validated completion blocker.
    pub const fn blocked(blocker: TurnCompletionBlocker) -> Self {
        Self {
            completion_blocker: Some(blocker),
        }
    }

    /// Returns the optional blocker selected by declaration order.
    pub const fn completion_blocker(&self) -> Option<&TurnCompletionBlocker> {
        self.completion_blocker.as_ref()
    }
}

/// One effect-owned pre-terminal hook.
#[async_trait]
pub trait TurnFinalizer: fmt::Debug + Send + Sync + 'static {
    /// Settles invocation-scoped resources before the sole terminal Fact is published.
    async fn finalize(
        &self,
        context: &TurnFinalizationContext,
    ) -> FinalizationResult<TurnFinalizationReport>;
}

/// Ordered process-local finalizer registry invoked by the Agent executor.
#[async_trait]
pub trait TurnFinalization: fmt::Debug + Send + Sync + 'static {
    /// Registers one exact name, owned by the caller's generation and returned lease.
    fn register(
        &self,
        context: &rsi_meta::RegistrationContext,
        name: String,
        finalizer: Arc<dyn TurnFinalizer>,
    ) -> FinalizationResult<TurnFinalizerLease>;

    /// Starts an immutable snapshot concurrently and resolves errors and blockers by declaration order.
    ///
    /// The caller owns the deadline for the complete snapshot.
    async fn finalize(
        &self,
        context: &TurnFinalizationContext,
    ) -> FinalizationResult<TurnFinalizationReport>;
}

/// Nominal Local contract for [`TurnFinalization`].
#[derive(Debug)]
pub struct TurnFinalizationContract;

impl LocalContract for TurnFinalizationContract {
    const KEY: &'static str = "rsi.agent.turn_finalization";
    type Service = dyn TurnFinalization;
}

/// Effect-owned exact finalizer registration.
#[derive(Debug)]
pub struct TurnFinalizerLease(rsi_meta::RegistrationLease);

impl TurnFinalizerLease {
    /// Wraps the exact registration installed through the caller's credential.
    pub const fn from_registration(lease: rsi_meta::RegistrationLease) -> Self {
        Self(lease)
    }

    /// Withdraws this contribution and joins its owning effect cleanup.
    pub async fn dispose(&self) -> rsi_meta::CleanupReport {
        self.0.dispose().await
    }
}

/// Maximum simultaneously registered pre-terminal hooks in one Kernel.
pub const MAXIMUM_TURN_FINALIZERS: usize = 64;

/// Closed pre-terminal finalization failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum TurnFinalizationError {
    /// Registration input or identity is invalid.
    #[error("invalid turn finalizer: {0}")]
    Invalid(String),
    /// An admitted effect has no verifiable outcome after finalization.
    #[error("turn contains an effect whose outcome is unknown")]
    OutcomeUnknown,
    /// One registered finalizer could not settle its owned resources.
    #[error("turn finalization failed ({code}): {message}")]
    Failed {
        /// Stable bounded failure category.
        code: String,
        /// Safe bounded summary.
        message: String,
    },
}

/// Pre-terminal finalization result.
pub type FinalizationResult<T> = std::result::Result<T, TurnFinalizationError>;

/// Effect-owned exact executor registration.
pub struct ExecutorLease {
    cleanup: Option<Box<dyn FnOnce() + Send + Sync + 'static>>,
}

impl ExecutorLease {
    /// Creates a lease from one deregistration action.
    pub fn new(cleanup: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            cleanup: Some(Box::new(cleanup)),
        }
    }
}

impl fmt::Debug for ExecutorLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ExecutorLease(..)")
    }
}

impl Drop for ExecutorLease {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

/// Closed Turn runtime failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum TurnError {
    /// A lost controlled-work reporter cannot prove native settlement.
    #[error(
        "controlled work in Session `{0}` is unsettled; confirm native cleanup and restart the Service Host"
    )]
    UnsettledWork(String),
    /// The target has no current live execution admission; durable input remains waiting.
    #[error("execution requires a live target admission")]
    ExecutionUnavailable,
    /// The execution authority has an uncertain effect; retry cannot infer failure.
    #[error("execution outcome is unknown; do not replay")]
    ExecutionOutcomeUnknown,
    /// Automatic work was deferred because the Session subtree is not idle.
    #[error("Session is busy; automatic work was not admitted")]
    SessionBusy,
    /// The exact live continuation owner or guarded state is no longer available.
    #[error("automatic continuation is disarmed")]
    ContinuationDisarmed,
    /// An exact mailbox identity does not exist in its Session.
    #[error("Agent message `{message}` does not exist in Session `{session}`")]
    MessageNotFound {
        /// Exact requested Session.
        session: String,
        /// Exact requested message.
        message: String,
    },
    /// Malformed, oversized, or state-incompatible request.
    #[error("invalid Agent turn operation: {0}")]
    Invalid(String),
    /// Session is not durable or process-locally reserved.
    #[error("Agent session `{0}` was not found")]
    SessionNotFound(String),
    /// Turn does not belong to the selected session.
    #[error("Agent turn `{turn}` was not found in session `{session}`")]
    TurnNotFound {
        /// Session identity.
        session: String,
        /// Turn identity.
        turn: String,
    },
    /// A preallocated turn identity already names a different canonical submission.
    #[error("Agent turn `{turn}` in session `{session}` conflicts with an existing submission")]
    SubmissionConflict {
        /// Session identity.
        session: String,
        /// Turn identity.
        turn: String,
    },
    /// A preallocated message identity already names different canonical input.
    #[error("Agent message `{message}` in session `{session}` conflicts with accepted input")]
    MessageConflict {
        /// Session identity.
        session: String,
        /// Message identity.
        message: String,
    },
    /// An existing queue operation identity names a different frozen request.
    #[error("queue operation identity conflicts with its durable request")]
    QueueOperationConflict,
    /// A replacement did not name the exact durable predecessor revision.
    #[error("domain {domain} revision conflict: expected {expected:?}, actual {actual:?}")]
    DomainRevisionConflict {
        /// Durable domain name.
        domain: String,
        /// Caller-observed predecessor.
        expected: rsi_agent_session_protocol::DomainRevision,
        /// Current durable revision.
        actual: rsi_agent_session_protocol::DomainRevision,
    },
    /// A command no longer names the exact draft or durable predecessor.
    #[error("command revision conflict: expected {expected:?}, actual {actual:?}")]
    CommandRevisionConflict {
        /// Predecessor frozen in the invocation.
        expected: rsi_agent_session_protocol::CommandRevision,
        /// Current owner revision.
        actual: rsi_agent_session_protocol::CommandRevision,
    },
    /// An already committed request has different provenance, state or Fact bodies.
    #[error("domain request {request_id} conflicts with its committed content")]
    DomainRequestConflict {
        /// Exact conflicting request.
        request_id: String,
    },
    /// Store failure prevented reconciliation; execution-owned requests close their Session.
    #[error("domain request {request_id} outcome is unknown; query the canonical request")]
    DomainOutcomeUnknown {
        /// Exact request to query.
        request_id: String,
    },
    /// A bounded Agent resource, including retained bytes or tree size, is exhausted.
    #[error("Agent resource capacity is exhausted")]
    Capacity,
    /// Process-wide live-observer admission is exhausted.
    #[error("Agent active-observer capacity is exhausted")]
    ObserverCapacity,
    /// Concurrent projection capture admission is exhausted.
    #[error("Agent projection capture capacity is exhausted")]
    ProjectionCapacity,
    /// The session's durable Agent preset cannot produce a healthy generation.
    #[error("Agent composition is unavailable: {0}")]
    Composition(String),
    /// The caller cancelled one interruptible Agent operation.
    #[error("Agent turn operation was cancelled")]
    Cancelled,
    /// Exact executor or claim lease is stale.
    #[error("Agent executor claim is stale")]
    StaleClaim,
    /// A requested durable flush or shutdown failed.
    #[error("Agent durable flush failed: {0}")]
    Flush(String),
    /// Store access failed outside a requested durability barrier.
    #[error("Agent Store access failed: {0}")]
    Store(String),
    /// Kernel is shutting down and accepts no new work.
    #[error("Agent Kernel is shutting down")]
    ShuttingDown,
    /// Kernel detected corrupt or contradictory state.
    #[error("Agent Kernel invariant failed: {0}")]
    Invariant(String),
}

/// Turn runtime result.
pub type Result<T> = std::result::Result<T, TurnError>;

impl TurnError {
    /// Whether a continuation command was rejected before commit by admission or
    /// revision contention. Its lease remains valid and the caller may retry with
    /// fresh state. This does not authorize replay after Store or unknown-outcome errors.
    pub fn is_continuation_contention(&self) -> bool {
        matches!(
            self,
            Self::SessionBusy | Self::Capacity | Self::CommandRevisionConflict { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{MessageReceipt, MessageState, TurnCompletionBlocker};
    use rsi_agent_session_protocol::{ActivationId, MessageId, SessionId, StepId, TurnId};

    #[test]
    fn completion_blocker_rejects_unsafe_diagnostic_characters() {
        for message in ["contains\0nul", "contains\u{7f}delete"] {
            assert!(
                TurnCompletionBlocker::new("jobs_active", message).is_err(),
                "accepted unsafe blocker message {message:?}"
            );
        }
    }

    #[test]
    fn claimed_message_receipt_must_observe_its_entered_fact() {
        let receipt = MessageReceipt {
            session_id: SessionId::new("session-receipt").unwrap(),
            message_id: MessageId::new("message-receipt").unwrap(),
            accepted_control_seq: 1,
            observed_fact_seq: 4,
            state: MessageState::Claimed {
                activation_id: ActivationId::new("activation-receipt").unwrap(),
                turn_id: TurnId::new("turn-receipt").unwrap(),
                step_id: StepId::new("step-receipt").unwrap(),
                claimed_fact_seq: 5,
            },
        };

        assert!(receipt.validate().is_err());
    }

    #[test]
    fn pending_message_state_rejects_fields_despite_having_no_payload() {
        assert_eq!(
            serde_json::from_str::<MessageState>(r#"{"kind":"pending"}"#).unwrap(),
            MessageState::Pending
        );
        assert!(
            serde_json::from_str::<MessageState>(r#"{"kind":"pending","foreign":true}"#).is_err()
        );
        assert_eq!(
            serde_json::to_string(&MessageState::Pending).unwrap(),
            r#"{"kind":"pending"}"#
        );
    }
}
