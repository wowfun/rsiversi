//! Shared standard-product Session contracts and bounded observations.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
pub use rsi_agent_schedule::ScheduleMark;
pub use rsi_agent_session_protocol::SessionId;
use rsi_agent_session_protocol::{
    AgentMessage, AgentPresetId, ApprovalPromptPolicy, CancelReason, FrozenAgentSettings,
    MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS, MessageId, SessionHeader, TurnId,
};
use rsi_agent_turn_protocol::{
    CancelResult, CancelTarget, MessageReceipt, ObservationCursor, SessionObservation,
    SubmittedTurn,
};
use rsi_ai_protocol::{ImageRequest, ModelRef};
use rsi_approval_protocol::{ApprovalDecision, ApprovalRequest};
use rsi_sandbox::SandboxMode;
use rsi_workspace_protocol::WorkspaceId;
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

mod activity;
mod evidence;
/// Read-only conversation artifacts and stream verification.
pub mod export;
pub use activity::{ActivityRequest, ActivityStatus, SessionActivity, SessionActivityPage};
mod lifecycle;
mod reads;
pub use lifecycle::{SessionClosing, SessionEpoch, SessionLifecycle, SessionLifecycleActivity};
/// Session-bound live terminal requests.
pub mod terminal;
pub use evidence::{EvidencePage, EvidencePageContent, EvidenceRead, ToolComparison};
mod model_selection;
pub use model_selection::{
    ModelAvailability, ModelSelectionRead, SelectSessionModel, SessionModelView,
};
pub use reads::{
    SessionFileGrant, SessionReadContract, SessionReadFence, SessionReadLease, SessionReads,
};

mod recorded_tool;
pub use recorded_tool::{RecordedToolContract, RecordedToolRead, RecordedToolResult};
mod conversation_request;
pub use conversation_request::{ConversationModelRequest, RequestCompaction, RequestFailure};
mod conversation_history;
pub use conversation_history::{
    ContextSource, ConversationEntryRole, ConversationEntryView, ConversationHistoryPage,
    ConversationNotice, ConversationQueuedInput, ConversationReader, ConversationSubcall,
    ConversationToolIntentView, ConversationToolMeta, ConversationTurnEnd, ConversationTurnUsage,
    ImportedRow, TurnOutlineEntry, project_conversation_window,
};
mod source;
pub use source::{SessionSource, SessionSourceContract, SessionSourceLease};
mod surface;
pub use surface::{SurfaceSource, SurfaceStream, SurfaceUpdate, SurfaceView};

mod interactions;
mod jobs;
pub use jobs::{
    BackgroundJobId, BackgroundJobsStream, JobOutputStream, JobOutputTarget, JobsCollection,
    JobsRetention, JobsSnapshot,
};
pub use rsi_jobs::{JobRosterRow, MAXIMUM_JOBS_PER_LIST as MAXIMUM_BACKGROUND_JOBS};
mod projections;
mod resources;
pub use interactions::{
    InteractionCollection, InteractionRetention, InteractionSnapshot, InteractionStream,
    MAXIMUM_PENDING_APPROVAL_BYTES, MAXIMUM_PENDING_APPROVALS, pending_approval_bytes,
};
pub use projections::{
    ProjectionCollection, ProjectionRetention, ProjectionSnapshot, ProjectionStream,
};
pub use resources::{ResourceCollection, ResourceRetention, ResourceSnapshot};

/// Coalesced bounded live Goal snapshots with Session-domain or API item failures.
pub type GoalStream = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = Result<rsi_goal::GoalLiveState>> + Send + 'static>,
>;

/// Current and coalesced draft revisions; `None` is the final publication notice.
pub type DraftRevisionStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Option<u64>>> + Send + 'static>>;

/// Coalesced model snapshots, independently retained from durable observations.
pub type ModelLiveStream = std::pin::Pin<
    Box<
        dyn futures_util::Stream<Item = Result<rsi_agent_turn_protocol::ObservedModel>>
            + Send
            + 'static,
    >,
>;

/// Durable Fact/control observations with Session-domain or API item failures.
pub type SessionObservationStream = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = Result<SessionObservation>> + Send + 'static>,
>;

/// Maximum aggregate canonical media bytes referenced by one Session message.
pub const MAXIMUM_SESSION_INPUT_MEDIA_BYTES: usize = 64 * 1024 * 1024;

/// Current validated Agent defaults for newly created drafts.
pub trait AgentSettingsSource: fmt::Debug + Send + Sync + 'static {
    /// Reads one current snapshot; stale or unavailable registration is an error.
    fn current(&self) -> Result<FrozenAgentSettings>;

    /// Returns the same sandbox and approval policy as one current defaults snapshot.
    fn current_policy(&self) -> Result<(SandboxMode, ApprovalPromptPolicy)> {
        let settings = self.current()?;
        Ok((settings.sandbox(), settings.approval_prompt_policy()))
    }

    /// Samples the initial mode only for a new root with Team mounted.
    fn team_default_enabled(&self) -> Result<bool> {
        Ok(false)
    }
}

/// Nominal Local contract for fresh Agent defaults.
#[derive(Debug)]
pub struct AgentSettingsContract;
impl rsi_meta_contract::LocalContract for AgentSettingsContract {
    const KEY: &'static str = "rsi.agent.defaults";
    type Service = dyn AgentSettingsSource;
}

/// Live approval and hold state as seen by all connected clients.
pub type PendingApproval = rsi_user_questions_protocol::Waiting<ApprovalRequest>;
pub use rsi_user_questions_protocol::PendingQuestion;
/// One live owner-only choice over a complete response.
pub type PendingResponse =
    rsi_user_questions_protocol::Waiting<Arc<rsi_agent_turn_protocol::ResponseFallbackPrompt>>;

/// A single answer. No durable permission or rule change is possible.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseAnswer {
    /// Exact live claim.
    pub claim_id: u64,
    /// Model response supplying all proposed calls.
    pub source_model_effect_id: rsi_agent_session_protocol::EffectId,
    /// Approve every call once, or reject the response.
    pub allow: bool,
}

/// Owner-selectable modes and the review route for the attached Session.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionCatalog {
    /// Entries already intersected with the Session's ceiling.
    pub modes: Vec<rsi_agent_session_protocol::SessionPermission>,
    /// Available reviewer, if enabled and configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<ModelRef>,
}

/// Owner-only answer and subsequent exact rule change for one prepared Tool.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RememberApproval {
    /// Live approval in the targeted Session.
    pub id: String,
    /// Choice for both this request and the saved rule.
    pub decision: ApprovalDecision,
    /// Prepared digest shown in the requesting client.
    pub request_sha256: String,
    /// Independent rule command identity, also used after a lost reply.
    pub request_id: rsi_agent_session_protocol::DomainRequestId,
    /// Durable control predecessor for the rule change.
    pub control_seq: u64,
}

/// A rule failure never reverses an accepted answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RememberApprovalResult {
    /// No matching live request accepted this answer.
    Unavailable,
    /// Both the answer and the rule succeeded.
    Saved {
        /// Committed rule command sequence.
        control_seq: u64,
    },
    /// The answer succeeded but a concurrent edit defeated the save.
    Changed,
    /// The answer succeeded but the rule was rejected.
    Failed,
    /// The answer succeeded and the caller must consult the rule receipt.
    Unknown,
}

/// The same live route used for a one-off answer.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HoldInteraction {
    /// Hold one question in the attached Session.
    Question {
        /// Host-generation request ID.
        id: String,
    },
    /// Hold a live approval in the attached subtree.
    Approval {
        /// Exact owning Session.
        owner: SessionId,
        /// Host-generation approval ID.
        id: String,
    },
}

/// A Session tree selection shared by one pending watcher and all its reads.
#[derive(Clone, Debug, Default)]
pub struct ApprovalSessions(Arc<[SessionId]>);

impl ApprovalSessions {
    /// Selects an unordered tree, including its root.
    pub fn new(mut members: Vec<SessionId>) -> Result<Self> {
        if rsi_counters::observe!(
            Budgets,
            members.len() > rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES
        ) {
            return Err(SessionError::Capacity);
        }
        members.sort_unstable();
        Ok(Self(members.into()))
    }

    /// Borrows the selected Session identities in lookup order.
    pub fn members(&self) -> &Arc<[SessionId]> {
        &self.0
    }
}

/// Live approval control injected into one Session adapter.
#[async_trait]
pub trait SessionApprovalControl: fmt::Debug + Send + Sync + 'static {
    /// Lists current routes for a sorted selection, in Session and request order.
    async fn pending_identities(
        &self,
        sessions: &[&str],
    ) -> Result<Vec<rsi_user_questions_protocol::PendingIdentity>>;
    /// Collects selected Sessions in one bounded registry pass.
    async fn pending_for_sessions(
        &self,
        sessions: &ApprovalSessions,
        response_owner: Option<&SessionId>,
    ) -> Result<(Vec<PendingApproval>, Option<PendingResponse>)>;
    /// Resolves a live response choice once. Missing or stale answers have no effect.
    fn answer_response(&self, _owner: &SessionId, _answer: ResponseAnswer) -> Result<bool> {
        Ok(false)
    }
    /// Stops the foreground deadline for one exact pending approval.
    async fn hold(&self, owner: &SessionId, id: &str) -> Result<bool>;
    /// Subscribes before collecting the selected Sessions.
    fn watch_pending(
        &self,
        sessions: &ApprovalSessions,
    ) -> Result<rsi_user_questions_protocol::PendingChanges>;
    /// Settles or confirms an identical retained answer; `false` means unavailable.
    async fn answer(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<bool>;

    /// Delivers once, returning the original review only to the successful
    /// sender. Dropping the release sender lets the executor resume.
    fn answer_for_rule(
        &self,
        _owner: &SessionId,
        _answer: &RememberApproval,
        _release: tokio::sync::oneshot::Receiver<()>,
    ) -> Result<Option<ApprovalRequest>> {
        Ok(None)
    }
}

/// Host-generation approval control supplied to the Session domain plugin.
#[derive(Debug)]
pub struct SessionApprovalControlContract;
impl rsi_meta_contract::LocalContract for SessionApprovalControlContract {
    const KEY: &'static str = "rsi.session.approvals";
    type Service = dyn SessionApprovalControl;
}

/// Approval control used by non-capable local applications.
#[derive(Debug, Default)]
pub struct NoApprovalControl;

#[async_trait]
impl SessionApprovalControl for NoApprovalControl {
    async fn hold(&self, _: &SessionId, _: &str) -> Result<bool> {
        Ok(false)
    }
    async fn pending_for_sessions(
        &self,
        _sessions: &ApprovalSessions,
        _: Option<&SessionId>,
    ) -> Result<(Vec<PendingApproval>, Option<PendingResponse>)> {
        Ok((Vec::new(), None))
    }
    fn watch_pending(
        &self,
        _sessions: &ApprovalSessions,
    ) -> Result<rsi_user_questions_protocol::PendingChanges> {
        Ok(Box::pin(futures_util::stream::pending()))
    }
    async fn pending_identities(
        &self,
        _sessions: &[&str],
    ) -> Result<Vec<rsi_user_questions_protocol::PendingIdentity>> {
        Ok(Vec::new())
    }

    async fn answer(
        &self,
        _session_id: &SessionId,
        _approval_id: &str,
        _decision: ApprovalDecision,
    ) -> Result<bool> {
        Ok(false)
    }
}

/// Exact Team task version selected from the root Session's live board.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamTaskRead {
    /// Monotonic ID within the addressed root.
    pub id: std::num::NonZeroU32,
    /// Current revision of this task, independent of other activity.
    pub revision: std::num::NonZeroU32,
}

/// Description keys requested together from a single board snapshot.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "Vec<TeamTaskRead>")]
pub struct TeamTaskBatch(Vec<TeamTaskRead>);

impl TeamTaskBatch {
    /// Ordered task keys, including any repeats.
    pub fn keys(&self) -> &[TeamTaskRead] {
        &self.0
    }
}

impl TryFrom<Vec<TeamTaskRead>> for TeamTaskBatch {
    type Error = SessionError;

    fn try_from(keys: Vec<TeamTaskRead>) -> Result<Self> {
        if !(1..=16).contains(&keys.len()) {
            return Err(SessionError::Invalid("expected 1–16 Team task keys".into()));
        }
        Ok(Self(keys))
    }
}

/// Request to create one process-local draft without durable mutation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSession {
    /// Exact host registration resolved only for a newly admitted draft.
    pub workspace_id: WorkspaceId,
    /// Caller-preallocated identity retained through every create retry.
    pub session_id: SessionId,
    /// Explicit preset or the current catalog default.
    pub agent_preset_id: Option<AgentPresetId>,
    /// Optional immutable completed-history selection for an independent draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkDraft>,
}

/// Limits for the owner choosing conversations from a local archive.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatImportLimits {
    /// Most successful conversations selected from one archive.
    pub max_sessions: usize,
    /// Largest encoded conversation including the destination.
    pub max_conversation_bytes: usize,
    /// Maximum complete exchanges in one atomic write.
    pub max_exchanges: usize,
    /// Maximum encoded title length.
    pub max_title_bytes: usize,
}

/// Largest normalized import request, in encoded bytes.
pub const MAXIMUM_CHAT_IMPORT_BYTES: usize = rsi_ai_protocol::MAX_REQUEST_BYTES;

/// One inert conversation from a user-selected archive.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatImport {
    /// Exact target registration.
    pub workspace_id: WorkspaceId,
    /// Original creation time.
    pub created_at_ms: u64,
    /// Original normalized title when available.
    pub title: Option<String>,
    /// Active branch in chronological order.
    pub exchanges: Vec<ChatExchange>,
}

/// Question and its original response, without execution authority.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatExchange {
    /// Question time in Unix milliseconds.
    pub asked_at_ms: u64,
    /// Last event time in this exchange.
    pub ended_at_ms: u64,
    /// Original visible user input.
    pub question: String,
    /// Completed answer or disposition.
    pub reply: rsi_agent_session_protocol::ImportedReply,
}

/// Durable result of one imported conversation.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatImported {
    /// Fresh server-issued identity, including when enrollment failed.
    pub session_id: SessionId,
    /// Whether the destination still accepted the Session after commit.
    pub enrolled: bool,
}

/// Opens a conversation in a registered workspace, reusing an eligible member.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenWorkspaceConversation {
    /// Exact Host registration chosen by the user.
    pub workspace_id: WorkspaceId,
    /// Identity to claim if a new conversation is needed.
    pub fresh: SessionId,
    /// When specified, only a member using this preset can be reused.
    pub agent_preset_id: Option<AgentPresetId>,
}

/// Manual fork selection; source identity is authorized before any history is read.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkDraft {
    /// Exact durable source Session.
    pub source_session_id: SessionId,
    /// Before an accepted local Turn or through a completed local Turn.
    pub point: rsi_agent_session_protocol::ForkPoint,
    /// Full history, a bounded local suffix, or no history.
    pub turns: rsi_agent_session_protocol::ForkTurnSelection,
}

/// Idempotent withdrawal of selected unpublished command inputs.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscardDraftInputs {
    /// Exact held identities; missing identities are already absent.
    pub message_ids: Vec<MessageId>,
}
impl DiscardDraftInputs {
    /// Bounds external selection before entering the draft owner.
    pub fn validate(&self) -> Result<()> {
        if self.message_ids.len() > rsi_agent_session_protocol::MAXIMUM_COMMAND_INPUTS {
            return Err(SessionError::Invalid(
                "draft input selection exceeds 64 messages".into(),
            ));
        }
        Ok(())
    }
}

/// One atomic view of a still-unpublished draft.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionDraftView {
    /// Current Header, including the selected preset.
    pub header: Arc<SessionHeader>,
    /// Current lease-local mutation revision.
    pub revision: u64,
    /// Ordered held inputs; their assigned identities survive first publication.
    pub command_inputs: Vec<rsi_agent_session_protocol::CommandMessage>,
}
impl SessionDraftView {
    /// Validates an external draft snapshot using the owning Agent input contract.
    pub fn validate(&self) -> Result<()> {
        rsi_agent_session_protocol::CommandMessage::validate_held(&self.command_inputs)
            .map_err(|error| SessionError::Invalid(error.to_string()))
    }
}

/// Effective preset and editable predecessor at one observation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPresetView {
    /// Effective preset used by the next Turn.
    pub preset_id: AgentPresetId,
    /// Editable predecessor. A started or delegated Session has no selection action.
    pub revision: Option<rsi_agent_session_protocol::CommandRevision>,
}

/// Compare-and-select request after publication and before the first Turn.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectPublishedPreset {
    /// Requested executable preset.
    pub preset_id: AgentPresetId,
    /// Control watermark observed before the edit.
    pub control_seq: u64,
}

/// Compare-and-select request for a new unpublished preset generation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectDraftPreset {
    /// Exact preset selected by the caller.
    pub preset_id: AgentPresetId,
    /// Exact draft revision observed by the caller.
    pub expected_revision: u64,
}

/// One transport-independent user-input block.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionInput {
    /// Already published verbatim file, verified before durable admission.
    File {
        /// Locator-free immutable identity and metadata.
        file: rsi_media_protocol::FileRef,
    },
    /// Immutable captured conversation data, verified before durable admission.
    Reference {
        /// Exact server-captured descriptor, retained unchanged for retries.
        /// Heap-owned to keep other input blocks compact; serialization is transparent.
        reference: Box<rsi_agent_session_protocol::FrozenReference>,
    },
    /// Safe UTF-8 text entering model context directly.
    Text {
        /// Exact text bytes.
        text: String,
    },
    /// Already uploaded canonical image, verified before durable admission.
    Image {
        /// Exact immutable reference returned by Media import.
        media: rsi_media_protocol::MediaRef,
        /// Optional display metadata supplied by the publisher.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presentation: Option<Box<rsi_media_protocol::ImagePresentation>>,
    },
}

/// Validates one complete Session input before provider, Media, Store, or transport work.
pub fn validate_session_input(content: &[SessionInput]) -> Result<()> {
    if content.is_empty() || content.len() > MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS {
        return Err(SessionError::Invalid(format!(
            "Session input must contain 1..={MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS} blocks"
        )));
    }
    let mut text_bytes = 0_usize;
    let mut image_bytes = 0_usize;
    let mut references = 0_usize;
    for block in content {
        match block {
            SessionInput::File { .. } => {}
            SessionInput::Reference { reference } => {
                reference
                    .validate()
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                references += 1;
                text_bytes = text_bytes
                    .checked_add(reference.preview.len())
                    .ok_or_else(|| {
                        SessionError::Invalid("reference preview bytes overflowed".into())
                    })?;
            }
            SessionInput::Text { text } => {
                if text.is_empty()
                    || text.len() > rsi_agent_session_protocol::MAXIMUM_TURN_TEXT_BYTES
                    || text
                        .chars()
                        .any(|character| character == '\0' || character == '\u{7f}')
                {
                    return Err(SessionError::Invalid(format!(
                        "Session message text must contain 1..={} safe UTF-8 bytes",
                        rsi_agent_session_protocol::MAXIMUM_TURN_TEXT_BYTES
                    )));
                }
                text_bytes = text_bytes.checked_add(text.len()).ok_or_else(|| {
                    SessionError::Invalid("Session input text byte total overflowed".into())
                })?;
            }
            SessionInput::Image { media, .. } => {
                media
                    .validate()
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                let bytes = usize::try_from(media.bytes).map_err(|_| {
                    SessionError::Invalid("Session media byte length is unsupported".into())
                })?;
                image_bytes = image_bytes.checked_add(bytes).ok_or_else(|| {
                    SessionError::Invalid("Session media bytes overflowed".into())
                })?;
            }
        }
    }
    if references > rsi_agent_session_protocol::MAXIMUM_MESSAGE_REFERENCES {
        return Err(SessionError::Invalid(
            "at most four references enter one message".into(),
        ));
    }
    if text_bytes > rsi_agent_session_protocol::MAXIMUM_TURN_TEXT_BYTES {
        return Err(SessionError::Invalid(format!(
            "Session message text exceeds {} aggregate bytes",
            rsi_agent_session_protocol::MAXIMUM_TURN_TEXT_BYTES
        )));
    }
    if image_bytes > MAXIMUM_SESSION_INPUT_MEDIA_BYTES {
        return Err(SessionError::Invalid(format!(
            "Session input images exceed {MAXIMUM_SESSION_INPUT_MEDIA_BYTES} aggregate bytes"
        )));
    }
    Ok(())
}

/// Immutable complete input, validated before any external work.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ValidatedSessionInput(Vec<SessionInput>);

impl TryFrom<Vec<SessionInput>> for ValidatedSessionInput {
    type Error = SessionError;
    fn try_from(content: Vec<SessionInput>) -> Result<Self> {
        validate_session_input(&content)?;
        Ok(Self(content))
    }
}
impl<'de> serde::Deserialize<'de> for ValidatedSessionInput {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let content = <Vec<SessionInput> as serde::Deserialize>::deserialize(deserializer)?;
        Self::try_from(content).map_err(serde::de::Error::custom)
    }
}
impl std::ops::Deref for ValidatedSessionInput {
    type Target = [SessionInput];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl IntoIterator for ValidatedSessionInput {
    type Item = SessionInput;
    type IntoIter = std::vec::IntoIter<SessionInput>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
impl<'a> IntoIterator for &'a ValidatedSessionInput {
    type Item = &'a SessionInput;
    type IntoIter = std::slice::Iter<'a, SessionInput>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Initiator of a direct mailbox submission.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmissionOrigin {
    /// Interactive user action.
    #[default]
    User,
    /// Work initiated by the application itself.
    Application,
}

/// One idempotent multimodal mailbox submission.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitInput {
    /// Author of the submission, independently of its presentation attribution.
    #[serde(default)]
    pub origin: SubmissionOrigin,
    /// Immutable direct ingress intent, including non-waking `NextStep`.
    pub delivery: rsi_agent_session_protocol::MessageDelivery,
    /// Caller-preallocated durable message identity.
    pub message_id: MessageId,
    /// Original application presentation identity; never execution authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<rsi_agent_session_protocol::MessageAttribution>,
    /// Nonempty ordered text and image content.
    pub content: ValidatedSessionInput,
    /// Optional invocation-scoped model route.
    pub model: Option<ModelRef>,
    /// Effort for an explicit invocation model; absent means that model's default.
    pub reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    /// Optional invocation-scoped sandbox mode.
    pub sandbox: Option<SandboxMode>,
}

/// One idempotent direct Image submission.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitDirectImage {
    /// Caller-preallocated durable identity.
    pub turn_id: TurnId,
    /// Exact invocation-scoped Image route.
    pub model: ModelRef,
    /// Complete provider-neutral request.
    pub request: ImageRequest,
}

/// Durable acceptance receipt.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnReceipt {
    /// Exact session identity.
    pub session_id: SessionId,
    /// Exact caller-preallocated turn identity.
    pub turn_id: TurnId,
    /// Durable acceptance sequence.
    pub accepted_seq: u64,
}

impl From<SubmittedTurn> for TurnReceipt {
    fn from(value: SubmittedTurn) -> Self {
        Self {
            session_id: value.session_id,
            turn_id: value.turn_id,
            accepted_seq: value.accepted_seq,
        }
    }
}

/// One bounded ascending page immediately before an exclusive cursor.
pub use rsi_agent_store_protocol::StoreBackwardFactPage as SessionHistoryPage;

/// Exclusive position inside one immutable ancestor interval, numbered newest first.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct InheritedCursor {
    /// Position in the captured ancestry.
    pub interval: usize,
    /// Exclusive source sequence, or the selected terminal when absent.
    pub before: Option<u64>,
}

/// Presentation-only page, independent of the child observation watermark.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct InheritedPage {
    /// Session owning this page, absent for an empty selection.
    pub source: Option<SessionId>,
    /// Read-only messages, each bound to a source Session.
    pub messages: Vec<InheritedMessage>,
    /// Earlier selected Facts or an earlier ancestor.
    pub earlier: Option<InheritedCursor>,
}

/// Visible contents of one prepared input group, assistant response or tool result.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct InheritedMessage {
    /// Source Fact sequence.
    pub seq: u64,
    /// Presentation role.
    pub role: InheritedRole,
    /// Optional source in the parent archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<ImportedRow>,
    /// Rendered text window.
    pub text: String,
    /// Readable model reasoning for Trajectory.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    /// Whether any displayed field is a preview of longer content.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Whether a tool reported an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// Roles displayed in inherited conversation history.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritedRole {
    /// Entered human input.
    User,
    /// Conversation model output.
    Assistant,
    /// Model-facing tool result.
    Tool,
}

/// Opaque principal-bound scan continuation with a public visible ordering cut.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentSessionCursor {
    /// Random service-generation token; never a skipped Session identity.
    pub token: String,
    /// Last published Header, if any, for client ordering checks.
    pub after: Option<RecentSessionPosition>,
}
impl RecentSessionCursor {
    /// Validates external cursor syntax; its owner authenticates the private cut.
    pub fn validate(&self) -> Result<()> {
        if self
            .after
            .as_ref()
            .is_some_and(|position| position.created_at_ms == 0)
            || self.token.len() != 32
            || !self
                .token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(SessionError::Invalid("invalid recent cursor".into()));
        }
        Ok(())
    }
}
/// Public ordering position of an already visible Header.
pub use rsi_agent_store_protocol::StoreRecentSessionCursor as RecentSessionPosition;

/// One visible durable Session's Header, activity and watermarks from one Store snapshot.
pub use rsi_agent_store_protocol::StoreRecentSession as SessionSummary;

/// Catalog pages have at most eight Sessions of sixteen 2 KiB reminders each.
pub const SCHEDULE_CATALOG_PAGE_SIZE: usize = 8;
/// A reminder addressed by its immutable identity within its owning Session.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledTaskId {
    /// Caller-visible Session.
    pub session_id: SessionId,
    /// ID assigned when the reminder was created.
    pub id: rsi_agent_session_protocol::DomainRequestId,
}
/// A single deletion reviewed against the caller's linked task catalog.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledTaskDeletion {
    /// Caller-visible Session.
    pub session_id: SessionId,
    /// Exact saved rule, including its immutable reminder ID.
    pub expected: rsi_agent_schedule::Reminder,
}
/// Confirmed deliveries in descending admission order.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledTaskHistory {
    /// Up to twenty entries. No prompt or unfinished attempt appears here.
    pub deliveries: Vec<rsi_agent_schedule::ReminderDelivery>,
}
impl ScheduledTaskHistory {
    /// Checks the remote response against the Schedule domain bounds.
    pub fn validate(&self) -> Result<()> {
        if self.deliveries.len() > rsi_agent_schedule::DELIVERY_HISTORY_LIMIT
            || !self
                .deliveries
                .iter()
                .all(rsi_agent_schedule::valid_delivery)
        {
            return Err(SessionError::Invalid(
                "invalid Schedule delivery history".into(),
            ));
        }
        Ok(())
    }
}

/// Completed reminders selected from one source in the caller's catalog.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InactiveSchedules {
    /// Source of the selected reminders.
    pub session_id: SessionId,
    /// Exact identities confirmed for removal.
    pub ids: Vec<rsi_agent_session_protocol::DomainRequestId>,
}

/// Current reminders in one caller-visible Session, at its observed control cut.
#[derive(Debug, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledSession {
    /// Public identity and immutable creation time for page ordering.
    pub position: RecentSessionPosition,
    /// The current navigation owner holds delivery to this target while archived.
    pub archived: bool,
    /// The Session has used its lifetime automatic Turn allowance.
    pub exhausted: bool,
    /// Current reminders, including paused and consumed ones.
    pub reminders: Vec<ScheduledReminder>,
}
/// Retained rule and the current admission state of its task actions.
#[derive(Debug, Hash, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledReminder {
    /// Durable reminder in its linked Session.
    pub rule: rsi_agent_schedule::Reminder,
    /// The target still holds an acknowledged delivery.
    pub executing: bool,
}
/// Host-wide reminder page. A scan over protected rows can yield an empty intermediate page.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCatalogPage {
    /// Visible Session groups in descending creation order.
    pub sessions: Vec<ScheduledSession>,
    /// Principal- and query-bound continuation.
    pub next: Option<RecentSessionCursor>,
}
/// An authoritative update to the open Host catalog. Apply pages at completion.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleCatalogUpdate {
    /// Replaces an existing page or appends the next contiguous page.
    Page {
        /// Zero-based position.
        index: u32,
        /// One to eight nonempty visible Session groups.
        sessions: Vec<ScheduledSession>,
    },
    /// Publishes the updated catalog, dropping pages beyond this length.
    Complete {
        /// Number of current pages, including any reused from the preceding update.
        pages: u32,
    },
}
/// Demand-driven, generation-scoped catalog updates.
pub type ScheduleCatalogStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<ScheduleCatalogUpdate>> + Send>>;
impl ScheduleCatalogPage {
    /// Validates an external catalog page, including the exclusive public ordering cut.
    pub fn validate(&self, after: Option<&RecentSessionCursor>) -> Result<()> {
        ScheduledSession::validate_page(&self.sessions, after, self.next.as_ref())
    }
}
impl ScheduledSession {
    /// Checks visible ordering and bounded reminders in a catalog response.
    pub fn validate_page(
        groups: &[Self],
        after: Option<&RecentSessionCursor>,
        next: Option<&RecentSessionCursor>,
    ) -> Result<()> {
        if groups.len() > SCHEDULE_CATALOG_PAGE_SIZE {
            return Err(SessionError::Invalid(
                "invalid schedule catalog page size".into(),
            ));
        }
        for group in groups {
            rsi_agent_schedule::validate_reminders(group.reminders.iter().map(|r| &r.rule))
                .map_err(SessionError::Invalid)?;
        }
        validate_visible_order(
            after,
            next,
            groups
                .iter()
                .map(|group| (group.position.created_at_ms, &group.position.session_id)),
        )
    }
}

/// One bounded recent-session page.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentSessionPage {
    /// Exact summaries in descending creation order.
    pub sessions: Vec<SessionSummary>,
    /// Whether more scanning work exists, possibly containing only hidden rows.
    pub has_more: bool,
    /// Continuation for the last scanned row; present exactly when `has_more`.
    pub next: Option<RecentSessionCursor>,
}
impl RecentSessionPage {
    /// Validates external page bounds, visible ordering and scan continuation against the request.
    pub fn validate(&self, after: Option<&RecentSessionCursor>, limit: usize) -> Result<()> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        if self.sessions.len() > limit || self.has_more != self.next.is_some() {
            return Err(SessionError::Invalid("invalid recent page bounds".into()));
        }
        if self
            .sessions
            .iter()
            .any(|row| row.last_activity_ms < row.header.created_at_ms())
        {
            return Err(SessionError::Invalid(
                "recent activity precedes Session creation".into(),
            ));
        }
        validate_visible_order(
            after,
            self.next.as_ref(),
            self.sessions
                .iter()
                .map(|row| (row.header.created_at_ms(), row.header.session_id())),
        )
    }
}

fn validate_visible_order<'a>(
    after: Option<&'a RecentSessionCursor>,
    next: Option<&RecentSessionCursor>,
    positions: impl Iterator<Item = (u64, &'a SessionId)>,
) -> Result<()> {
    if let Some(cursor) = after {
        cursor.validate()?;
    }
    let cut = |position: &'a RecentSessionPosition| (position.created_at_ms, &position.session_id);
    let mut previous = after.and_then(|cursor| cursor.after.as_ref()).map(cut);
    for current in positions {
        if current.0 == 0 || previous.is_some_and(|old| current >= old) {
            return Err(SessionError::Invalid(
                "recent page is not strictly descending".into(),
            ));
        }
        previous = Some(current);
    }
    if let Some(next) = next {
        next.validate()?;
        let visible = next
            .after
            .as_ref()
            .map(|p| (p.created_at_ms, &p.session_id));
        if visible != previous || after.is_some_and(|old| next.token == old.token) {
            return Err(SessionError::Invalid("invalid recent continuation".into()));
        }
    }
    Ok(())
}

/// One attached Session interface.
#[async_trait]
pub trait SessionHandle: fmt::Debug + Send + Sync + 'static {
    /// Reads one local answer's current operator rating.
    async fn message_feedback(
        &self,
        _message: std::num::NonZeroU64,
    ) -> Result<Option<rsi_agent_session_protocol::SavedMessageFeedback>> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Changes the rating at its observed predecessor without executing a Turn.
    async fn change_message_feedback(
        &self,
        _change: rsi_agent_session_protocol::MessageFeedbackChange,
    ) -> Result<rsi_agent_session_protocol::MessageFeedbackOutcome> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Reads the multi-producer `rsi.plugin-records` snapshot for this Session.
    async fn plugin_records(&self) -> Result<rsi_agent_session_protocol::PluginRecordsView> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Reads and verifies one immutable CAS segment of `rsi.plugin-records`.
    async fn read_plugin_record_segment(
        &self,
        _request: rsi_agent_session_protocol::PluginRecordSegmentRequest,
    ) -> Result<rsi_agent_session_protocol::PluginRecordSegmentPage> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Appends CAS-backed records and/or checkpoint to `rsi.plugin-records` while idle or active.
    async fn append_plugin_records(
        &self,
        _request: rsi_agent_session_protocol::AppendPluginRecordsRequest,
    ) -> Result<rsi_agent_session_protocol::PluginRecordsAppendOutcome> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Queries the paid boundary without dispatching a command.
    async fn compact_status(
        &self,
        _command: rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<rsi_agent_turn_protocol::CompactionOutcome>> {
        Err(SessionError::Invalid(
            "manual compaction unavailable".into(),
        ))
    }
    /// Compacts eligible durable history without accepting a conversation turn.
    async fn compact(
        &self,
        _command: rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<rsi_agent_turn_protocol::CompactionOutcome> {
        Err(SessionError::Invalid(
            "manual compaction unavailable".into(),
        ))
    }
    /// Summarizes the trusted application's retained interval in the open Turn.
    async fn compact_application_region(
        &self,
        _region: rsi_agent_turn_protocol::CompactionRegion,
    ) -> Result<rsi_agent_session_protocol::EffectId> {
        Err(SessionError::Invalid(
            "application region compaction unavailable".into(),
        ))
    }
    /// Reserves the idle driver for an authenticated owner application callback.
    async fn begin_application_maintenance(
        &self,
    ) -> Result<Option<Box<dyn rsi_agent_turn_protocol::SessionMaintenance>>> {
        Err(SessionError::NotFound("application maintenance".into()))
    }
    /// Installs attributed text supplied by a trusted Host application for the open Turn.
    async fn install_plugin_checkpoint(
        &self,
        _turn: rsi_agent_session_protocol::TurnId,
        _effect: rsi_agent_session_protocol::EffectId,
        _checkpoint: rsi_agent_session_protocol::PluginCheckpoint,
    ) -> Result<()> {
        Err(SessionError::Invalid(
            "plugin checkpoint installation unavailable".into(),
        ))
    }
    /// Releases an unsubmitted frozen-reference reservation for this exact Session.
    async fn release_reference(
        &self,
        snapshot: rsi_agent_session_protocol::ReferenceSnapshotRef,
    ) -> Result<()> {
        let _ = snapshot;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }

    /// Exports a fixed durable cut without submitting or resuming execution.
    async fn export(&self, options: export::ExportOptions) -> Result<export::ExportStream> {
        let _ = options;
        Err(SessionError::NotFound("Session export".into()))
    }
    /// Reads the manual shell and the caller's current terminal bindings.
    async fn terminal_catalog(&self) -> Result<terminal::Catalog> {
        Err(
            terminal::PtyError::Unavailable("this Session service has no terminal catalog".into())
                .into(),
        )
    }
    /// Opens the optional Agent terminal source for the caller's Session surface.
    async fn observe_agent_terminals(&self) -> Result<terminal::AgentTerminalStream> {
        Err(SessionError::NotFound("Agent terminals".into()))
    }
    /// Waits until the caller's exact terminal key no longer identifies a live binding.
    async fn wait_terminal_closed(&self, key: &str) -> Result<()> {
        let _ = key;
        Err(terminal::PtyError::Unavailable(
            "this Session service has no terminal retention".into(),
        )
        .into())
    }
    /// Opens a local executor's private controller. Remote handles do not confer this authority.
    async fn open_agent_terminal(
        self: Arc<Self>,
        _request: terminal::AgentRequest,
    ) -> Result<Box<dyn terminal::AgentTerminal>> {
        Err(
            terminal::PtyError::Unavailable("Agent terminals require a local Session".into())
                .into(),
        )
    }
    /// Operates a live terminal under the frozen workspace policy. First creation persists a fresh Session.
    async fn borrow_terminal(
        &self,
        request: terminal::Request,
    ) -> Result<Box<dyn terminal::AttachmentLease>> {
        let _ = request;
        Err(terminal::PtyError::Unavailable(
            "this Session service has no process-local attachment owner".into(),
        )
        .into())
    }
    /// Executes a finite terminal request under this Session's authority.
    async fn terminal(&self, request: terminal::Request) -> Result<terminal::Reply> {
        let _ = request;
        Err(
            terminal::PtyError::Unavailable("this Session service has no terminal provider".into())
                .into(),
        )
    }
    /// Opens one persistent output stream for a terminal read request.
    async fn observe_terminal_output(
        &self,
        request: terminal::Request,
    ) -> Result<terminal::TerminalOutputStream> {
        let _ = request;
        Err(
            terminal::PtyError::Unavailable("this Session service has no terminal stream".into())
                .into(),
        )
    }
    /// Reads one recorded reference in this Session or its actual inherited parent interval.
    async fn read_recorded_reference(
        &self,
        request: rsi_agent_session_protocol::ReferenceReadRequest,
    ) -> Result<rsi_agent_session_protocol::ReferenceTextPage> {
        let _ = request;
        Err(SessionError::NotFound("Session reference owner".into()))
    }
    /// Freezes a durable source conversation for this handle's actual Header.
    async fn capture_reference(
        &self,
        source: SessionId,
    ) -> Result<rsi_agent_session_protocol::FrozenReference> {
        let _ = source;
        Err(SessionError::NotFound("Session reference owner".into()))
    }
    /// Reads frozen draft reference contents with the original target binding.
    async fn preview_reference(
        &self,
        reference: rsi_agent_session_protocol::FrozenReference,
        offset: usize,
        maximum: usize,
    ) -> Result<rsi_agent_session_protocol::ReferenceTextPage> {
        let _ = (reference, offset, maximum);
        Err(SessionError::NotFound("Session reference owner".into()))
    }
    /// Performs an optional finite read through this Session's composition.
    async fn read_resource(
        &self,
        request: rsi_agent_session_protocol::SessionResourceRequest,
    ) -> Result<ResourceSnapshot> {
        let _ = request;
        Err(SessionError::NotFound("Session resources".into()))
    }
    /// Observes the current and subsequent Session background job rosters.
    async fn observe_background_jobs(&self) -> Result<BackgroundJobsStream> {
        Err(SessionError::NotFound("background jobs".into()))
    }
    /// Observes changes without reporting the job or cancelling it on disconnect.
    async fn observe_job_output(&self, _job: JobOutputTarget) -> Result<JobOutputStream> {
        Err(SessionError::NotFound("background job".into()))
    }
    /// Checks whether this caller is the Host owner for Session controls.
    async fn is_host_owner(&self) -> Result<bool> {
        Ok(false)
    }
    /// Requests a human stop and leaves delivery of the terminal notice to the Session.
    async fn stop_background_job(&self, _job: BackgroundJobId) -> Result<()> {
        Err(SessionError::NotFound("background job".into()))
    }
    /// Peeks one bounded current-claim process tail without consuming results.
    async fn peek_job(
        &self,
        request: rsi_agent_turn_protocol::JobPreviewRequest,
    ) -> Result<rsi_agent_turn_protocol::JobPreviewPage>;
    /// Reads exact captured request bytes without reconstructing context or executing work.
    async fn evidence(&self, request: EvidenceRead) -> Result<EvidencePage>;
    /// Reads current-Turn process-local status without reporting or acquiring Jobs.
    async fn read_jobs(
        &self,
        request: rsi_agent_turn_protocol::TurnJobsRequest,
    ) -> Result<JobsSnapshot> {
        let _ = request;
        Err(SessionError::NotFound("current-Turn Jobs".into()))
    }
    /// Controls an optional Host-owned Goal; reading state never substitutes for this action.
    async fn control_goal(
        &self,
        request: rsi_goal::GoalControl,
    ) -> Result<rsi_goal::GoalControlReceipt> {
        let _ = request;
        Err(SessionError::NotFound("Goal controller".into()))
    }
    /// Controls a Goal on behalf of a trusted Host application that authenticates its plugin caller.
    /// Portable Session clients expose only ordinary operator controls.
    async fn control_application_goal(
        &self,
        _request: rsi_goal::GoalControl,
    ) -> Result<rsi_goal::GoalControlReceipt> {
        Err(SessionError::NotFound("application Goal controller".into()))
    }
    /// Revokes continuation authority for the owner application without changing Goal history.
    async fn disarm_application_goal(&self) -> Result<()> {
        Err(SessionError::NotFound("application Goal controller".into()))
    }
    /// Reads current process-local Goal driving independently of its durable projection.
    async fn goal_status(&self) -> Result<rsi_goal::GoalLiveState> {
        Err(SessionError::NotFound("Goal controller".into()))
    }
    /// Observes bounded complete live Goal snapshots; detach does not cancel execution.
    async fn observe_goal(&self) -> Result<GoalStream> {
        Err(SessionError::NotFound("Goal controller".into()))
    }
    /// Reads the current Header and revision from one live draft snapshot.
    /// Returns `NotFound` when this handle has no unpublished draft; other failures
    /// do not establish that durable history is available.
    async fn draft_snapshot(&self) -> Result<SessionDraftView>;
    /// Observes draft revisions until publication (`None`), without extending draft lifetime.
    async fn observe_draft(&self) -> Result<DraftRevisionStream>;
    /// Whether this preparation can be reopened from a shared catalog Header.
    fn is_shared_blank(&self) -> bool {
        false
    }
    /// Retains an exact draft generation against idle expiry; Local-only, without execution authority.
    fn retain_draft(&self) -> Result<Option<Box<dyn DraftOwner>>> {
        Err(SessionError::Invalid(
            "process-local draft ownership is unavailable".into(),
        ))
    }
    /// Removes selected held inputs without publishing or changing domain state.
    async fn discard_draft_inputs(&self, request: DiscardDraftInputs) -> Result<SessionDraftView> {
        let _ = request;
        Err(SessionError::Invalid(
            "draft input withdrawal is unsupported".into(),
        ))
    }
    /// Selects a fully prepared preset only at the expected unpublished revision.
    async fn select_preset(&self, request: SelectDraftPreset) -> Result<SessionDraftView>;
    /// Reads the effective preset and the predecessor at which it can change.
    async fn preset_view(&self) -> Result<SessionPresetView>;
    /// Selects a generation while the published Session has no Turn.
    async fn select_published_preset(&self, request: SelectPublishedPreset) -> Result<u64>;
    /// Returns the resulting draft or durable revision and whether the preset changed.
    async fn select_agent_preset(
        &self,
        preset_id: AgentPresetId,
    ) -> Result<(rsi_agent_session_protocol::CommandRevision, bool)> {
        use rsi_agent_session_protocol::CommandRevision;
        let view = self.preset_view().await?;
        let revision = view
            .revision
            .ok_or_else(|| SessionError::NotFound("editable Agent preset".into()))?;
        if view.preset_id == preset_id {
            return Ok((revision, false));
        }
        let selected = match revision {
            CommandRevision::Draft { revision } => {
                let draft = self
                    .select_preset(SelectDraftPreset {
                        preset_id,
                        expected_revision: revision,
                    })
                    .await?;
                CommandRevision::Draft {
                    revision: draft.revision,
                }
            }
            CommandRevision::Durable { control_seq } => {
                let control_seq = self
                    .select_published_preset(SelectPublishedPreset {
                        preset_id,
                        control_seq,
                    })
                    .await?;
                CommandRevision::Durable { control_seq }
            }
        };
        Ok((selected, true))
    }
    /// Lists the pinned command catalog and exact draft or durable predecessor.
    async fn commands(&self) -> Result<rsi_agent_session_protocol::SessionCommandsView>;
    /// Prepares a durable edit, optionally requiring the exact unpublished draft.
    async fn prepare_application_commands(
        &self,
        _expected_draft_revision: Option<u64>,
    ) -> Result<rsi_agent_session_protocol::CommandRevision> {
        Err(SessionError::NotFound(
            "application command preparation".into(),
        ))
    }
    /// Executes one frozen logical invocation; no callback is implicitly replayed.
    async fn execute_command(
        &self,
        invocation: rsi_agent_session_protocol::SessionCommandInvocation,
    ) -> Result<rsi_agent_session_protocol::SessionCommandReceipt>;
    /// Applies a typed model-picker selection to this Session.
    async fn select_model(
        &self,
        request: SelectSessionModel,
    ) -> Result<rsi_agent_session_protocol::SessionCommandReceipt> {
        self.execute_command(request.invocation()?).await
    }
    /// Reads the model picker's current choice and corresponding edit predecessor.
    async fn model_selection(&self) -> Result<SessionModelView>;
    /// Queries the original compact receipt in the current draft lease or durable Session.
    async fn command_status(
        &self,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<rsi_agent_session_protocol::SessionCommandReceipt>>;
    /// Reads only the immutable acceptance record matching this exact identity and cursor.
    async fn read_message(
        &self,
        message_id: &MessageId,
        accepted_control_seq: u64,
    ) -> Result<AgentMessage>;
    /// Retains the immutable candidate or durable Header snapshot at admission.
    async fn header(&self) -> Result<Arc<SessionHeader>>;
    /// Accepts one multimodal message and waits for durable mailbox acceptance.
    /// `NextStep` publishes held context without waking execution.
    async fn submit(&self, request: SubmitInput) -> Result<MessageReceipt>;
    /// Reads the latest durable claim or discard state for one message.
    async fn message_status(&self, message_id: &MessageId) -> Result<MessageReceipt>;
    /// Resumes an inbox only at the caller's displayed Control sequence.
    async fn resume_queue(
        &self,
        request: rsi_agent_session_protocol::QueueResumeRequest,
    ) -> Result<rsi_agent_session_protocol::QueueResumeReceipt>;
    /// Edits Human input or withdraws pending input without cancelling a claimed Turn.
    /// Success binds the receipt to this exact request, including its fingerprint.
    async fn mutate_queue(
        &self,
        request: rsi_agent_session_protocol::QueueMutationRequest,
    ) -> Result<rsi_agent_session_protocol::QueueMutationReceipt>;
    /// Looks up the original operation after an unknown reply, including after restart.
    async fn queue_mutation_status(
        &self,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>>;
    /// Accepts one direct Image generation turn and waits for durable acceptance.
    async fn generate_image(&self, request: SubmitDirectImage) -> Result<TurnReceipt>;
    /// Idempotently cancels an unclaimed message or an accepted Turn.
    async fn cancel(
        &self,
        target: CancelTarget,
        reason: Option<CancelReason>,
    ) -> Result<CancelResult>;
    /// Waits for whole-driver quiescence without reserving the next admission.
    async fn wait_idle(&self) -> Result<()> {
        Err(SessionError::NotFound("Session idle waiting".into()))
    }
    /// Resolves one recorded invocation and its declaration in this Session.
    async fn recorded_tool(&self, request: RecordedToolRead) -> Result<RecordedToolResult>;
    /// Reads one bounded backward history page.
    async fn history_before(
        &self,
        exclusive_before_seq: Option<u64>,
        limit: usize,
    ) -> Result<SessionHistoryPage>;
    /// Reads one bounded server-derived conversation transcript page.
    async fn conversation_history_before(
        &self,
        exclusive_before_seq: Option<u64>,
        limit: usize,
    ) -> Result<Arc<ConversationHistoryPage>>;
    /// Looks up the start and bounded preview for one local Turn without opening a stream.
    async fn turn_outline(&self, number: std::num::NonZeroU64) -> Result<TurnOutlineEntry>;
    /// Reads a display page within this child's immutable fork selection.
    async fn inherited_history(&self, _cursor: InheritedCursor) -> Result<InheritedPage> {
        Err(SessionError::NotFound("inherited history".into()))
    }
    /// Reconnectably observes durable control records and Facts after exact cursors.
    async fn observe(&self, cursor: ObservationCursor) -> Result<SessionObservationStream>;
    /// Opens one conversation feed. A draft follows projections and Goal state until publication.
    async fn observe_surface(self: Arc<Self>, view: SurfaceView) -> Result<SurfaceStream> {
        Ok(surface::observe(self, view))
    }
    /// Observes live model prefixes without advancing durable cursors.
    async fn observe_models(&self) -> Result<ModelLiveStream> {
        Err(SessionError::Invalid(
            "live model observation is unsupported".into(),
        ))
    }
    /// Observes a complete initial live interaction snapshot and coalesced changes.
    async fn observe_interactions(&self) -> Result<InteractionStream>;
    /// Observes complete extension views at one draft revision or durable dual cursor.
    async fn observe_projections(&self) -> Result<ProjectionStream>;
    /// Reads or advances this Session's bounded durable usage reduction.
    async fn metrics(&self) -> Result<MetricsRead>;
    /// Explicit bounded tree usage cycle; refresh only replaces a completed cycle.
    async fn tree_metrics(&self, refresh: bool) -> Result<TreeMetricsRead>;

    /// Returns an ordered prefix of descriptions visible at the requested revisions.
    async fn team_tasks(&self, tasks: TeamTaskBatch) -> Result<Vec<Option<String>>> {
        Ok(vec![None; tasks.keys().len()])
    }

    /// Reads activity and membership from one durable subtree snapshot.
    async fn agent_subtree(&self) -> Result<rsi_agent_store_protocol::StoreAgentSubtreeSnapshot>;
    /// Captures one atomic durable inspection of this Session and subtree.
    async fn inspect(&self) -> Result<rsi_agent_store_protocol::StoreSessionInspection>;
    /// Holds a live interaction without submitting an answer.
    async fn hold_interaction(&self, request: HoldInteraction) -> Result<bool>;
    /// Lists this root Session's live pending human questions.
    async fn pending_questions(&self) -> Result<Vec<PendingQuestion>>;
    /// Accepts or retries a live answer without promising durable Tool settlement.
    async fn answer_question(
        &self,
        id: &str,
        answer: rsi_user_questions_protocol::QuestionAnswer,
    ) -> Result<bool>;

    /// Lists live pending approvals for this Session and its descendants.
    async fn pending_approvals(&self) -> Result<Vec<PendingApproval>>;
    /// Settles the exact approval tuple after validating its owner in this subtree.
    async fn answer_approval(
        &self,
        owner: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<bool>;

    /// Owner-selectable permission modes for this Session.
    async fn permission_catalog(&self) -> Result<PermissionCatalog> {
        Err(SessionError::Invalid(
            "permission catalog unavailable".into(),
        ))
    }

    /// Answer a single live response-wide request as the owner.
    async fn answer_response(&self, _answer: ResponseAnswer) -> Result<bool> {
        Ok(false)
    }

    /// Answers a live request in this exact Session and attempts its rule
    /// change before returning control to the waiting Tool.
    async fn answer_and_remember(
        &self,
        _answer: RememberApproval,
    ) -> Result<RememberApprovalResult> {
        Err(SessionError::Invalid("saved approvals unavailable".into()))
    }
}

/// Opaque process-local ownership against idle draft expiration.
pub trait DraftOwner: fmt::Debug + Send + Sync + 'static {
    /// Whether this retained generation remains unpublished and unretired; not execution authority.
    fn is_active(&self) -> bool;
}

/// Exact outcome of explicit unpublished-draft retirement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DraftRelease {
    /// The unpublished generation was released.
    Released,
    /// The identity is absent or already durable.
    NotDraft,
    /// Draft creation or a scoped operation is still active.
    Busy,
}
/// Local lifetime control without durable mutation or execution authority.
pub trait SessionDraftControl: fmt::Debug + Send + Sync + 'static {
    /// Expires one unpublished inactive draft and leaves durable Sessions unchanged.
    fn release_draft(&self, session: &SessionId) -> DraftRelease;
}
/// Local lifetime authority for explicitly closing unpublished drafts.
#[derive(Debug)]
pub struct SessionDraftControlContract;
impl rsi_meta_contract::LocalContract for SessionDraftControlContract {
    const KEY: &'static str = "rsi.session.drafts";
    type Service = dyn SessionDraftControl;
}

/// Product cleanup state, separate from canonical Store retirement.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStatus {
    /// Session purge has not completed.
    Pending,
    /// The selected owner has removed its records or generated cache objects.
    Complete,
    /// This Host does not supply this cleanup owner.
    Unavailable,
    /// Cleanup failed and can be retried with the original operation.
    Failed,
}
/// Product maintenance receipt with independent cleanup outcomes.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPurgeReceipt {
    /// Mechanical durable deletion receipt.
    pub store: rsi_agent_store_protocol::PurgeReceipt,
    /// Separately acknowledged metadata cleanup.
    pub navigation: CleanupStatus,
    /// Separately acknowledged best-effort output cleanup.
    pub spill: CleanupStatus,
}
/// Local owner for idempotent metadata cleanup after canonical retirement.
#[async_trait]
pub trait SessionPurgeCleanup: fmt::Debug + Send + Sync {
    /// Resolves the completed Store operation itself before removing exact metadata.
    async fn cleanup(&self, operation_id: &str) -> Result<()>;
    /// Observes durable metadata absence without starting cleanup.
    async fn status(&self, operation_id: &str) -> Result<CleanupStatus>;
}
/// Optional metadata-owner contract, looked up at execution time.
#[derive(Debug)]
pub struct SessionPurgeCleanupContract;
impl rsi_meta_contract::LocalContract for SessionPurgeCleanupContract {
    const KEY: &'static str = "rsi.session.purge-cleanup";
    type Service = dyn SessionPurgeCleanup;
}

/// Synchronous live-memory cleanup notified when Sessions are retired/purged.
pub trait SessionRetirementCleanup: fmt::Debug + Send + Sync + 'static {
    /// Drops all live in-memory resources owned for the retired Sessions.
    fn release_sessions(&self, sessions: &[SessionId]);
}
/// Optional live-memory cleanup contract looked up at Session retirement.
#[derive(Debug)]
pub struct SessionRetirementCleanupContract;
impl rsi_meta_contract::LocalContract for SessionRetirementCleanupContract {
    const KEY: &'static str = "rsi.session.retirement-cleanup";
    type Service = dyn SessionRetirementCleanup;
}

/// Transport-independent Session domain service.
#[async_trait]
pub trait SessionService: fmt::Debug + Send + Sync + 'static {
    /// Queues an operator-requested delivery in the linked Session.
    async fn run_scheduled_task(&self, _task: ScheduledTaskId) -> Result<bool> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Removes future occurrences, rejecting a changed rule and returning false on absence.
    async fn delete_scheduled_task(&self, _task: ScheduledTaskDeletion) -> Result<bool> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Reads confirmed deliveries for one visible reminder.
    async fn scheduled_task_history(&self, _task: ScheduledTaskId) -> Result<ScheduledTaskHistory> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Removes observed completed reminders, atomically per source Session.
    async fn delete_inactive_schedules(&self, _groups: Vec<InactiveSchedules>) -> Result<usize> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Observes the initial visible catalog and later changes while the consumer is present.
    async fn observe_scheduled_tasks(&self) -> Result<ScheduleCatalogStream> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Reads caller-visible current reminders across Sessions without activating a target.
    async fn scheduled_tasks(
        &self,
        _after: Option<&RecentSessionCursor>,
    ) -> Result<ScheduleCatalogPage> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Local-Host-only bounded preview of unreferenced Agent-CAS registrations.
    async fn preview_cas_gc(
        &self,
        limit: usize,
    ) -> Result<Vec<rsi_agent_store_protocol::CasGcTarget>> {
        let _ = limit;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Local-Host-only idempotent collection of one exact publication generation.
    async fn collect_cas(
        &self,
        request: rsi_agent_store_protocol::CasGcRequest,
    ) -> Result<rsi_agent_store_protocol::CasGcReceipt> {
        let _ = request;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Pure observation of an original collection operation.
    async fn cas_gc_status(
        &self,
        operation: &str,
    ) -> Result<Option<rsi_agent_store_protocol::CasGcReceipt>> {
        let _ = operation;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }

    /// Previews exact optimistic retirement without cancelling readers.
    async fn preview_purge(
        &self,
        request: rsi_agent_store_protocol::PurgeRequest,
    ) -> Result<rsi_agent_store_protocol::PurgePreview> {
        let _ = request;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Admits retirement and advances one bounded batch; retry the same request.
    async fn purge(
        &self,
        request: rsi_agent_store_protocol::PurgeRequest,
    ) -> Result<std::result::Result<SessionPurgeReceipt, rsi_agent_store_protocol::PurgePreview>>
    {
        let _ = request;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Reads an exact operation, authorized by its original execution locations.
    async fn purge_status(&self, operation_id: &str) -> Result<Option<SessionPurgeReceipt>> {
        let _ = operation_id;
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }

    /// Reads bounded current-generation activity without discovering cold history.
    async fn activity(&self) -> Result<SessionActivityPage> {
        Err(SessionError::NotFound("Session activity owner".into()))
    }
    /// Filters up to 64 distinct, ascending reminder identities in order without opening them.
    async fn visible_activity_sessions(&self, _sessions: &[SessionId]) -> Result<Vec<SessionId>> {
        Err(SessionError::NotFound("Session activity owner".into()))
    }
    /// Reads a fresh durable Header and activity/cut summary from one metadata snapshot.
    /// Does not create a handle, load transcript, or touch activity.
    async fn read_summary(&self, session_id: &SessionId) -> Result<SessionSummary>;
    /// Creates one unpublished draft handle after rejecting a durable identity collision.
    async fn create(&self, request: CreateSession) -> Result<Arc<dyn SessionHandle>>;
    /// Returns the archive limits only when the actual credential is the Host owner.
    async fn chat_import_limits(&self) -> Result<Option<ChatImportLimits>> {
        Ok(None)
    }
    /// Persists a complete archived conversation as a new root without executing it.
    async fn import_chat(&self, _request: ChatImport) -> Result<ChatImported> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Opens an unstarted member or enrolls a newly created conversation.
    async fn open_workspace(
        &self,
        _request: OpenWorkspaceConversation,
    ) -> Result<Arc<dyn SessionHandle>> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Previews manual shell choices on a registered Workspace without creating a Session.
    async fn workspace_shells(
        &self,
        _workspace: &WorkspaceId,
    ) -> Result<Vec<terminal::ShellChoice>> {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
    /// Resolves a live draft or attaches to one exact durable session from Store alone.
    async fn attach(&self, session_id: &SessionId) -> Result<Arc<dyn SessionHandle>>;
    /// Lists one bounded creation-time-descending page.
    async fn list_recent(
        &self,
        after: Option<&RecentSessionCursor>,
        limit: usize,
    ) -> Result<RecentSessionPage>;
}

/// Navigation metadata for an unpublished conversation on one device.
#[derive(Debug, Clone)]
pub struct DeviceDraft {
    /// An unpublished Session owned by the enumerated device.
    pub session_id: SessionId,
    /// Explicit registration selected at creation or inherited from the fork source.
    pub workspace_id: Option<WorkspaceId>,
    /// Actual draft location.
    pub coordinates: rsi_agent_session_protocol::ExecutionCoordinates,
    /// Time the draft was created.
    pub created_at_ms: u64,
    /// Completed turns retained by the immutable inherited-history selection.
    pub inherited_turns: u64,
}

/// Whether draft admission can share an identity already reserved in this generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DraftClaim {
    /// Join an identical in-flight or live preparation.
    JoinIdentical,
    /// Fail if another caller has already reserved the identity.
    Exclusive,
}

/// Ordinary Session preparation at an already resolved execution directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlankSession {
    /// Registration to enroll in. Independent plugin Agents omit it.
    pub workspace: Option<WorkspaceId>,
    /// Identity reserved through preparation and durable publication.
    pub session_id: SessionId,
    /// Directory canonicalized by the registered location or its filesystem owner.
    pub coordinates: rsi_agent_session_protocol::ExecutionCoordinates,
    /// Explicit preset or the current catalog default.
    pub agent_preset_id: Option<AgentPresetId>,
}

/// Trusted server ingress to the same draft owner used by ordinary local callers.
#[async_trait]
pub trait SessionIngress: fmt::Debug + Send + Sync + 'static {
    /// Creates a discoverable ordinary blank under the caller's execution authority.
    async fn create_shared_blank(
        &self,
        _request: BlankSession,
        _origin: rsi_api_protocol::CallOrigin,
        _claim: DraftClaim,
    ) -> Result<Arc<dyn SessionHandle>> {
        Err(SessionError::Invalid(
            "shared blank Sessions unavailable".into(),
        ))
    }
    /// Prepares an independent fork in its source directory under the caller's authority.
    async fn fork_from(
        &self,
        _session: SessionId,
        _fork: ForkDraft,
        _origin: rsi_api_protocol::CallOrigin,
    ) -> Result<Arc<dyn SessionHandle>> {
        Err(SessionError::Invalid(
            "application forks unavailable".into(),
        ))
    }
    /// Subscribes before listing this caller's drafts and durable Sessions. Hints grant no read authority.
    fn watch_directory(
        &self,
        _device: &rsi_api_protocol::AuthenticatedDevice,
    ) -> Result<Option<DirectoryChanges>> {
        Ok(None)
    }

    /// Reads only ready, visible, unpublished draft locations for this authenticated device.
    async fn device_drafts(
        &self,
        device: &rsi_api_protocol::AuthenticatedDevice,
        workspace: Option<&WorkspaceId>,
    ) -> Result<Vec<DeviceDraft>>;
    /// Binds every service operation and returned handle to this authenticated caller.
    fn scoped(&self, origin: rsi_api_protocol::CallOrigin) -> Arc<dyn SessionService>;
}

/// A directory or live shared preparation needs another authorized read.
#[derive(Debug, PartialEq, Eq)]
pub enum DirectoryChange {
    /// Membership, activity or visibility may have changed.
    Catalog,
    /// One visible shared blank changed its revision or published a Turn.
    SharedBlank(SessionId),
    /// The reader missed shared-blank changes and must reconcile its own observations.
    RecheckSharedBlanks,
}
/// Coalesced directory invalidations. An error or stream end retires the observation.
pub type DirectoryChanges =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<DirectoryChange>> + Send>>;

/// Server-only creation authority; ordinary clients never publish this contract.
#[derive(Debug)]
pub struct SessionIngressContract;
impl rsi_meta_contract::LocalContract for SessionIngressContract {
    const KEY: &'static str = "rsi.session.ingress";
    type Service = dyn SessionIngress;
}

/// Admission policy enforced by the Session owner for one external ingress route.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IngressTurnPolicy {
    /// Exact registered `WorkspaceId`s or canonical local workspace paths admitted for this route.
    /// Empty always denies fail-closed.
    pub allowed_workspaces: std::collections::BTreeSet<String>,
    /// Optional required Agent preset for sessions admitted through this route.
    pub required_preset: Option<AgentPresetId>,
    /// Maximum permitted Session sandbox mode; `SandboxMode::DangerFullAccess` is always rejected.
    pub max_sandbox: SandboxMode,
}

/// Validated turn input submitted on behalf of an operator-admitted external ingress route.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IngressTurnSubmission {
    /// Registered `WorkspaceId` or canonical local workspace path; resolved against `WorkspaceRegistry`.
    pub workspace: String,
    /// Caller-preallocated durable Session identity.
    pub session_id: SessionId,
    /// Caller-preallocated durable Message identity (idempotency key).
    pub message_id: MessageId,
    /// Validated input content.
    pub content: ValidatedSessionInput,
    /// Optional requested Agent preset (must match `policy.required_preset` when set).
    pub agent_preset_id: Option<AgentPresetId>,
    /// Optional presentation attribution (never execution authority).
    pub attribution: Option<rsi_agent_session_protocol::MessageAttribution>,
}

/// Narrow Session-owned contract for bounded external ingress turn submission under `CallOrigin::Ingress`.
#[async_trait]
pub trait SessionTurnIngress: fmt::Debug + Send + Sync + 'static {
    /// Validates workspace containment, preset binding, and effective Session sandbox mode
    /// (unconditionally denying `SandboxMode::DangerFullAccess`), then submits one turn input.
    async fn submit_ingress_turn(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        policy: &IngressTurnPolicy,
        submission: IngressTurnSubmission,
    ) -> Result<MessageReceipt>;
}

/// Server-only narrow ingress turn submission contract; grants no local/owner or config authority.
#[derive(Debug)]
pub struct SessionTurnIngressContract;
impl rsi_meta_contract::LocalContract for SessionTurnIngressContract {
    const KEY: &'static str = "rsi.session.turn-ingress";
    type Service = dyn SessionTurnIngress;
}

/// One shared Session domain service in a composition generation.
#[derive(Debug)]
pub struct SessionContract;
impl rsi_meta_contract::LocalContract for SessionContract {
    const KEY: &'static str = "rsi.session";
    type Service = dyn SessionService;
}

/// Maintenance receipt family used to reconcile an uncertain mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceKind {
    /// Exact selected Session retirement.
    Purge,
    /// Exact Agent-CAS publication collection.
    CasGc,
}

/// Closed Session application failure taxonomy shared by all adapters.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum SessionError {
    /// Dispatch may have committed; query this kind's original operation receipt.
    #[error(
        "{kind:?} operation {operation_id} has an unknown outcome; query its original identity"
    )]
    MaintenanceOutcomeUnknown {
        /// Receipt family, never inferred from a potentially reused identity.
        kind: MaintenanceKind,
        /// Original caller-preallocated operation identity.
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId,
    },
    /// Bounded live terminal failure, including explicit unsupported platform/policy.
    #[error(transparent)]
    Terminal(#[from] terminal::PtyError),
    /// This caller's terminal creation key can no longer allocate or recover its shell.
    #[error("terminal creation key has retired")]
    TerminalKeyRetired,
    /// New Sessions require an explicitly configured default model.
    #[error(
        "Setup required: configure rsi.agent.default_model with its deployment and model fields"
    )]
    SetupRequired,
    /// An existing command identity names different logical input.
    #[error("command request {request_id} conflicts with its original invocation")]
    CommandConflict {
        /// Exact Session-scoped idempotency identity.
        request_id: rsi_agent_session_protocol::DomainRequestId,
    },
    /// A command no longer names the current draft or durable predecessor.
    #[error("command revision conflict: expected {expected:?}, actual {actual:?}")]
    CommandRevisionConflict {
        /// Frozen caller predecessor.
        expected: rsi_agent_session_protocol::CommandRevision,
        /// Current owning revision.
        actual: rsi_agent_session_protocol::CommandRevision,
    },
    /// Delivery or Store reconciliation cannot establish the command's result.
    #[error("command request {request_id} has an unknown outcome; query its original identity")]
    CommandOutcomeUnknown {
        /// Exact original request identity; never replaced automatically.
        request_id: rsi_agent_session_protocol::DomainRequestId,
    },
    /// Common API failure, including uncertain mutation outcomes.
    #[error(transparent)]
    Api(rsi_api_protocol::ApiError),
    /// Malformed, oversized, or state-incompatible request.
    #[error("invalid Session operation: {0}")]
    Invalid(String),
    /// Selected durable identity is absent.
    #[error("Session object was not found: {0}")]
    NotFound(String),
    /// A live draft identity was reused with different canonical creation input.
    #[error("Session draft `{session}` conflicts with existing creation input")]
    DraftConflict {
        /// Exact caller-owned Session identity.
        session: String,
    },
    /// A preallocated Turn identity names a different canonical submission.
    #[error("Session `{session}` turn `{turn}` conflicts with an existing submission")]
    Conflict {
        /// Exact session identity.
        session: String,
        /// Exact turn identity.
        turn: String,
    },
    /// A preallocated Message identity names different canonical input.
    #[error("Session `{session}` message `{message}` conflicts with accepted input")]
    MessageConflict {
        /// Exact Session identity.
        session: String,
        /// Exact Message identity.
        message: String,
    },
    /// Transport failed after a caller-owned idempotency identity was allocated;
    /// retry or query that exact message identity to reconcile the durable outcome.
    #[error(
        "Session `{session}` message `{message}` has an unknown durable outcome; retry with the same message identity"
    )]
    MessageOutcomeUnknown {
        /// Exact Session identity.
        session: String,
        /// Caller-owned Message identity safe to retry or query.
        message: String,
    },
    /// A queue operation identity was reused with different immutable input.
    #[error("queue operation identity conflicts with its durable request")]
    QueueOperationConflict,
    /// Delivery cannot establish this exact mutation's result.
    #[error(
        "queue operation {operation_id} has an unknown outcome; query or retry the same request"
    )]
    QueueOutcomeUnknown {
        /// Original caller identity, retained until reconciliation.
        operation_id: rsi_agent_session_protocol::QueueOperationId,
    },
    /// A bounded live resource is exhausted.
    #[error("Session capacity is exhausted")]
    Capacity,
    /// Host admission has stopped.
    #[error("Service Host is shutting down")]
    ShuttingDown,
    /// Local implementation or durable dependency failed.
    #[error("Session backend failed: {0}")]
    Backend(String),
}

/// Session application result.
pub type Result<T> = std::result::Result<T, SessionError>;

/// Bounded durable usage progress for one fixed Session watermark.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsRead {
    /// Current selection and capability facts, independent of the usage watermark.
    pub current_model: ModelSelectionRead,
    /// Exact Session owning these Facts.
    pub session_id: rsi_agent_session_protocol::SessionId,
    /// Fixed durable Fact horizon for this read cycle.
    pub watermark: u64,
    /// Whether all Facts through the horizon have been reduced.
    pub complete: bool,
    /// Reported usage and the exact reduced cursor.
    pub summary: rsi_conversation::SessionMetrics,
}

/// One tree member's individually sampled Fact horizon and forward progress.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeMetricsMember {
    /// Exact member whose own Facts are counted.
    pub session_id: rsi_agent_session_protocol::SessionId,
    /// Absent until this member's forward scan starts.
    pub watermark: Option<u64>,
    /// Highest reduced Fact in this member.
    pub through_seq: u64,
    /// Whether the captured member cut is fully reduced.
    pub complete: bool,
}
/// A bounded explicit tree read, with no implicit simultaneous snapshot claim.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeMetricsRead {
    /// Root requested by the caller.
    pub session_id: rsi_agent_session_protocol::SessionId,
    /// Root control cursor when membership was captured.
    pub membership_control_seq: u64,
    /// False when the fixed roster excludes members beyond the first 256.
    pub membership_complete: bool,
    /// All included members are read through their individual cuts.
    pub complete: bool,
    /// Root first, then at most 255 lexical descendants.
    pub members: Vec<TreeMetricsMember>,
    /// Own usage from the included reduced prefixes, without inherited history.
    pub totals: rsi_conversation::UsageTotals,
}
impl TreeMetricsRead {
    /// Checks bounded unique membership, individual cuts and aggregate counters.
    pub fn validate(&self) -> Result<()> {
        self.totals
            .validate()
            .map_err(|error| SessionError::Invalid(error.into()))?;
        let invalid = self.members.is_empty()
            || self.members.len() > 256
            || self
                .members
                .first()
                .is_none_or(|member| member.session_id != self.session_id)
            || self.complete != self.members.iter().all(|member| member.complete)
            || self
                .members
                .iter()
                .map(|member| &member.session_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != self.members.len()
            || self.members.iter().any(|member| match member.watermark {
                Some(watermark) => {
                    member.through_seq > watermark
                        || member.complete != (member.through_seq == watermark)
                }
                None => member.through_seq != 0 || member.complete,
            });
        if invalid {
            return Err(SessionError::Invalid(
                "invalid tree metrics membership or watermarks".into(),
            ));
        }
        Ok(())
    }
}
impl MetricsRead {
    /// Validates the fixed horizon and progress relationship.
    pub fn validate(&self) -> Result<()> {
        self.current_model.validate()?;
        self.summary
            .validate()
            .map_err(|error| SessionError::Invalid(error.into()))?;
        if self.summary.through_seq > self.watermark
            || self.complete != (self.summary.through_seq == self.watermark)
        {
            return Err(SessionError::Invalid("metrics watermark mismatch".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod creation_tests {
    use super::*;

    #[test]
    fn creation_has_no_workspace_trust_field_and_rejects_the_old_shape() {
        let value = serde_json::json!({"workspace_id": "a".repeat(64), "session_id": "new-session", "agent_preset_id": null});
        let creation: CreateSession = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(creation).unwrap(), value);
        let mut old = value;
        old["workspace_trust"] = serde_json::json!("trusted");
        assert!(
            serde_json::from_value::<CreateSession>(old)
                .unwrap_err()
                .to_string()
                .contains("workspace_trust")
        );
    }
}

/// Caller-bound access to immutable product-protected Session data.
pub trait SessionProtection: fmt::Debug + Send + Sync + 'static {
    /// Immutable generation of the current visibility rules. Unversioned policies require a fresh directory read.
    fn catalog_generation(&self) -> Option<Arc<dyn Send + Sync>> {
        None
    }

    /// Returns a reading lease cancelled on grant revocation. Unknown scopes deny.
    fn view(
        &self,
        scope: &rsi_agent_session_protocol::SessionProtectionScope,
        origin: &rsi_api_protocol::CallOrigin,
    ) -> Result<tokio_util::sync::CancellationToken>;
}

/// Trusted nonserializable frozen Session admission; no wire adapter supplies it.
#[async_trait]
pub trait FrozenSessionOwner: fmt::Debug + Send + Sync + 'static {
    /// Retains the exact private generation and returns an internal control handle.
    async fn create_frozen(
        &self,
        header: SessionHeader,
        pin: rsi_agent_composition_protocol::AgentCompositionPin,
    ) -> Result<Arc<dyn SessionHandle>>;
}
/// Product-only admission capability, independent of the public Session domain.
#[derive(Debug)]
pub struct FrozenSessionOwnerContract;
impl rsi_meta_contract::LocalContract for FrozenSessionOwnerContract {
    const KEY: &'static str = "rsi.session.frozen-owner";
    type Service = dyn FrozenSessionOwner;
}
/// Optional product policy; ordinary Sessions do not depend on this supply.
#[derive(Debug)]
pub struct SessionProtectionContract;
impl rsi_meta_contract::LocalContract for SessionProtectionContract {
    const KEY: &'static str = "rsi.session.protection";
    type Service = dyn SessionProtection;
}

/// Optional product scope policy lookup. Unknown policy denies protected reads.
#[derive(Clone)]
pub struct SessionProtectionLookup(
    std::sync::Arc<dyn Fn() -> Option<std::sync::Arc<dyn SessionProtection>> + Send + Sync>,
);
impl std::fmt::Debug for SessionProtectionLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionProtectionLookup")
            .finish_non_exhaustive()
    }
}
impl SessionProtectionLookup {
    /// Binds a trusted process-local lookup without retaining a policy generation.
    pub fn new(
        lookup: impl Fn() -> Option<std::sync::Arc<dyn SessionProtection>> + Send + Sync + 'static,
    ) -> Self {
        Self(std::sync::Arc::new(lookup))
    }
}
impl SessionProtection for SessionProtectionLookup {
    fn catalog_generation(&self) -> Option<Arc<dyn Send + Sync>> {
        static ABSENT: std::sync::LazyLock<Arc<()>> = std::sync::LazyLock::new(Arc::default);
        if let Some(policy) = (self.0)() {
            return policy.catalog_generation();
        }
        Some(ABSENT.clone())
    }

    fn view(
        &self,
        scope: &rsi_agent_session_protocol::SessionProtectionScope,
        origin: &rsi_api_protocol::CallOrigin,
    ) -> Result<tokio_util::sync::CancellationToken> {
        (self.0)()
            .ok_or(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))?
            .view(scope, origin)
    }
}
