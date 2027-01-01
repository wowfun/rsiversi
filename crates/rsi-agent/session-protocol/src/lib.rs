//! Validated durable session identities, immutable headers, and append-only Facts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

pub use rsi_ai_protocol::json_escaped_str_len;
use rsi_ai_protocol::{
    AiCapability, ImageRequest, MAX_IMAGE_OUTPUTS, ModelRef, PreparedCallSnapshot,
};
use rsi_approval_protocol::{ApprovalDecision, ApprovalOutcome};
pub use rsi_execution_protocol::{ExecutionCoordinates, ExecutionLocation, ExecutionTargetId};
use rsi_media_protocol::MediaRef;
pub use rsi_meta_contract::write_bounded_compact_json;
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{ToolCall, ToolResult, ToolResultIdentity};
pub use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smol_str::SmolStr;
use std::borrow::Cow;
use std::fmt;
use std::num::{NonZeroU64, NonZeroUsize};
use thiserror::Error;

/// Maximum concurrent nonterminal Turns in one Session.
pub const MAXIMUM_LIVE_TURNS: usize = 256;

mod application_tools;
mod bounded_json;
use bounded_json::{BodyBudget, Encoded};
mod attribution;
pub use attribution::MessageAttribution;
mod step_input;
pub use step_input::{
    InputClaimRef, MAXIMUM_PREPARED_INPUT_BYTES, PreparedInput, PreparedInputMessage,
    PreparedInputRole, StepInputDecision,
};
mod feedback;
mod history;
mod permission;
pub use application_tools::{ApplicationToolBinding, ApplicationToolView};
pub use feedback::{
    FeedbackCategory, FeedbackDecision, FeedbackNote, FeedbackRating, MessageFeedback,
    MessageFeedbackChange, MessageFeedbackOutcome, SavedMessageFeedback,
};
use history::SessionOrigin;
pub use history::{AgentParent, ForkOrigin, ForkPoint, HistoryOrigin, MAXIMUM_FORK_HISTORY_DEPTH};
pub use permission::{
    ApprovalPromptPolicy, PermissionRule, PermissionScope, PermissionState, SessionPermission,
};
mod model_attempt;
mod queue;
pub use model_attempt::{
    MAXIMUM_MODEL_ATTEMPT_BYTES, MODEL_ATTEMPT_TERMINAL_RESERVE, ModelAttemptBuilder,
    ModelAttemptLog, ModelAttemptPrefix, ModelEventCursor, ModelLiveRecord, ModelPrefixDecoder,
    ModelStreamRecord, RequestedToolCall, ScheduledModelRetry,
};
pub use queue::*;
mod program;
pub use program::*;
mod compaction;
pub use compaction::{
    LanguageAttemptFact, LanguageAttemptStage, ManualCompactionEvent, PluginCheckpoint,
    PreparedManualCompaction,
};
mod structured;
pub use structured::*;
mod spawn_role;
pub use spawn_role::{SpawnRoleRecord, SpawnRoleReference, SpawnRoleSeed};
mod delegation;
pub use delegation::{
    DelegationPolicy, DelegationRole, MAXIMUM_DELEGATION_PERSONA_BYTES, MAXIMUM_DELEGATION_TOOLS,
};
mod continuation;
mod output_budget;
pub use output_budget::{ModelOutputBudget, OutputBudgetTable};
mod pricing;
pub use pricing::{PriceError, PriceQuote, PriceTable};
mod evidence;
pub use continuation::{ContinuationInput, ContinuationProvenance, ContinuationSource};
pub use evidence::{
    EvidenceContentCount, EvidenceContentKind, EvidencePart, EvidenceSection, EvidenceUnavailable,
    InlineEvidence, MAXIMUM_EVIDENCE_CONTENT_COUNT, MAXIMUM_REQUEST_EVIDENCE_BYTES,
    RequestEvidence,
};
mod contribution;
pub use compaction::{
    CompactionBuilder, CompactionPrior, CompactionSelection, CompactionSource, CompactionTrigger,
    ContextCompactionPlan, MAXIMUM_COMPACTION_PLAN_BYTES, ModelEventPurpose, ModelPurpose,
};
pub use contribution::{
    MAXIMUM_ASSEMBLED_PROMPT_BYTES, MAXIMUM_ASSEMBLED_PROMPT_SECTION_BYTES,
    MAXIMUM_STEP_INSTRUCTION_BYTES, StepInstruction, StepPrompt, ToolRejection,
    validate_step_instructions,
};
mod command;
pub use command::{
    AttachedCommandArguments, CommandArguments, CommandAttachment, CommandMessage,
    CommandMessageSource, CommandOutcome, CommandRevision, ComposerCommandInput,
    MAXIMUM_COMMAND_ARGUMENT_BYTES, MAXIMUM_COMMAND_INPUT_BYTES, MAXIMUM_COMMAND_INPUTS,
    MAXIMUM_SESSION_COMMANDS, SessionCommandDescriptor, SessionCommandInvocation,
    SessionCommandReceipt, SessionCommandsView,
};
mod domain;
mod workspace_review;
pub use workspace_review::{MAXIMUM_REVIEW_BYTES, WORKSPACE_REVIEW_DOMAIN, WorkspaceReviewRef};
mod generation;
pub use generation::GenerationSelection;
mod extension;
pub use extension::{
    EXTENSION_JOURNAL_DOMAIN, EXTENSION_JOURNAL_VERSION, EXTENSION_SEGMENT_TARGET_BYTES,
    ExtensionJournal, ExtensionSegment, MAXIMUM_EXTENSION_JOURNAL_BYTES,
};
pub mod auto_review;
mod plugin_records;
pub use plugin_records::{
    AppendPluginRecordsRequest, MAXIMUM_APPEND_PLUGIN_RECORDS, MAXIMUM_PLUGIN_CHECKPOINT_BYTES,
    MAXIMUM_PLUGIN_PRODUCERS, MAXIMUM_PLUGIN_RECORD_SEGMENTS, MAXIMUM_PLUGIN_SEGMENT_RECORDS,
    MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES, MAXIMUM_PRODUCER_PLUGIN_RECORDS,
    MAXIMUM_SESSION_PLUGIN_RECORD_BYTES, MAXIMUM_SINGLE_PLUGIN_RECORD_BYTES,
    PLUGIN_RECORD_SEGMENT_TARGET_BYTES, PLUGIN_RECORDS_DOMAIN, PLUGIN_RECORDS_VERSION,
    PackedPluginRecordSegment, PluginRecord, PluginRecordSegment, PluginRecordSegmentPage,
    PluginRecordSegmentRequest, PluginRecords, PluginRecordsAppendOutcome, PluginRecordsView,
    ProducerPluginRecords, decode_plugin_record_segment, pack_plugin_record_segments,
};
mod projection;
mod reference;
mod references;
pub use references::{DurableReference, MAXIMUM_RECORD_REFERENCES, ReferenceCollector};
mod resource;
pub use domain::{
    DomainFactSpan, DomainFactSpanBuilder, DomainIdentity, DomainMutationSource, DomainRevision,
    DomainSnapshot, DomainStateCommit, DomainStateUpdate, DomainStateValue, DomainStateView,
    MAXIMUM_DOMAIN_BASELINE_BYTES, MAXIMUM_DOMAIN_CONTROL_BYTES, MAXIMUM_DOMAIN_STATE_BYTES,
    MAXIMUM_SESSION_DOMAINS,
};
pub use projection::{
    MAXIMUM_PROJECTION_VALUE_BYTES, MAXIMUM_SESSION_PROJECTION_BYTES, MAXIMUM_SESSION_PROJECTIONS,
    ProjectionCursor, ProjectionEntry, ProjectionValue, SessionProjectionSnapshot,
};
pub use reference::{
    FrozenReference, MAXIMUM_MESSAGE_REFERENCES, MAXIMUM_REFERENCE_PAGE_BYTES,
    MAXIMUM_REFERENCE_PREVIEW_BYTES, MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_SCAN_FACTS,
    MAXIMUM_REFERENCE_SNAPSHOT_BYTES, MAXIMUM_REFERENCE_TEXT_BYTES, ReferenceBinding,
    ReferenceCapture, ReferenceContentKind, ReferenceMetadata, ReferenceOmission, ReferenceRecord,
    ReferenceSelection, ReferenceSnapshotEnvelope, ReferenceSnapshotRef, ReferenceSource,
    ReferenceSuffix, validate_reference_page_bounds,
};
pub use reference::{ReferenceReadRequest, ReferenceTextPage};
pub use resource::{
    MAXIMUM_RESOURCE_ENTRIES, MAXIMUM_RESOURCE_TEXT_BYTES, MAXIMUM_SESSION_RESOURCE_BYTES,
    SessionResourceDescriptor, SessionResourceRequest, SessionResourceResponse,
    SessionResourceValue, ValidatedResourceRequest, ValidatedResourceResponse,
};

/// Exact durable format accepted by this pre-release implementation.
pub const SESSION_FORMAT_VERSION: u32 = 57;
/// Maximum bytes in one session, turn, effect, profile, or error-code identity.
pub const MAXIMUM_AGENT_IDENTIFIER_BYTES: usize = 256;
/// Maximum bytes in one Agent preset directory-segment identity.
pub const MAXIMUM_AGENT_PRESET_ID_BYTES: usize = 255;
/// Maximum UTF-8 bytes in one user turn.
pub const MAXIMUM_TURN_TEXT_BYTES: usize = 1024 * 1024;
/// Maximum UTF-8 bytes in one frozen system instruction.
pub const MAXIMUM_SYSTEM_PROMPT_BYTES: usize = 128 * 1024;
/// Maximum UTF-8 bytes in one canonical workspace path.
pub const MAXIMUM_WORKSPACE_PATH_BYTES: usize = 16 * 1024;
/// Maximum compact encoded bytes in one immutable session header.
pub const MAXIMUM_SESSION_HEADER_BYTES: usize = 1024 * 1024;
/// Maximum UTF-8 bytes in one persisted safe diagnostic.
pub const MAXIMUM_AGENT_DIAGNOSTIC_BYTES: usize = 4 * 1024;
/// Maximum encoded bytes in one Fact, including one maximum Language event.
pub const MAXIMUM_SESSION_FACT_BYTES: usize = 36 * 1024 * 1024;
/// Maximum bytes in one opaque Context checkpoint cache entry.
pub const MAXIMUM_CONTEXT_CHECKPOINT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum Facts returned by one Store read.
pub const MAXIMUM_FACTS_PER_READ: usize = 512;
/// Maximum queued messages retained for one durable session.
pub const MAXIMUM_PENDING_AGENT_MESSAGES: usize = 64;
/// Maximum ordered content blocks retained by one Agent message.
pub const MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS: usize = 64;
/// Maximum canonical paths retained by one workspace-touch Fact.
pub const MAXIMUM_WORKSPACE_TOUCH_PATHS: usize = 64;
/// Maximum UTF-8 bytes in one Agent-to-Agent message.
pub const MAXIMUM_AGENT_MESSAGE_BYTES: usize = 64 * 1024;
/// Maximum child edges below one Agent-tree root.
pub const MAXIMUM_AGENT_TREE_DEPTH: usize = 8;
/// Maximum durable sessions retained by one Agent tree.
pub const MAXIMUM_DURABLE_AGENT_TREE_NODES: usize = 4_096;
/// Maximum simultaneously running Turns below one Agent-tree scheduler.
pub const MAXIMUM_RUNNING_AGENT_TREE_NODES: usize = 8;

macro_rules! string_identity {
    ($name:ident, $kind:literal) => {
        #[doc = concat!("Validated ", $kind, " identity.")]
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
        #[serde(transparent)]
        pub struct $name(
            #[cfg_attr(any(test, feature = "schema"), schemars(with = "String"))] SmolStr,
        );

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                Self::new(SmolStr::deserialize(deserializer)?).map_err(serde::de::Error::custom)
            }
        }

        impl $name {
            #[doc = concat!("Creates a validated ", $kind, " identity.")]
            pub fn new(value: impl Into<SmolStr>) -> Result<Self> {
                let value = value.into();
                validate_identifier($kind, &value)?;
                Ok(Self(value))
            }

            #[doc = concat!("Returns the exact ", $kind, " identity.")]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }
    };
}

string_identity!(SessionId, "session");
string_identity!(TurnId, "turn");
string_identity!(EffectId, "effect");
string_identity!(MessageId, "message");
string_identity!(QueueSlotId, "queue slot");
string_identity!(QueueOperationId, "queue operation");
string_identity!(ActivationId, "activation");
string_identity!(StepId, "step");
string_identity!(DomainRequestId, "domain request");
string_identity!(ContributionId, "contribution");
string_identity!(PluginProducerId, "plugin producer");

impl From<EffectId> for DomainRequestId {
    fn from(effect: EffectId) -> Self {
        Self(effect.0)
    }
}

impl From<DomainRequestId> for EffectId {
    fn from(request: DomainRequestId) -> Self {
        Self(request.0)
    }
}

/// Stable path from an Agent-tree root to one descendant.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct AgentPath(Vec<u16>);

impl<'de> Deserialize<'de> for AgentPath {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Self::new(Vec::<u16>::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl AgentPath {
    /// Conservative byte bound for this path's compact JSON number-array encoding.
    /// Reserves two brackets and each `u16` segment's decimal digits plus a comma.
    pub const MAXIMUM_JSON_BYTES: usize =
        2 + MAXIMUM_AGENT_TREE_DEPTH * (u16::MAX.ilog10() as usize + 2);

    /// Creates a root or bounded descendant path.
    pub fn new(segments: Vec<u16>) -> Result<Self> {
        if segments.len() > MAXIMUM_AGENT_TREE_DEPTH || segments.contains(&0) {
            return Err(SessionError::Invalid(format!(
                "Agent path must contain at most {MAXIMUM_AGENT_TREE_DEPTH} nonzero segments"
            )));
        }
        Ok(Self(segments))
    }

    /// Returns the root path.
    pub const fn root() -> Self {
        Self(Vec::new())
    }

    /// Returns the ordered child segments.
    pub fn segments(&self) -> &[u16] {
        &self.0
    }

    /// Returns the number of child edges below the root.
    pub fn depth(&self) -> usize {
        self.0.len()
    }
}

/// Requested completed-turn selection for one subagent fork.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ForkTurnSelection {
    /// Start without parent turns.
    None,
    /// Retain every available completed parent turn.
    All,
    /// Retain at most the newest positive number of completed turns.
    Last(#[cfg_attr(any(test, feature = "schema"), schemars(with = "u64"))] NonZeroU64),
}

impl ForkTurnSelection {
    fn validate_interval(&self, after: u64, terminal: u64, control: u64, turns: u64) -> Result<()> {
        let valid = if turns == 0 {
            after == 0 && terminal == 0 && control == 0
        } else {
            after < terminal && control != 0 && !matches!(self, Self::None)
        };
        if valid {
            Ok(())
        } else {
            Err(SessionError::Invalid(
                "inconsistent fork interval and terminal positions".into(),
            ))
        }
    }
}

/// Model-visible durable content in one accepted mailbox message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)] // Variant prose defines these transparent payload fields as one contract.
pub enum AgentMessageContent {
    /// Safe UTF-8 text.
    Text { text: String },
    /// Immutable imported image reference.
    Image {
        media: MediaRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presentation: Option<Box<rsi_media_protocol::ImagePresentation>>,
    },
    /// Immutable verbatim file; its reader owns the storage location.
    File { file: rsi_media_protocol::FileRef },
    /// Immutable human-selected conversation data, with no instruction authority.
    /// Boxed so text and image blocks do not reserve the full descriptor inline;
    /// the serialized reference remains an ordinary object.
    Reference { reference: Box<FrozenReference> },
}

/// Authority-neutral origin of one queued message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)] // Variant prose defines each source payload as one closed contract.
pub enum AgentMessageSource {
    /// Input emitted by an admitted Session command.
    Command { source: CommandMessageSource },
    /// Direct user input.
    Human {
        /// Original application identity and metadata, independent of native identity.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attribution: Option<MessageAttribution>,
    },
    /// Unattended direct application input.
    Application {
        /// Original application identity and metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attribution: Option<MessageAttribution>,
    },
    /// Kernel-authenticated automatic input; serialized provenance is not a live lease.
    Continuation { source: ContinuationSource },
    /// Another Agent activation.
    Agent { source_session_id: SessionId },
    /// Child-settlement notification.
    Completion {
        child_session_id: SessionId,
        activation_id: ActivationId,
        outcome: ActivationOutcome,
    },
}

/// Authority-neutral classification of an accepted message source.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AgentMessageSourceKind {
    /// Input emitted by an admitted Session command.
    Command,
    /// Direct user input.
    Human,
    /// Unattended direct application input.
    Application,
    /// Kernel-authenticated automatic input.
    Continuation,
    /// Another Agent activation.
    Agent,
    /// Child-settlement notification.
    Completion,
}

impl AgentMessageSource {
    /// A submission through a user or application Session handle.
    pub const fn is_direct(&self) -> bool {
        matches!(self, Self::Human { .. } | Self::Application { .. })
    }
    /// Classifies provenance without materializing its payload or granting authority.
    pub const fn kind(&self) -> AgentMessageSourceKind {
        match self {
            Self::Command { .. } => AgentMessageSourceKind::Command,
            Self::Human { .. } => AgentMessageSourceKind::Human,
            Self::Application { .. } => AgentMessageSourceKind::Application,
            Self::Continuation { .. } => AgentMessageSourceKind::Continuation,
            Self::Agent { .. } => AgentMessageSourceKind::Agent,
            Self::Completion { .. } => AgentMessageSourceKind::Completion,
        }
    }
}

/// Delivery horizon for one accepted message.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MessageTarget {
    /// Enter a newly claimed Turn.
    NextTurn,
    /// Enter the next model Step of an already-running Turn.
    NextStep,
}

/// Immutable caller intent, retained independently of later message promotion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MessageDelivery {
    /// Queue a waking next Turn.
    NextTurn,
    /// Hold for a next Step, even while idle.
    NextStep,
    /// Human input enters the current Turn when possible, otherwise the next.
    Steer,
}

impl From<MessageTarget> for MessageDelivery {
    fn from(target: MessageTarget) -> Self {
        match target {
            MessageTarget::NextTurn => Self::NextTurn,
            MessageTarget::NextStep => Self::NextStep,
        }
    }
}

impl MessageDelivery {
    /// Validates immutable intent against its initial resolved route.
    pub fn validate_route(
        self,
        message: &AgentMessage,
        target: MessageTarget,
        bound_turn_id: Option<&TurnId>,
    ) -> Result<()> {
        if matches!(message.source, AgentMessageSource::Continuation { .. })
            && self != Self::NextTurn
        {
            return Err(SessionError::Invalid(
                "continuation requires waking next-Turn delivery".into(),
            ));
        }
        match self {
            Self::NextTurn if target == MessageTarget::NextTurn && bound_turn_id.is_none() => {}
            Self::NextStep if target == MessageTarget::NextStep && bound_turn_id.is_none() => {}
            Self::Steer
                if (message.source.is_direct()
                    || matches!(
                        message.source,
                        AgentMessageSource::Command { .. } | AgentMessageSource::Agent { .. }
                    ))
                    && message.options == MessageOptions::default()
                    && (target == MessageTarget::NextStep) == bound_turn_id.is_some() => {}
            _ => {
                return Err(SessionError::Invalid(
                    "message delivery intent disagrees with its accepted route".into(),
                ));
            }
        }
        if target == MessageTarget::NextStep && message.options != MessageOptions::default() {
            return Err(SessionError::Invalid(
                "NextStep messages cannot carry new-Turn options".into(),
            ));
        }
        Ok(())
    }
}

/// Optional execution controls which can only enter a newly claimed Turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MessageOptions {
    /// Optional exact invocation route.
    pub model: Option<ModelRef>,
    /// Explicit effort requires an explicit model override.
    pub reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    /// Optional sandbox override.
    pub sandbox: Option<SandboxMode>,
}

/// One validated message retained by the Agent control plane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AgentMessage {
    /// Caller-preallocated durable identity.
    pub message_id: MessageId,
    /// Authority-neutral source classification.
    pub source: AgentMessageSource,
    /// Nonempty ordered mixed content.
    pub content: Vec<AgentMessageContent>,
    /// Invocation controls applied only on a new Turn.
    pub options: MessageOptions,
}

impl AgentMessage {
    /// Counts compact JSON bytes without allocating an encoded copy of the message.
    pub fn encoded_len(&self) -> Result<usize> {
        compact_json_len(self)
    }

    /// Projects this message's identity and provenance into its model-visible input Fact.
    pub fn claimed_source(&self) -> InputMessageSource {
        Self::claim_source(self.message_id.clone(), self.source.clone())
    }

    /// Moves the original provenance and content into a claimed input without cloning either.
    pub fn into_claimed_parts(self) -> (InputMessageSource, Vec<AgentMessageContent>) {
        (
            Self::claim_source(self.message_id, self.source),
            self.content,
        )
    }

    fn claim_source(message_id: MessageId, source: AgentMessageSource) -> InputMessageSource {
        match source {
            AgentMessageSource::Command { source } => {
                InputMessageSource::Command { message_id, source }
            }
            AgentMessageSource::Continuation { source } => {
                InputMessageSource::Continuation { message_id, source }
            }
            AgentMessageSource::Human { attribution } => InputMessageSource::Human {
                message_id,
                attribution,
            },
            AgentMessageSource::Application { attribution } => InputMessageSource::Application {
                message_id,
                attribution,
            },
            AgentMessageSource::Agent { source_session_id } => InputMessageSource::Agent {
                message_id,
                source_session_id,
            },
            AgentMessageSource::Completion {
                child_session_id,
                activation_id,
                outcome,
            } => InputMessageSource::Completion {
                message_id,
                child_session_id,
                activation_id,
                outcome,
            },
        }
    }

    /// Revalidates content, route, and byte bounds at admission.
    pub fn validate(&self) -> Result<()> {
        if let AgentMessageSource::Human {
            attribution: Some(attribution),
        }
        | AgentMessageSource::Application {
            attribution: Some(attribution),
        } = &self.source
        {
            attribution.validate()?;
        }
        if let AgentMessageSource::Command { source } = &self.source
            && (!source.matches_message_id(&self.message_id)?
                || self.options != MessageOptions::default())
        {
            return Err(SessionError::Invalid(
                "command input requires its exact identity and no overrides".into(),
            ));
        }
        if let AgentMessageSource::Continuation { source } = &self.source {
            source.validate()?;
            let [AgentMessageContent::Text { text }] = self.content.as_slice() else {
                return Err(SessionError::Invalid(
                    "continuation must contain one frozen text block".into(),
                ));
            };
            source.validate_text(text)?;
            if self.options != MessageOptions::default() {
                return Err(SessionError::Invalid(
                    "continuation input changed its frozen payload or options".into(),
                ));
            }
        }
        if !matches!(self.source, AgentMessageSource::Human { .. })
            && self
                .content
                .iter()
                .any(|content| matches!(content, AgentMessageContent::Reference { .. }))
        {
            return Err(SessionError::Invalid(
                "only direct human messages may contain frozen references".into(),
            ));
        }
        let text_limit = if self.source.is_direct() {
            MAXIMUM_TURN_TEXT_BYTES
        } else {
            MAXIMUM_AGENT_MESSAGE_BYTES
        };
        validate_message_content(&self.content, text_limit)?;
        if let AgentMessageSource::Completion {
            child_session_id,
            activation_id,
            outcome,
        } = &self.source
        {
            if let ActivationOutcome::Completed {
                result: Some(result),
            } = outcome
            {
                result.validate()?;
                if &result.child_session_id != child_session_id
                    || &result.activation_id != activation_id
                {
                    return Err(SessionError::Invalid(
                        "Completion result identity mismatch".into(),
                    ));
                }
            }
            bounded_compact_json_len(self, MAXIMUM_COMPLETION_MESSAGE_BYTES).map_err(|_| {
                SessionError::Invalid("encoded Completion exceeds its reservation".into())
            })?;
        }
        validate_effort_override(
            self.options.model.as_ref(),
            self.options.reasoning_effort.as_ref(),
        )
    }
}

fn validate_message_content(content: &[AgentMessageContent], text_limit: usize) -> Result<()> {
    validate_input_content(content, text_limit, false)
}

fn validate_input_content(
    content: &[AgentMessageContent],
    text_limit: usize,
    allow_empty: bool,
) -> Result<()> {
    if (!allow_empty && content.is_empty()) || content.len() > MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS
    {
        return Err(SessionError::Invalid(format!(
            "Agent message must contain {}..={MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS} content blocks",
            usize::from(!allow_empty),
        )));
    }
    let mut text_bytes = 0_usize;
    let mut reference_count = 0_usize;
    for block in content {
        match block {
            AgentMessageContent::Text { text } => {
                validate_safe_text("Agent message text", text, text_limit, allow_empty)?;
                text_bytes = text_bytes.checked_add(text.len()).ok_or_else(|| {
                    SessionError::Invalid("Agent message text size overflowed".into())
                })?;
            }
            AgentMessageContent::File { .. } | AgentMessageContent::Image { .. } => {}
            AgentMessageContent::Reference { reference } => {
                reference.validate()?;
                reference_count += 1;
                text_bytes = text_bytes
                    .checked_add(reference.preview.len())
                    .ok_or_else(|| {
                        SessionError::Invalid("reference preview size overflowed".into())
                    })?;
            }
        }
    }
    if reference_count > MAXIMUM_MESSAGE_REFERENCES {
        return Err(SessionError::Invalid(
            "at most four references enter one message".into(),
        ));
    }
    if text_bytes > text_limit {
        return Err(SessionError::TooLarge {
            kind: "Agent message text",
            maximum: text_limit,
            actual: text_bytes,
        });
    }
    Ok(())
}

/// Durable reason an accepted mailbox message will never be claimed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MessageDiscardReason {
    /// Human input was replaced or converted by an atomic queue mutation.
    Replaced,
    /// Caller cancelled the message before claim.
    Cancelled,
    /// Ordinary waking input took priority over pending automatic input.
    Superseded,
    /// No matching live authorization or current domain revision remained.
    ContinuationDisarmed,
}

/// Model-visible durable source of one entered input message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)] // Variant prose defines each source payload as one closed contract.
pub enum InputMessageSource {
    /// Text emitted by an admitted command, retaining the original invocation.
    Command {
        message_id: MessageId,
        source: CommandMessageSource,
    },
    /// Direct user input.
    Human {
        message_id: MessageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attribution: Option<MessageAttribution>,
    },
    /// Unattended direct application input.
    Application {
        message_id: MessageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attribution: Option<MessageAttribution>,
    },
    /// Automatic input admitted through a live continuation lease.
    Continuation {
        message_id: MessageId,
        source: ContinuationSource,
    },
    /// Input sent by another Agent session.
    Agent {
        message_id: MessageId,
        source_session_id: SessionId,
    },
    /// Child-activation completion notice.
    Completion {
        message_id: MessageId,
        child_session_id: SessionId,
        activation_id: ActivationId,
        outcome: ActivationOutcome,
    },
    /// Initial or refreshed Agent instruction text.
    AgentInstructions {
        source: String,
        sha256: String,
        replacement: bool,
        tombstone: bool,
    },
    /// Complete selected skill catalog replacement.
    SkillCatalog { sha256: String },
    /// Direct user invocation of one selected skill.
    UserSkillInvocation { name: String, source: String },
    /// Native request-time User snapshot, entered through ordinary input preparation.
    RuntimeContext,
    /// Actual text entered by a pinned context contribution before external execution.
    PluginContext {
        /// Stable contribution provenance, not an authorization credential.
        contribution_id: ContributionId,
        /// Original tool message, when this input consumes a retained result.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool: Option<ToolContextOrigin>,
    },
}

/// Source coordinates of one message retained in an original `ToolResult`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ToolContextOrigin {
    /// Original Session, including on independently forked histories.
    pub session: SessionId,
    /// Exact settled Tool effect.
    pub effect: EffectId,
    /// Zero-based ordinal in the Tool result.
    pub ordinal: u16,
    /// Message identity supplied by the tool hook.
    pub message_id: String,
    /// Original plugin attribution, independent of native authority.
    pub source: serde_json::Value,
}

/// Producer for deferred context supplied by tool execution.
pub const TOOL_CONTEXT_PRODUCER: &str = "rsi.tools.context";

/// A deferred tool message and its durable position within the originating result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SettledToolContext {
    /// Originating Session, including across a fork boundary.
    pub session: SessionId,
    /// Settled tool invocation.
    pub effect: EffectId,
    /// Index within the result.
    pub ordinal: u16,
    /// Original identity, metadata and ordered text blocks.
    pub message: rsi_tools_protocol::ToolContextMessage,
}
impl SettledToolContext {
    /// Claims settled Tool messages under the Step that will prepare them.
    pub fn claim(messages: Vec<Self>, turn: &TurnId, step: &StepId) -> Option<SessionFactBody> {
        (!messages.is_empty()).then(|| SessionFactBody::ToolContextsClaimed {
            turn_id: turn.clone(),
            step_id: step.clone(),
            messages,
        })
    }

    /// Attribution used by a single entered input.
    pub fn origin(&self) -> ToolContextOrigin {
        ToolContextOrigin {
            session: self.session.clone(),
            effect: self.effect.clone(),
            ordinal: self.ordinal,
            message_id: self.message.id.clone(),
            source: self.message.source.clone(),
        }
    }
    /// Model-visible blocks in their original order.
    pub fn content(&self) -> Vec<AgentMessageContent> {
        self.message
            .text
            .iter()
            .map(|text| AgentMessageContent::Text { text: text.clone() })
            .collect()
    }
}
/// Maximum messages in one captured tool inbox.
pub const MAXIMUM_TOOL_CONTEXT_MESSAGES: usize = 4096;
/// Maximum encoded message bytes in one captured tool inbox.
pub const MAXIMUM_TOOL_CONTEXT_BYTES: usize = 16 * 1024 * 1024;

impl InputMessageSource {
    /// Model role of an unchanged input from this source.
    #[must_use]
    pub const fn input_role(&self) -> PreparedInputRole {
        match self {
            Self::AgentInstructions { .. }
            | Self::SkillCatalog { .. }
            | Self::PluginContext { tool: None, .. } => PreparedInputRole::Developer,
            _ => PreparedInputRole::User,
        }
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Command { message_id, source } => {
                if !source.matches_message_id(message_id)? {
                    return Err(SessionError::Invalid(
                        "command input identity mismatch".into(),
                    ));
                }
                Ok(())
            }
            Self::Continuation { source, .. } => source.validate(),
            Self::AgentInstructions { source, sha256, .. } => {
                validate_safe_text("input source", source, MAXIMUM_WORKSPACE_PATH_BYTES, false)?;
                validate_sha256("instruction digest", sha256)
            }
            Self::UserSkillInvocation { name, source } => {
                validate_identifier("skill name", name)?;
                validate_safe_text("input source", source, MAXIMUM_WORKSPACE_PATH_BYTES, false)
            }
            Self::SkillCatalog { sha256 } => validate_sha256("skill catalog digest", sha256),
            Self::PluginContext {
                contribution_id,
                tool: Some(origin),
            } => {
                if contribution_id.as_str() != TOOL_CONTEXT_PRODUCER || origin.ordinal >= 64 {
                    return Err(SessionError::Invalid(
                        "invalid tool context provenance".into(),
                    ));
                }
                rsi_tools_protocol::ToolContextMessage::validate_source(
                    &origin.message_id,
                    &origin.source,
                )
                .map_err(|error| SessionError::Invalid(error.to_string()))
            }
            Self::Human {
                attribution: Some(attribution),
                ..
            }
            | Self::Application {
                attribution: Some(attribution),
                ..
            } => attribution.validate(),
            Self::Human {
                attribution: None, ..
            }
            | Self::Application {
                attribution: None, ..
            }
            | Self::Agent { .. }
            | Self::Completion { .. }
            | Self::PluginContext { .. }
            | Self::RuntimeContext => Ok(()),
        }
    }
}

/// Terminal result of one model Step within a Turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)] // Variant prose defines each outcome payload.
pub enum StepOutcome {
    /// The Step produced a complete model result or tool request.
    Completed,
    /// The model exhausted its requested output token allowance.
    MaxTokens,
    /// The Step stopped because its Turn ended.
    Stopped { reason: String },
}

impl StepOutcome {
    fn validate(&self) -> Result<()> {
        match self {
            Self::Completed | Self::MaxTokens => Ok(()),
            Self::Stopped { reason } => validate_safe_diagnostic("Step stop reason", reason),
        }
    }
}

/// Final state of one complete Agent activation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)] // Variant prose defines each closed outcome payload.
pub enum ActivationOutcome {
    /// The activation and every descendant settled successfully.
    Completed { result: Option<AgentResultRef> },
    /// A bounded failure ended the activation.
    Failed { code: String, message: String },
    /// Explicit close-tree cancellation ended the activation.
    Cancelled,
}

/// Winning cause which resumed one parked wait.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WaitResumeCause {
    /// The synchronous human interaction settled and execution admission returned.
    HumanAnswer,
    /// A mailbox message became visible.
    Message,
    /// A child completion became visible.
    Completion,
    /// The requested wait deadline elapsed.
    Timeout,
    /// The current Turn was durably cancelled.
    Cancel,
}

/// Scheduling reason for a durable activation park.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    /// Bounded Agent progress wait; execution elapsed time continues.
    Agent,
    /// Human question or approval; elapsed execution time is paused.
    HumanInteraction,
}

/// Append-only non-Fact Agent control transition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)] // Transition-level prose is the authoritative field contract.
pub enum AgentControlRecordBody {
    /// Host-selected canonical local workspace for subsequent model steps and tools.
    WorkingDirectoryChanged { cwd: String },
    /// A version-checked operator judgment on a Session-owned assistant answer.
    MessageFeedbackChanged {
        /// Target, observed predecessor and desired value.
        change: MessageFeedbackChange,
    },
    /// Suspend pending inbox activation without removing or retargeting messages.
    InboxPaused,
    /// Restore pending inbox activation after an explicit waking operation.
    InboxResumed,
    /// Explicit compare-and-set wake and its durable result in one Control.
    QueueResumeRecorded { receipt: QueueResumeReceipt },
    /// One complete domain mutation request, including its durable receipt identity.
    DomainStateCommitted { commit: DomainStateCommit },
    /// Kernel-owned correlation committed with one terminal Fact. This record is
    /// the final control in that Session append and defines its control horizon.
    TurnBoundaryRecorded {
        turn_id: TurnId,
        terminal_fact_seq: u64,
    },
    /// A bounded message entered the durable mailbox.
    MessageAccepted {
        message: AgentMessage,
        delivery: MessageDelivery,
        bound_turn_id: Option<TurnId>,
        /// Durable Agent-tree root used by fair ready selection.
        root_session_id: SessionId,
        target: MessageTarget,
        wake_required: bool,
    },
    /// A pending Human predecessor was retired immediately before its successor acceptance.
    MessageSuccessor {
        predecessor_id: MessageId,
        successor_id: MessageId,
        slot: QueueSlot,
    },
    /// Compact durable result for an admitted queue operation.
    QueueMutationRecorded { receipt: QueueMutationReceipt },
    /// One message entered an exact activation/turn/step Fact boundary.
    MessageClaimed {
        message_id: MessageId,
        activation_id: ActivationId,
        turn_id: TurnId,
        step_id: StepId,
        claimed_fact_seq: u64,
    },
    /// A pending next-Step completion or bound human steer became waking next-Turn input.
    MessagePromoted {
        message_id: MessageId,
        target: MessageTarget,
        bound_turn_id: Option<TurnId>,
    },
    /// An accepted message was durably discarded before claim.
    MessageDiscarded {
        message_id: MessageId,
        reason: MessageDiscardReason,
    },
    /// One activation acquired its first waking message.
    ActivationStarted {
        activation_id: ActivationId,
        root_session_id: SessionId,
        parent_session_id: Option<SessionId>,
        path: AgentPath,
    },
    /// An activation has no active Turn but still owns descendants.
    ActivationWaitingForDescendants { activation_id: ActivationId },
    /// One activation truly settled after all descendants.
    ActivationSettled {
        activation_id: ActivationId,
        outcome: ActivationOutcome,
    },
    /// A wait Tool parked its executor lane.
    WaitParked {
        activation_id: ActivationId,
        turn_id: TurnId,
        step_id: StepId,
        kind: WaitKind,
        deadline_ms: Option<u64>,
    },
    /// Exactly one contender resumed a parked wait.
    WaitResumed {
        activation_id: ActivationId,
        turn_id: TurnId,
        step_id: StepId,
        cause: WaitResumeCause,
    },
    /// Parent mailbox capacity is reserved for an eventual child completion.
    CompletionReserved {
        activation_id: ActivationId,
        parent_session_id: SessionId,
        maximum_bytes: u64,
    },
}

std::thread_local! {
    static INDEXED_BODY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// Admission remains local to the two closed record types. Never run a
// caller-supplied closure or a user-supplied decoder in this scope.
fn decode_indexed_body<'a, T: Deserialize<'a>>(body: &'a [u8]) -> serde_json::Result<T> {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            INDEXED_BODY.with(|flag| flag.set(self.0));
        }
    }
    let previous = INDEXED_BODY.with(|flag| flag.replace(true));
    let _reset = Reset(previous);
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Serialization);
    serde_json::from_slice(body)
}

fn decoding_indexed_body() -> bool {
    INDEXED_BODY.with(std::cell::Cell::get)
}

impl AgentControlRecordBody {
    /// Decode a previously admitted control body after the Store checks
    /// its frame and index. Ordinary input must use normal deserialization.
    pub fn from_indexed_json(body: &[u8]) -> serde_json::Result<Self> {
        decode_indexed_body(body)
    }

    /// Promote one pending item without retaining its old Turn binding.
    pub fn promoted(message_id: MessageId) -> Self {
        Self::MessagePromoted {
            message_id,
            target: MessageTarget::NextTurn,
            bound_turn_id: None,
        }
    }

    /// Replays the only Control transitions that affect inbox suspension.
    pub fn inbox_suspension(&self) -> Option<bool> {
        match self {
            Self::InboxPaused => Some(true),
            Self::InboxResumed => Some(false),
            Self::QueueResumeRecorded { receipt } if receipt.resumed() => Some(false),
            _ => None,
        }
    }

    /// Both queue edits and inbox resumes share the operation index.
    pub fn queue_operation_id(&self) -> Option<&QueueOperationId> {
        match self {
            Self::QueueMutationRecorded { receipt } => Some(&receipt.operation_id),
            Self::QueueResumeRecorded { receipt } => Some(&receipt.operation_id),
            _ => None,
        }
    }

    /// Revalidates bounded values independent of Store state.
    #[allow(clippy::too_many_lines)] // One closed control enum validates each owning payload at this boundary.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::MessageSuccessor {
                predecessor_id,
                successor_id,
                slot,
            } => {
                if predecessor_id == successor_id {
                    return Err(SessionError::Invalid(
                        "queue successor repeats its predecessor identity".into(),
                    ));
                }
                slot.validate(u64::MAX)
            }
            Self::QueueMutationRecorded { receipt } => receipt.validate(),
            Self::TurnBoundaryRecorded {
                terminal_fact_seq, ..
            } => {
                if *terminal_fact_seq == 0 {
                    return Err(SessionError::Invalid(
                        "terminal boundary requires a nonzero Fact sequence".into(),
                    ));
                }
                Ok(())
            }
            Self::MessageAccepted {
                message,
                delivery,
                bound_turn_id,
                root_session_id: _,
                target,
                wake_required,
            } => {
                message.validate()?;
                delivery.validate_route(message, *target, bound_turn_id.as_ref())?;
                if *wake_required != (*target == MessageTarget::NextTurn) {
                    return Err(SessionError::Invalid(
                        "message wake requirement disagrees with its delivery target".into(),
                    ));
                }
                Ok(())
            }
            Self::MessageClaimed {
                claimed_fact_seq, ..
            } if *claimed_fact_seq == 0 => Err(SessionError::Invalid(
                "message claim must reference a nonzero Fact sequence".into(),
            )),
            Self::ActivationStarted {
                root_session_id,
                parent_session_id,
                path,
                ..
            } => {
                if path.depth() == 0 && parent_session_id.is_some()
                    || path.depth() > 0 && parent_session_id.is_none()
                {
                    return Err(SessionError::Invalid(
                        "Agent path and parent session relationship disagree".into(),
                    ));
                }
                let _ = root_session_id;
                Ok(())
            }
            Self::ActivationSettled {
                outcome: ActivationOutcome::Failed { code, message },
                ..
            } => {
                validate_identifier("activation failure code", code)?;
                validate_safe_diagnostic("activation failure message", message)
            }
            Self::ActivationSettled {
                activation_id,
                outcome:
                    ActivationOutcome::Completed {
                        result: Some(result),
                    },
            } => {
                result.validate()?;
                if &result.activation_id != activation_id {
                    return Err(SessionError::Invalid(
                        "activation result identity mismatch".into(),
                    ));
                }
                Ok(())
            }
            Self::WaitParked {
                kind, deadline_ms, ..
            } => match (kind, deadline_ms) {
                (WaitKind::Agent, Some(deadline)) if *deadline > 0 => Ok(()),
                (WaitKind::HumanInteraction, None) => Ok(()),
                _ => Err(SessionError::Invalid(
                    "parked wait deadline disagrees with its kind".into(),
                )),
            },
            Self::CompletionReserved { maximum_bytes, .. }
                if *maximum_bytes == 0
                    || *maximum_bytes
                        > u64::try_from(MAXIMUM_AGENT_MESSAGE_BYTES).unwrap_or(u64::MAX) =>
            {
                Err(SessionError::Invalid(format!(
                    "completion reservation must be within 1..={MAXIMUM_AGENT_MESSAGE_BYTES} bytes"
                )))
            }
            Self::WorkingDirectoryChanged { cwd } => validate_canonical_path(cwd),
            Self::MessagePromoted {
                target,
                bound_turn_id,
                ..
            } if *target != MessageTarget::NextTurn || bound_turn_id.is_some() => Err(
                SessionError::Invalid("promotion must target the next Turn".into()),
            ),
            Self::MessageFeedbackChanged { .. }
            | Self::InboxPaused
            | Self::InboxResumed
            | Self::QueueResumeRecorded { .. }
            | Self::MessageClaimed { .. }
            | Self::DomainStateCommitted { .. }
            | Self::MessagePromoted { .. }
            | Self::MessageDiscarded { .. }
            | Self::ActivationWaitingForDescendants { .. }
            | Self::ActivationSettled { .. }
            | Self::WaitResumed { .. }
            | Self::CompletionReserved { .. } => Ok(()),
        }
    }
}

/// One sequenced durable Agent-control record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AgentControlRecord {
    seq: u64,
    timestamp_ms: u64,
    #[serde(flatten)]
    body: AgentControlRecordBody,
    #[serde(skip)]
    encoded: Encoded,
}

impl<'de> Deserialize<'de> for AgentControlRecord {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct WireRecord {
            seq: u64,
            timestamp_ms: u64,
            #[serde(flatten)]
            body: AgentControlRecordBody,
        }
        let wire = WireRecord::deserialize(deserializer)?;
        Self::new(wire.seq, wire.timestamp_ms, wire.body).map_err(serde::de::Error::custom)
    }
}

impl AgentControlRecord {
    /// Creates one bounded record.
    pub fn new(seq: u64, timestamp_ms: u64, body: AgentControlRecordBody) -> Result<Self> {
        Self::admit(seq, timestamp_ms, body, None)
    }

    /// Reconstructs a control after the Store checked its exact compact length
    /// against its index and outer frame. Semantic checks still apply.
    pub fn from_durable_parts(
        seq: u64,
        timestamp_ms: u64,
        body: AgentControlRecordBody,
        encoded_len: usize,
    ) -> Result<Self> {
        Self::admit(seq, timestamp_ms, body, Some(encoded_len))
    }

    fn admit(
        seq: u64,
        timestamp_ms: u64,
        mut body: AgentControlRecordBody,
        indexed: Option<usize>,
    ) -> Result<Self> {
        if seq == 0 || timestamp_ms == 0 {
            return Err(SessionError::Invalid(
                "control sequence and timestamp must be nonzero".into(),
            ));
        }
        body.validate()?;
        if let AgentControlRecordBody::ActivationSettled {
            outcome: ActivationOutcome::Failed { code, message },
            ..
        } = &mut body
        {
            rsi_ai_protocol::scrub_diagnostic(code, message);
        }
        if matches!(&body, AgentControlRecordBody::QueueMutationRecorded { receipt } if receipt.control_seq != seq)
            || matches!(&body, AgentControlRecordBody::QueueResumeRecorded { receipt } if receipt.control_seq != seq)
            || matches!(&body, AgentControlRecordBody::MessageSuccessor { slot, .. } if slot.control_seq >= seq)
        {
            return Err(SessionError::Invalid(
                "queue control boundary disagrees with its record".into(),
            ));
        }
        let maximum = if matches!(body, AgentControlRecordBody::DomainStateCommitted { .. }) {
            MAXIMUM_DOMAIN_CONTROL_BYTES
        } else {
            MAXIMUM_SESSION_FACT_BYTES
        };
        let encoded = match indexed {
            Some(len) => {
                Encoded::check_length("Agent control record", len, maximum)?;
                Encoded { len, body: None }
            }
            None => Encoded::new(
                &body,
                seq,
                timestamp_ms,
                "Agent control record",
                maximum,
                None,
            )?,
        };
        Ok(Self {
            seq,
            timestamp_ms,
            body,
            encoded,
        })
    }

    /// Shared compact body for an append, or no retained bytes for indexed replay.
    pub fn encoded_body(&self) -> Option<&[u8]> {
        self.encoded.body.as_deref()
    }

    /// Returns the per-session control sequence.
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// Returns the creation timestamp in Unix milliseconds.
    pub const fn timestamp_ms(&self) -> u64 {
        self.timestamp_ms
    }

    /// Returns the validated control body.
    pub const fn body(&self) -> &AgentControlRecordBody {
        &self.body
    }

    /// Transfers the validated control body without cloning its payloads.
    pub fn into_body(self) -> AgentControlRecordBody {
        self.body
    }

    /// Returns exact compact JSON bytes counted at construction.
    pub const fn encoded_len(&self) -> usize {
        self.encoded.len
    }
}

/// Validated durable Agent preset identity.
///
/// The lowercase alphanumeric-and-dash grammar is safe to use as one preset
/// directory segment. Filesystem resolution must still remain beneath the
/// preset provider's separately validated root.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct AgentPresetId(
    #[cfg_attr(any(test, feature = "schema"), schemars(with = "String"))] SmolStr,
);

impl<'de> Deserialize<'de> for AgentPresetId {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = SmolStr::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl AgentPresetId {
    /// Creates one bounded preset identity matching `[a-z0-9][a-z0-9-]*`.
    pub fn new(value: impl Into<SmolStr>) -> Result<Self> {
        let value = value.into();
        let mut bytes = value.bytes();
        let valid_first = bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if value.len() > MAXIMUM_AGENT_PRESET_ID_BYTES
            || !valid_first
            || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(SessionError::Invalid(
                "Agent preset identity must match [a-z0-9][a-z0-9-]* within the identifier bound"
                    .into(),
            ));
        }
        Ok(Self(value))
    }

    /// Returns the exact durable preset identity.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentPresetId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for AgentPresetId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(untagged)]
enum FrozenFilePolicy {
    Sandbox(SandboxMode),
    Preset(SessionPermission),
}

impl FrozenFilePolicy {
    const fn mode(&self) -> SandboxMode {
        match self {
            Self::Sandbox(mode) => *mode,
            Self::Preset(permission) => permission.sandbox,
        }
    }
}

/// Immutable redacted settings captured when one session becomes durable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FrozenAgentSettings {
    #[cfg_attr(any(test, feature = "schema"), schemars(with = "String"))]
    settings_id: SmolStr,
    system_prompt: std::sync::Arc<str>,
    default_model: ModelRef,
    default_reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
    sandbox: FrozenFilePolicy,
    require_approval: bool,

    pricing: PriceTable,
    output_budgets: OutputBudgetTable,
}

impl<'de> Deserialize<'de> for FrozenAgentSettings {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireSettings {
            settings_id: SmolStr,
            system_prompt: std::sync::Arc<str>,
            default_model: ModelRef,
            default_reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
            sandbox: FrozenFilePolicy,
            require_approval: bool,

            #[serde(default)]
            pricing: PriceTable,
            #[serde(default)]
            output_budgets: OutputBudgetTable,
        }

        let wire = WireSettings::deserialize(deserializer)?;
        let settings = Self {
            settings_id: wire.settings_id,
            system_prompt: wire.system_prompt,
            default_model: wire.default_model,
            default_reasoning_effort: wire.default_reasoning_effort,
            sandbox: wire.sandbox,
            require_approval: wire.require_approval,
            pricing: wire.pricing,
            output_budgets: wire.output_budgets,
        };
        Self::validate_metadata(&settings.settings_id, &settings.system_prompt)
            .map_err(serde::de::Error::custom)?;
        if let Some(permission) = settings.permission() {
            permission.validate().map_err(serde::de::Error::custom)?;
        }
        Ok(settings)
    }
}

impl FrozenAgentSettings {
    /// Creates bounded immutable Agent settings without resolved secrets.
    pub fn new(
        settings_id: impl Into<String>,
        system_prompt: impl Into<std::sync::Arc<str>>,
        default_model: ModelRef,
        sandbox: SandboxMode,
        require_approval: bool,
    ) -> Result<Self> {
        let settings = Self {
            settings_id: SmolStr::from(settings_id.into()),
            system_prompt: system_prompt.into(),
            default_model,
            default_reasoning_effort: None,
            pricing: PriceTable::default(),
            output_budgets: OutputBudgetTable::default(),
            sandbox: FrozenFilePolicy::Sandbox(sandbox),
            require_approval,
        };
        Self::validate_metadata(&settings.settings_id, &settings.system_prompt)?;
        Ok(settings)
    }

    /// Validates settings identity and prompt without inventing a model route.
    /// Configuration owners may use this before selection; durable settings still
    /// require an explicit model through the constructor or deserializer.
    pub fn validate_metadata(settings_id: &str, system_prompt: &str) -> Result<()> {
        validate_identifier("Agent settings", settings_id)?;
        validate_safe_text(
            "system prompt",
            system_prompt,
            MAXIMUM_SYSTEM_PROMPT_BYTES,
            true,
        )?;
        Ok(())
    }

    /// Returns the exact Agent-settings identity.
    pub fn settings_id(&self) -> &str {
        &self.settings_id
    }

    /// Returns the frozen system instruction.
    pub fn system_prompt(&self) -> &str {
        &self.system_prompt
    }

    /// Returns the creation-time exact default route.
    pub const fn default_model(&self) -> &ModelRef {
        &self.default_model
    }

    /// Returns the creation-time requested effort; absent means provider default.
    pub fn default_reasoning_effort(&self) -> Option<&rsi_ai_protocol::ReasoningEffortId> {
        self.default_reasoning_effort.as_ref()
    }

    /// Configured prices captured for this Session's lifetime.
    pub fn pricing(&self) -> &PriceTable {
        &self.pricing
    }

    /// Captures a validated price table without changing existing routing policy.
    #[must_use]
    pub fn with_pricing(mut self, pricing: PriceTable) -> Self {
        self.pricing = pricing;
        self
    }

    /// Immutable exact-route request output policy.
    pub fn output_budgets(&self) -> &OutputBudgetTable {
        &self.output_budgets
    }

    /// Captures validated request output policy.
    #[must_use]
    pub fn with_output_budgets(mut self, table: OutputBudgetTable) -> Self {
        self.output_budgets = table;
        self
    }

    /// Inherits the parent policy with the selected route and effort.
    #[must_use]
    pub fn with_model_selection(&self, selection: ModelSelection) -> Self {
        Self {
            settings_id: self.settings_id.clone(),
            system_prompt: self.system_prompt.clone(),
            default_model: selection.model,
            default_reasoning_effort: selection.reasoning_effort,
            sandbox: self.sandbox.clone(),
            require_approval: self.require_approval,
            pricing: self.pricing.clone(),
            output_budgets: self.output_budgets.clone(),
        }
    }

    /// Returns the creation-time sandbox default.
    pub const fn sandbox(&self) -> SandboxMode {
        self.sandbox.mode()
    }

    /// Selected Host preset frozen when this Session was created.
    pub const fn permission(&self) -> Option<&SessionPermission> {
        match &self.sandbox {
            FrozenFilePolicy::Preset(value) => Some(value),
            FrozenFilePolicy::Sandbox(_) => None,
        }
    }

    /// Frozen resolution of an approval requirement before any Session override.
    pub fn approval_prompt_policy(&self) -> ApprovalPromptPolicy {
        self.permission()
            .map_or(ApprovalPromptPolicy::default(), |value| value.approval)
    }

    /// Returns whether live approval was required at creation.
    pub const fn require_approval(&self) -> bool {
        self.require_approval
    }
}

/// Immutable product-owned protection identity; this data conveys no live authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionProtectionScope {
    namespace: String,
    key: String,
}
impl SessionProtectionScope {
    /// Constructs a bounded opaque scope, independent of task evidence retention.
    pub fn new(namespace: impl Into<String>, key: impl Into<String>) -> Result<Self> {
        let scope = Self {
            namespace: namespace.into(),
            key: key.into(),
        };
        for (value, maximum) in [(&scope.namespace, 64), (&scope.key, 256)] {
            if value.is_empty()
                || value.len() > maximum
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
            {
                return Err(SessionError::Invalid(
                    "invalid Session protection scope".into(),
                ));
            }
        }
        Ok(scope)
    }
    /// Owning product namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }
    /// Stable owner-issued identity.
    pub fn key(&self) -> &str {
        &self.key
    }
}
impl<'de> Deserialize<'de> for SessionProtectionScope {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            namespace: String,
            key: String,
        }
        let value = Wire::deserialize(deserializer)?;
        Self::new(value.namespace, value.key).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Default)]
struct CachedFingerprint(std::sync::OnceLock<String>);

impl PartialEq for CachedFingerprint {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for CachedFingerprint {}

/// Immutable creation inputs shared by ordinary root Sessions.
#[derive(Debug)]
pub struct RootSessionTemplate {
    coordinates: ExecutionCoordinates,
    agent_preset_id: AgentPresetId,
    settings: std::sync::Arc<FrozenAgentSettings>,
    fixed_bytes: Option<NonZeroUsize>,
}

impl RootSessionTemplate {
    /// Groups the fields that are identical in every root from this template.
    pub fn new(
        coordinates: ExecutionCoordinates,
        agent_preset_id: AgentPresetId,
        settings: FrozenAgentSettings,
    ) -> Self {
        Self {
            coordinates,
            agent_preset_id,
            settings: settings.into(),
            fixed_bytes: None,
        }
    }

    /// Compares the frozen inputs, independent of the Session ID and time.
    pub fn matches(&self, header: &SessionHeader) -> bool {
        self.coordinates == *header.coordinates()
            && self.agent_preset_id == *header.agent_preset_id()
            && self.settings == header.data.settings
    }

    /// Admits a new root without re-encoding the same creation inputs.
    pub fn header(&mut self, id: SessionId, created_at_ms: u64) -> Result<SessionHeader> {
        let mut data = HeaderData::root(
            id,
            created_at_ms,
            self.coordinates.clone(),
            self.agent_preset_id.clone(),
            self.settings.clone(),
        );
        // Only the unescaped ASCII ID and positive decimal timestamp can change.
        let variable_bytes =
            |d: &HeaderData| d.session_id.as_str().len() + d.created_at_ms.ilog10() as usize + 1;
        if let Some(fixed) = self.fixed_bytes {
            data.validate_creation_time()?;
            data.set_encoded_len(fixed.get() + variable_bytes(&data))?;
        } else {
            data.validate()?;
            self.fixed_bytes = NonZeroUsize::new(data.encoded_len - variable_bytes(&data));
        }
        Ok(SessionHeader {
            data: std::sync::Arc::new(data),
        })
    }
}

/// Immutable durable session header written with the first durable admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct SessionHeader {
    data: std::sync::Arc<HeaderData>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), schemars(inline))]
struct HeaderData {
    #[serde(default)]
    #[cfg_attr(any(test, feature = "schema"), schemars(!default))]
    format_version: u32,
    session_id: SessionId,
    created_at_ms: u64,
    coordinates: ExecutionCoordinates,
    #[serde(
        skip_serializing_if = "Option::is_none",
        default,
        deserialize_with = "deserialize_creation_cwd",
        serialize_with = "serialize_creation_cwd"
    )]
    #[cfg_attr(any(test, feature = "schema"), schemars(with = "Option<String>"))]
    creation_cwd: Option<ExecutionCoordinates>,
    agent_preset_id: AgentPresetId,
    #[serde(deserialize_with = "deserialize_header_settings")]
    settings: std::sync::Arc<FrozenAgentSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protection: Option<SessionProtectionScope>,
    fork_origin: Option<SessionOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution_owner: Option<ExecutionOwner>,
    delegation_policy: Option<DelegationPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spawn_role: Option<SpawnRoleRecord>,
    initial_output: Option<InitialOutputContract>,
    #[serde(skip)]
    #[cfg_attr(any(test, feature = "schema"), schemars(skip))]
    cached_fingerprint: CachedFingerprint,
    #[serde(skip)]
    encoded_len: usize,
}

// Serde's generic Arc decoder also allocates a temporary Box for this sized value.
fn deserialize_header_settings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<std::sync::Arc<FrozenAgentSettings>, D::Error> {
    FrozenAgentSettings::deserialize(deserializer).map(std::sync::Arc::new)
}

fn deserialize_creation_cwd<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<ExecutionCoordinates>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|path| ExecutionCoordinates::new(ExecutionLocation::Local, path))
        .transpose()
        .map_err(serde::de::Error::custom)
}

#[allow(clippy::ref_option)]
fn serialize_creation_cwd<S: serde::Serializer>(
    coordinates: &Option<ExecutionCoordinates>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    coordinates
        .as_ref()
        .map(ExecutionCoordinates::path)
        .serialize(serializer)
}

/// Exact model-visible Tool spelling shared between Step preparation and dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct StepToolName(compact_str::CompactString);

impl StepToolName {
    /// Checks a raw name against the Tool definition grammar.
    pub fn new(name: impl Into<compact_str::CompactString>) -> Result<Self> {
        let name = name.into();
        rsi_tools_protocol::validate_model_tool_name(&name)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok(Self(name))
    }

    /// Borrows the original spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&rsi_tools_protocol::ToolDefinition> for StepToolName {
    fn from(definition: &rsi_tools_protocol::ToolDefinition) -> Self {
        Self(definition.name().into())
    }
}

impl<'de> Deserialize<'de> for StepToolName {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let name = compact_str::CompactString::deserialize(deserializer)?;
        if decoding_indexed_body() {
            return Ok(Self(name));
        }
        Self::new(name).map_err(serde::de::Error::custom)
    }
}

/// Exact position in a sorted Step offer or selection.
pub fn step_tool_index(names: &[StepToolName], name: &str) -> Option<usize> {
    names.binary_search_by(|item| item.as_str().cmp(name)).ok()
}

/// Execution choices for a local plugin child. Unspecified coordinates and preset inherit the parent's.
#[derive(Debug)]
pub struct PluginChildTarget<'a> {
    /// Authorized canonical child directory.
    pub coordinates: Option<ExecutionCoordinates>,
    /// Explicit child composition.
    pub preset: Option<AgentPresetId>,
    /// Model selection captured at creation.
    pub selection: ModelSelection,
    /// Tool names offered in the creating request, when the plugin is executing a Tool.
    pub offered_tools: Option<&'a [StepToolName]>,
}

impl<'de> Deserialize<'de> for SessionHeader {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct WireHeader {
            format_version: u32,
            #[serde(flatten, deserialize_with = "read_fields")]
            fields: std::result::Result<HeaderData, String>,
        }

        // Defer field errors until we can give an unsupported version priority.
        fn read_fields<'de, D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> std::result::Result<std::result::Result<HeaderData, String>, D::Error> {
            struct Fields;
            impl<'de> serde::de::Visitor<'de> for Fields {
                type Value = std::result::Result<HeaderData, String>;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("Session Header fields")
                }

                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    map: A,
                ) -> std::result::Result<Self::Value, A::Error> {
                    let fields = serde::de::value::MapAccessDeserializer::new(map);
                    Ok(HeaderData::deserialize(fields).map_err(|error| error.to_string()))
                }
            }
            deserializer.deserialize_map(Fields)
        }
        let wire = WireHeader::deserialize(deserializer)?;
        if wire.format_version != SESSION_FORMAT_VERSION {
            return Err(serde::de::Error::custom(SessionError::UnsupportedFormat(
                wire.format_version,
            )));
        }
        let mut data = wire.fields.map_err(serde::de::Error::custom)?;
        data.format_version = wire.format_version;
        Self::checked(data).map_err(serde::de::Error::custom)
    }
}

impl HeaderData {
    fn root(
        session_id: SessionId,
        created_at_ms: u64,
        coordinates: ExecutionCoordinates,
        agent_preset_id: AgentPresetId,
        settings: std::sync::Arc<FrozenAgentSettings>,
    ) -> Self {
        Self {
            format_version: SESSION_FORMAT_VERSION,
            session_id,
            created_at_ms,
            coordinates,
            creation_cwd: None,
            agent_preset_id,
            settings,
            protection: None,
            fork_origin: None,
            execution_owner: None,
            delegation_policy: None,
            spawn_role: None,
            initial_output: None,
            cached_fingerprint: CachedFingerprint::default(),
            encoded_len: 0,
        }
    }

    fn validate_creation_time(&self) -> Result<()> {
        if self.created_at_ms == 0 {
            return Err(SessionError::Invalid(
                "session creation timestamp must be nonzero".into(),
            ));
        }
        Ok(())
    }

    fn validate(&mut self) -> Result<()> {
        self.validate_creation_time()?;
        validate_canonical_path(self.coordinates.path())?;
        let agent_child = matches!(self.fork_origin, Some(SessionOrigin::Agent { .. }));
        if let Some(origin) = &self.creation_cwd {
            validate_canonical_path(origin.path())?;
            if !agent_child
                || self.coordinates.location() != &ExecutionLocation::Local
                || origin == &self.coordinates
            {
                return Err(SessionError::Invalid(
                    "invalid Agent child creation directory".into(),
                ));
            }
        }
        if let Some(record) = &self.spawn_role {
            record.validate()?;
            if !agent_child
                || !self
                    .delegation_policy
                    .as_ref()
                    .is_some_and(|policy| policy.matches_role(Some(&record.seed.role)))
            {
                return Err(SessionError::Invalid(
                    "spawn definition disagrees with child policy".into(),
                ));
            }
        }
        match (&self.fork_origin, &self.execution_owner) {
            (None, None) => {}
            (Some(SessionOrigin::Independent { history }), None) => {
                history.validate()?;
                if matches!(history.point, ForkPoint::BeforeStep { .. }) {
                    return Err(SessionError::Invalid(
                        "a pre-Step fork requires its invoking Tool".into(),
                    ));
                }
                if history.parent_session_id == self.session_id {
                    return Err(SessionError::Invalid(
                        "fork cannot name itself as parent".into(),
                    ));
                }
            }
            (Some(SessionOrigin::Agent { origin }), Some(owner)) => {
                origin.validate()?;
                owner.validate()?;
                if owner.session_id() == &self.session_id
                    || owner.session_id() != origin.parent.session_id()
                {
                    return Err(SessionError::Invalid(
                        "execution owner differs from lineage parent".into(),
                    ));
                }
                match (owner, origin.parent.history().map(|history| &history.point)) {
                    (
                        ExecutionOwner::TurnActivation { turn_id, .. },
                        Some(
                            ForkPoint::BeforeTurn { turn_id: source }
                            | ForkPoint::BeforeStep {
                                turn_id: source, ..
                            },
                        ),
                    ) if turn_id == source => {}
                    (ExecutionOwner::Plugin { .. }, _) => {}
                    _ => {
                        return Err(SessionError::Invalid(
                            "execution owner differs from creator Turn".into(),
                        ));
                    }
                }
            }
            _ => {
                return Err(SessionError::Invalid(
                    "child Header requires explicit execution ownership".into(),
                ));
            }
        }
        self.set_encoded_len(compact_json_len(self)?)
    }

    fn set_encoded_len(&mut self, encoded_len: usize) -> Result<()> {
        if encoded_len > MAXIMUM_SESSION_HEADER_BYTES {
            return Err(SessionError::TooLarge {
                kind: "session header",
                maximum: MAXIMUM_SESSION_HEADER_BYTES,
                actual: encoded_len,
            });
        }
        self.encoded_len = encoded_len;
        Ok(())
    }

    fn bind_turn(&mut self, origin: ForkOrigin) -> Result<()> {
        let history = origin.parent.history().ok_or_else(|| {
            SessionError::Invalid("a Turn-owned fork requires its invoking Turn".into())
        })?;
        self.execution_owner = Some(ExecutionOwner::TurnActivation {
            session_id: history.parent_session_id.clone(),
            turn_id: history.point.turn_id().clone(),
        });
        self.fork_origin = Some(SessionOrigin::Agent { origin });
        Ok(())
    }
}

impl SessionHeader {
    /// Sets product protection before the first durable admission. Never grants access.
    pub fn with_protection(mut self, scope: SessionProtectionScope) -> Result<Self> {
        if self.data.protection.is_some() {
            return Err(SessionError::Invalid(
                "Session protection is immutable".into(),
            ));
        }
        let data = self.edit();
        data.protection = Some(scope);
        data.validate()?;
        Ok(self)
    }
    /// Immutable product protection; absence denotes an ordinary Session.
    pub fn protection(&self) -> Option<&SessionProtectionScope> {
        self.data.protection.as_ref()
    }
    /// Whether the published Session permits selecting a preset before its first Fact.
    pub fn allows_unstarted_preset(&self) -> bool {
        self.execution_owner().is_none()
            && self.history_origin().is_none()
            && self.protection().is_none()
    }
    /// Creates a Header explicitly belonging to the Service's Local filesystem.
    pub fn new_local(
        session_id: SessionId,
        created_at_ms: u64,
        canonical_cwd: impl AsRef<str>,
        agent_preset_id: AgentPresetId,
        settings: FrozenAgentSettings,
    ) -> Result<Self> {
        let coordinates = ExecutionCoordinates::new(ExecutionLocation::Local, canonical_cwd)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Self::new(
            session_id,
            created_at_ms,
            coordinates,
            agent_preset_id,
            settings,
        )
    }

    /// Returns the exact immutable execution machine and target workspace spelling.
    pub fn coordinates(&self) -> &ExecutionCoordinates {
        &self.data.coordinates
    }

    /// Creates the exact current durable header.
    pub fn new(
        session_id: SessionId,
        created_at_ms: u64,
        coordinates: ExecutionCoordinates,
        agent_preset_id: AgentPresetId,
        settings: FrozenAgentSettings,
    ) -> Result<Self> {
        Self::checked(HeaderData::root(
            session_id,
            created_at_ms,
            coordinates,
            agent_preset_id,
            settings.into(),
        ))
    }

    fn checked(mut data: HeaderData) -> Result<Self> {
        data.validate()?;
        Ok(Self {
            data: std::sync::Arc::new(data),
        })
    }

    fn edit(&mut self) -> &mut HeaderData {
        let data = std::sync::Arc::make_mut(&mut self.data);
        data.cached_fingerprint.0.take();
        data
    }

    /// Exact compact JSON byte length established at Header admission.
    pub fn encoded_len(&self) -> usize {
        self.data.encoded_len
    }

    /// Returns the exact format version.
    pub fn format_version(&self) -> u32 {
        self.data.format_version
    }

    /// Returns the session identity.
    pub fn session_id(&self) -> &SessionId {
        &self.data.session_id
    }

    /// Returns the creation timestamp in Unix milliseconds.
    pub fn created_at_ms(&self) -> u64 {
        self.data.created_at_ms
    }

    /// Returns the canonical creation-time workspace path.
    pub fn canonical_cwd(&self) -> &str {
        self.data.coordinates.path()
    }

    /// Original local project of a delegated child, inherited independently of its working directory.
    pub fn creation_cwd(&self) -> &str {
        self.creation_coordinates().path()
    }

    /// Workspace where the Session was created, including for descendants of a moved Session.
    pub fn creation_coordinates(&self) -> &ExecutionCoordinates {
        self.data
            .creation_cwd
            .as_ref()
            .unwrap_or(&self.data.coordinates)
    }

    /// Whether a delegated child can return from its selected workspace to its creation directory.
    pub fn is_redirected(&self) -> bool {
        self.data.creation_cwd.is_some()
    }

    /// Returns the durable Agent preset identity selected for this session.
    pub fn agent_preset_id(&self) -> &AgentPresetId {
        &self.data.agent_preset_id
    }

    /// Supplies the effective pre-Turn preset to composition without changing the stored Header.
    pub fn for_preset(&self, preset: &AgentPresetId) -> Result<std::borrow::Cow<'_, Self>> {
        if preset == self.agent_preset_id() {
            Ok(std::borrow::Cow::Borrowed(self))
        } else {
            self.clone()
                .with_agent_preset_id(preset.clone())
                .map(std::borrow::Cow::Owned)
        }
    }

    /// Rebinds a process-local draft to a different validated preset identity.
    ///
    /// This does not persist a header. The caller must still submit the final
    /// header atomically with its first accepted Message or direct Turn.
    pub fn with_agent_preset_id(mut self, agent_preset_id: AgentPresetId) -> Result<Self> {
        let data = self.edit();
        // Both IDs are unescaped ASCII, so only their contents change the byte count.
        let len =
            data.encoded_len - data.agent_preset_id.as_str().len() + agent_preset_id.as_str().len();
        data.set_encoded_len(len)?;
        data.agent_preset_id = agent_preset_id;
        Ok(self)
    }

    /// Returns the frozen creation-time Agent settings.
    pub fn settings(&self) -> &FrozenAgentSettings {
        &self.data.settings
    }

    /// Freeze a delegate's filesystem policy without carrying a parent selection.
    pub fn with_execution_policy(
        self,
        sandbox: SandboxMode,
        require_approval: bool,
    ) -> Result<Self> {
        self.with_delegated_policy(sandbox, require_approval, false)
    }

    /// Carry response review into a delegate without copying any remembered rules.
    pub fn with_delegated_policy(
        mut self,
        sandbox: SandboxMode,
        require_approval: bool,
        auto: bool,
    ) -> Result<Self> {
        let data = self.edit();
        let settings = std::sync::Arc::make_mut(&mut data.settings);
        settings.sandbox = if auto {
            FrozenFilePolicy::Preset(SessionPermission {
                preset: "auto".into(),
                sandbox,
                approval: ApprovalPromptPolicy::Never,
            })
        } else {
            FrozenFilePolicy::Sandbox(sandbox)
        };
        settings.require_approval = require_approval;
        data.validate()?;
        Ok(self)
    }

    /// Adds one immutable fork lineage to a not-yet-durable child Header.
    pub fn with_fork_origin(mut self, origin: ForkOrigin) -> Result<Self> {
        if self.data.fork_origin.is_some() {
            return Err(SessionError::Invalid(
                "session Header already contains fork lineage".into(),
            ));
        }
        let data = self.edit();
        data.bind_turn(origin)?;
        data.validate()?;
        Ok(self)
    }

    /// Derives a child Header with authenticated invocation selection and parent policy.
    pub fn forked_child(
        &self,
        session_id: SessionId,
        created_at_ms: u64,
        origin: ForkOrigin,
        selection: ModelSelection,
        working_directory: Option<&ExecutionCoordinates>,
    ) -> Result<Self> {
        if origin.parent.session_id() != &self.data.session_id {
            return Err(SessionError::Invalid(
                "fork origin parent does not match the source Header".into(),
            ));
        }
        let coordinates = working_directory.unwrap_or(&self.data.coordinates);
        if coordinates.location() != self.data.coordinates.location() {
            return Err(SessionError::Invalid(
                "spawn cannot change execution location".into(),
            ));
        }
        let mut child = HeaderData::root(
            session_id,
            created_at_ms,
            coordinates.clone(),
            self.data.agent_preset_id.clone(),
            self.data.settings.with_model_selection(selection).into(),
        );
        child.bind_turn(origin)?;
        child
            .delegation_policy
            .clone_from(&self.data.delegation_policy);
        if coordinates != self.creation_coordinates() {
            child.creation_cwd = Some(self.creation_coordinates().clone());
        }
        child.protection.clone_from(&self.data.protection);
        Self::checked(child)
    }

    /// Checks the inherited fields of a Turn-owned spawn against its original source.
    /// The caller checks request lineage, role, output binding and initial message.
    pub fn matches_spawn_source(
        &self,
        parent: &Self,
        preset: &AgentPresetId,
        selection: &ModelSelection,
    ) -> bool {
        // The original working directory, sandbox and approval ceiling survive later changes.
        let FrozenAgentSettings {
            settings_id,
            system_prompt,
            default_model,
            default_reasoning_effort,
            sandbox,
            require_approval: _,
            pricing,
            output_budgets,
        } = self.settings();
        let source = parent.settings();
        self.completion_parent() == Some(parent.session_id())
            && self
                .history_origin()
                .is_some_and(|history| history.parent_header_fingerprint == parent.fingerprint())
            && self.creation_coordinates() == parent.creation_coordinates()
            && self.protection() == parent.protection()
            && self.agent_preset_id() == preset
            && default_model == &selection.model
            && default_reasoning_effort == &selection.reasoning_effort
            && settings_id == &source.settings_id
            && system_prompt == &source.system_prompt
            && pricing == &source.pricing
            && output_budgets == &source.output_budgets
            && match sandbox {
                FrozenFilePolicy::Sandbox(_) => true,
                FrozenFilePolicy::Preset(permission) => {
                    permission.is_auto() && permission.approval == ApprovalPromptPolicy::Never
                }
            }
    }

    /// Derives an unseeded plugin-owned child at the captured parent's settings and authority.
    pub fn plugin_child(
        &self,
        session_id: SessionId,
        created_at_ms: u64,
        path: AgentPath,
        task_name: String,
        owner: ExecutionOwner,
        target: PluginChildTarget<'_>,
    ) -> Result<Self> {
        let coordinates = target
            .coordinates
            .unwrap_or_else(|| self.data.coordinates.clone());
        if coordinates.location() != &ExecutionLocation::Local
            || self.data.coordinates.location() != coordinates.location()
        {
            return Err(SessionError::Invalid(
                "Plugin delegation requires local execution coordinates".into(),
            ));
        }
        let mut child = HeaderData::root(
            session_id,
            created_at_ms,
            coordinates,
            target
                .preset
                .unwrap_or_else(|| self.data.agent_preset_id.clone()),
            self.data
                .settings
                .with_model_selection(target.selection)
                .into(),
        );
        child.fork_origin = Some(SessionOrigin::Agent {
            origin: ForkOrigin {
                parent: AgentParent::Session {
                    parent_session_id: self.data.session_id.clone(),
                    parent_header_fingerprint: self.fingerprint().to_owned(),
                },
                root_session_id: self.agent_root_id().clone(),
                path,
                task_name,
            },
        });
        child.execution_owner = Some(owner);
        if child.coordinates.path() != self.creation_cwd() {
            child.creation_cwd = Some(self.creation_coordinates().clone());
        }
        child.protection.clone_from(&self.data.protection);
        child
            .delegation_policy
            .clone_from(&self.data.delegation_policy);
        if let Some(offered) = target.offered_tools {
            if let Some(policy) = &mut child.delegation_policy {
                policy.restrict_to(offered);
            } else {
                child.delegation_policy = Some(DelegationPolicy::freeze(
                    None,
                    offered
                        .iter()
                        .map(|name| name.as_str().to_owned())
                        .collect(),
                    None,
                )?);
            }
        }
        Self::checked(child)
    }

    /// Exact definition and original request of this child's named spawn.
    pub fn spawn_role(&self) -> Option<&SpawnRoleRecord> {
        self.data.spawn_role.as_ref()
    }

    /// Initial spawn output binding, absent from follow-up and descendant contracts.
    pub fn initial_output(&self) -> Option<&InitialOutputContract> {
        self.data.initial_output.as_ref()
    }

    /// Frozen exact Tool names and persona for a delegated child.
    pub fn delegation_policy(&self) -> Option<&DelegationPolicy> {
        self.data.delegation_policy.as_ref()
    }

    /// Sets the complete spawn binding before admission or exact retry comparison.
    pub fn with_spawn_bindings(
        mut self,
        policy: Option<DelegationPolicy>,
        role: Option<SpawnRoleRecord>,
        output: Option<InitialOutputContract>,
    ) -> Result<Self> {
        let data = self.edit();
        data.delegation_policy = policy;
        data.spawn_role = role;
        data.initial_output = output;
        data.validate()?;
        Ok(self)
    }

    /// Replaces the default activation owner before a child Header becomes durable.
    pub fn with_execution_owner(mut self, owner: ExecutionOwner) -> Result<Self> {
        let data = self.edit();
        data.execution_owner = Some(owner);
        data.validate()?;
        Ok(self)
    }
    /// Returns execution lifetime independently of immutable inherited history.
    pub fn execution_owner(&self) -> Option<&ExecutionOwner> {
        self.data.execution_owner.as_ref()
    }

    /// Parent receiving Kernel completion through its mailbox.
    pub fn completion_parent(&self) -> Option<&SessionId> {
        self.execution_owner().and_then(|owner| match owner {
            ExecutionOwner::Plugin { .. } => None,
            owner @ ExecutionOwner::TurnActivation { .. } => Some(owner.session_id()),
        })
    }

    /// Returns the optional immutable fork lineage.
    pub fn fork_origin(&self) -> Option<&ForkOrigin> {
        match &self.data.fork_origin {
            Some(SessionOrigin::Agent { origin }) => Some(origin),
            _ => None,
        }
    }

    /// True when this session is a delegated subagent child rather than a root or independent fork.
    pub fn is_delegated_subagent(&self) -> bool {
        self.fork_origin().is_some()
    }
    /// Root of this Agent tree, including independent Sessions with inherited history.
    pub fn agent_root_id(&self) -> &SessionId {
        self.fork_origin()
            .map_or(self.session_id(), |origin| &origin.root_session_id)
    }

    /// Path from the Agent root, empty for the root itself.
    pub fn agent_path(&self) -> &AgentPath {
        static ROOT: AgentPath = AgentPath::root();
        self.fork_origin().map_or(&ROOT, |origin| &origin.path)
    }

    /// Historical source selection, without granting Agent control authority.
    pub fn history_origin(&self) -> Option<&HistoryOrigin> {
        match &self.data.fork_origin {
            Some(SessionOrigin::Agent { origin }) => origin.parent.history(),
            Some(SessionOrigin::Independent { history }) => Some(history),
            None => None,
        }
    }
    /// Whether neither local Facts nor inherited history have started a Turn.
    pub fn is_before_first_turn(&self, durable_fact_seq: u64) -> bool {
        durable_fact_seq == 0
            && self
                .history_origin()
                .is_none_or(|origin| origin.effective_turns == 0)
    }

    /// Derives a new independent execution root retaining an exact source history.
    pub fn forked_independent(
        &self,
        session_id: SessionId,
        created_at_ms: u64,
        history: HistoryOrigin,
    ) -> Result<Self> {
        if history.parent_session_id != self.data.session_id
            || history.parent_header_fingerprint != self.fingerprint()
        {
            return Err(SessionError::Invalid(
                "independent history differs from its source Header".into(),
            ));
        }
        let mut header = HeaderData::root(
            session_id,
            created_at_ms,
            self.data.coordinates.clone(),
            self.data.agent_preset_id.clone(),
            self.data.settings.clone(),
        );
        header.fork_origin = Some(SessionOrigin::Independent { history });
        header.protection.clone_from(&self.data.protection);
        Self::checked(header)
    }

    /// Borrows the lowercase SHA-256 of this immutable Header's compact JSON.
    ///
    /// # Panics
    /// If an admitted Header no longer serializes to the same JSON format.
    /// Admission already encoded the immutable fields and the digest sink is infallible.
    pub fn fingerprint(&self) -> &str {
        self.data.cached_fingerprint.0.get_or_init(|| {
            rsi_counters::observe!(Fingerprinting);
            rsi_counters::observe!(Hashing);
            let mut hash = Sha256::new();
            rsi_counters::observe!(Serialization);
            serde_json::to_writer(&mut hash, self)
                .expect("Header admission encoded the same value and SHA-256 writes cannot fail");
            hex::encode(hash.finalize())
        })
    }
}

/// External effect family used in interrupted outcomes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    /// Language model effect.
    Model,
    /// Image model effect.
    Image,
    /// Caller-executed Tool effect.
    Tool,
}

/// Evidence supplied by the caller that first requests Turn cancellation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum CancelReason {
    /// A native caller's diagnostic without structured origin.
    Diagnostic(String),
    /// The Agent's explicit cause.
    Agent(AgentCancelCause),
}

/// Origin of a cancellation requested through the Agent contract.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentCancelCause {
    /// The user stopped this Agent.
    User,
    /// Its parent stopped this Agent.
    Parent,
    /// An Agent lifecycle hook stopped the Turn.
    Hook {
        /// The hook's original reason, retained as Session content.
        reason: std::sync::Arc<str>,
    },
    /// The Agent was disposed.
    Disposed,
}

impl CancelReason {
    /// Validates caller diagnostics. Structured causes use the containing Fact envelope.
    pub fn validate(&self) -> Result<()> {
        if let Self::Diagnostic(text) = self {
            validate_safe_diagnostic("cancellation reason", text)?;
        }
        Ok(())
    }
}

impl From<&str> for CancelReason {
    fn from(text: &str) -> Self {
        Self::Diagnostic(text.to_owned())
    }
}

/// Single terminal outcome of one accepted turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum TurnOutcome {
    /// The request completed normally, including an initially empty input decision.
    Completed,
    /// Admission rejected the step before a provider request.
    Blocked,
    /// Durable cancellation won terminal classification.
    Cancelled,
    /// A bounded runtime or provider failure ended the turn.
    Failed {
        /// Stable failure category.
        code: String,
        /// Safe bounded summary.
        message: String,
    },
    /// At least one image was committed before a later image-operation failure.
    PartialFailed {
        /// Ordered durable outputs committed before failure.
        media: Vec<MediaRef>,
        /// Stable failure category.
        code: String,
        /// Safe bounded summary.
        message: String,
    },
    /// Startup recovery observed a turn whose safe continuation was unknowable.
    Interrupted {
        /// External effect that may have started, if one existed.
        effect: Option<EffectKind>,
        /// Safe bounded reason.
        reason: String,
    },
    /// The provider exhausted its requested output token allowance.
    MaxTokens,
}

impl TurnOutcome {
    /// All known settlements except crash interruption define a Branch cut.
    pub const fn branchable(&self) -> bool {
        match self {
            Self::Interrupted { .. } => false,
            Self::Completed
            | Self::Blocked
            | Self::Cancelled
            | Self::MaxTokens
            | Self::Failed { .. }
            | Self::PartialFailed { .. } => true,
        }
    }

    /// Revalidates bounded terminal diagnostics.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Completed | Self::Blocked | Self::Cancelled | Self::MaxTokens => Ok(()),
            Self::Failed { code, message } => {
                validate_identifier("turn failure code", code)?;
                validate_safe_text(
                    "turn failure message",
                    message,
                    MAXIMUM_AGENT_DIAGNOSTIC_BYTES,
                    false,
                )
            }
            Self::PartialFailed {
                media,
                code,
                message,
            } => {
                if media.is_empty() || media.len() > usize::from(MAX_IMAGE_OUTPUTS) {
                    return Err(SessionError::Invalid(format!(
                        "partial image outcome must contain 1..={MAX_IMAGE_OUTPUTS} Media references"
                    )));
                }
                validate_identifier("turn failure code", code)?;
                validate_safe_text(
                    "turn failure message",
                    message,
                    MAXIMUM_AGENT_DIAGNOSTIC_BYTES,
                    false,
                )
            }
            Self::Interrupted { reason, .. } => validate_safe_text(
                "turn interruption reason",
                reason,
                MAXIMUM_AGENT_DIAGNOSTIC_BYTES,
                false,
            ),
        }
    }
}

/// Maximum UTF-8 bytes in a supplied archive title.
pub const MAXIMUM_IMPORTED_TITLE_BYTES: usize = 80;

/// Historical assistant content, never a locally issued model call.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ImportedReply {
    /// The source completed a readable answer.
    Answer {
        /// Visible text admitted to subsequent conversation context.
        text: String,
        /// Optional readable reasoning kept only in history.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
    },
    /// The archive ended after the question.
    Missing {},
    /// The source stopped before finishing a reply.
    Unfinished {},
    /// The source supplied a template in place of an answer.
    Template {},
    /// The source supplied no readable answer.
    Empty {},
}

impl ActivationId {
    /// Identifies the activation of a Session's accepted message.
    pub fn message(control_seq: u64) -> Self {
        Self(smol_str::format_smolstr!("activation-{control_seq}"))
    }
}

impl StepId {
    /// Identifies a Step opened for the first message in a claim.
    pub fn message(control_seq: u64) -> Self {
        Self(smol_str::format_smolstr!("step-message-{control_seq}"))
    }

    /// Identifies the Step opened at a context contribution's Fact sequence.
    pub fn context(fact_seq: u64) -> Self {
        Self(smol_str::format_smolstr!("step-context-{fact_seq}"))
    }
}

impl EffectId {
    /// Identifies an effect by its issuer's random seed and sequence.
    pub fn generated(seed: u64, seq: u64) -> Self {
        Self(smol_str::format_smolstr!("e{seed:016x}-{seq}"))
    }
}

impl TurnId {
    /// Identifies an accepted message across a Session and its forked history.
    pub fn message(session: &SessionId, control_seq: u64) -> Self {
        rsi_counters::observe!(Fingerprinting);
        let mut hash = rsi_counters::observe!(Hashing, Sha256::new());
        hash.update(b"rsi.message-turn.v2\0");
        hash.update(session.as_str().as_bytes());
        let digest = hash.finalize();
        let tag = u64::from_be_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]);
        Self(smol_str::format_smolstr!("m{tag:016x}-{control_seq}"))
    }

    /// Groups one imported Fact for conversation readers without an execution identity.
    pub fn imported(seq: u64) -> Self {
        Self(smol_str::format_smolstr!("imported-{seq}"))
    }
}

/// Append-only semantic body of one durable or speculative Fact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // Fact pages bound both count and bytes; keep owned semantic payloads inline.
pub enum SessionFactBody {
    /// One historical exchange, ending at the Fact timestamp.
    ImportedExchange {
        /// Original normalized title on the first exchange.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Time of the question in Unix milliseconds.
        asked_at_ms: u64,
        /// User text, possibly empty.
        question: String,
        /// Completed text or the reason for its absence.
        reply: ImportedReply,
    },
    /// An explicit idle-session command owns this effect independently of any Turn.
    ManualCompaction {
        /// Idempotency identity of the operator's invocation.
        command_id: DomainRequestId,
        /// Identity of this paid effect.
        effect_id: EffectId,
        /// Exact stage reached.
        event: ManualCompactionEvent,
    },
    /// One user turn entered the session log.
    TurnAccepted {
        /// Exact turn identity.
        turn_id: TurnId,
        /// Exact user text.
        text: String,
        /// Invocation-scoped model override, if present.
        model: Option<ModelRef>,
        /// Requested effort for the explicit route; absent means its default.
        reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
        /// Exact resolved sandbox mode for this turn.
        sandbox: SandboxMode,
        /// Whether every Tool effect requires a live one-shot approval.
        require_approval: bool,
    },
    /// One or more durable mailbox messages were atomically claimed into a Turn.
    MessageTurnAccepted {
        /// Exact turn identity.
        turn_id: TurnId,
        /// Owning Agent activation.
        activation_id: ActivationId,
        /// Nonempty ordered claimed message identities.
        message_ids: Vec<MessageId>,
        /// Invocation-scoped model override, if present.
        model: Option<ModelRef>,
        /// Requested effort for the explicit route; absent means its default.
        reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
        /// Exact resolved sandbox mode for this Turn.
        sandbox: SandboxMode,
        /// Whether every Tool effect requires a live one-shot approval.
        require_approval: bool,
    },
    /// One model Step began within an accepted Turn.
    StepStarted {
        /// Exact target Turn.
        turn_id: TurnId,
        /// Exact Step identity.
        step_id: StepId,
    },
    /// One original message claimed for preparation, not yet model-visible.
    InputMessageClaimed {
        /// Exact target Turn.
        turn_id: TurnId,
        /// Exact target Step.
        step_id: StepId,
        /// Durable source classification.
        source: InputMessageSource,
        /// Nonempty ordered content.
        content: Vec<AgentMessageContent>,
    },
    /// Original tool contexts claimed for preparation in the same Step.
    ToolContextsClaimed {
        /// Target Turn.
        turn_id: TurnId,
        /// Target Step.
        step_id: StepId,
        /// Ordered messages from settled tool results.
        messages: Vec<SettledToolContext>,
    },
    /// Final input decision consuming the Turn's currently claimed inputs.
    StepInputsPrepared {
        /// Exact owning Turn.
        turn_id: TurnId,
        /// Exact open Step.
        step_id: StepId,
        /// Ordered final messages or rejection; every claim coordinate is local.
        decision: StepInputDecision,
    },
    /// Complete narrowed Tool names for one Step, before any provider dispatch.
    StepPrepared {
        /// Exact Turn and open Step owning the selection.
        turn_id: TurnId,
        /// Exact open Step.
        step_id: StepId,
        /// Sorted unique subset; empty disables all Tools.
        #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<String>"))]
        names: std::sync::Arc<[StepToolName]>,
        /// Application names and registration identities for this request series.
        application: Option<ApplicationToolView>,
        /// Resolved ownership and sections; omission retains the current Step's prompt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<StepPrompt>,
    },
    /// One model Step ended before another Step or the Turn terminal.
    StepEnded {
        /// Exact target Turn.
        turn_id: TurnId,
        /// Exact Step identity.
        step_id: StepId,
        /// Closed Step outcome.
        outcome: StepOutcome,
    },
    /// Explicit workspace paths were touched by one effect.
    WorkspaceTouched {
        /// Exact target Turn.
        turn_id: TurnId,
        /// Exact target Step.
        step_id: StepId,
        /// Effect which caused the change.
        effect_id: EffectId,
        /// Nonempty bounded canonical paths.
        paths: Vec<String>,
    },
    /// One direct Image request entered the session log.
    ImageRequested {
        /// Exact turn identity.
        turn_id: TurnId,
        /// Exact Image route.
        model: ModelRef,
        /// Complete bounded provider-neutral request.
        request: ImageRequest,
    },
    /// Idempotent cancellation was requested.
    CancelRequested {
        /// Exact target turn.
        turn_id: TurnId,
        /// Caller diagnostic or an attributed Agent cancellation.
        reason: Option<CancelReason>,
    },
    /// Immutable Language provider input was prepared before I/O.
    ModelIntent {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
        /// Redacted provider preparation snapshot.
        snapshot: PreparedCallSnapshot,
        /// Frozen interpretation and installation authority for this model effect.
        purpose: ModelPurpose,
        /// Exact Header-configured tariff selected by the prepared endpoint/route.
        price_quote: Option<PriceQuote>,
        /// Optional exact request inspection evidence, atomic with this intent.
        evidence: RequestEvidence,
    },
    /// The prepared Language call was authorized to start after intent durability.
    ModelStarted {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
    },
    /// Immutable Image provider input was prepared before I/O.
    ImageIntent {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
        /// Redacted provider preparation snapshot.
        snapshot: PreparedCallSnapshot,
    },
    /// The prepared Image call was authorized to start after intent durability.
    ImageStarted {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
    },
    /// One generated image became durable Media and then a durable Agent Fact.
    ImageOutput {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
        /// Zero-based contiguous provider output index.
        index: u32,
        /// Immutable Media reference, never media bytes.
        media: MediaRef,
    },
    /// One atomically settled Language attempt, including partial failure evidence.
    ModelAttemptSettled {
        /// Exact target Turn.
        turn_id: TurnId,
        /// Exact started effect identity.
        effect_id: EffectId,
        /// Lossless normalized stream and timing evidence.
        attempt: ModelAttemptLog,
        /// Frozen interpretation of this attempt.
        purpose: ModelEventPurpose,
    },
    /// The selected Context builder installed the settled automatic summary.
    ContextCompactionInstalled {
        /// Turn that requested compaction.
        turn_id: TurnId,
        /// Model effect whose settlement contains the summary.
        effect_id: EffectId,
        /// Canonical settlement containing the installed text.
        settlement_seq: u64,
    },
    /// An enabled plugin installed its own checkpoint while this Turn was open.
    PluginContextCompacted {
        /// Turn owning the selected model input.
        turn_id: TurnId,
        /// Identity of this application operation.
        effect_id: EffectId,
        /// Context builder digest of the selected source identities and their visible view.
        view_sha256: String,
        /// Attributed replacement at the exact preceding native prefix.
        checkpoint: Box<PluginCheckpoint>,
    },
    /// One Tool call was pinned before execution.
    ToolIntent {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
        /// Exact model or enclosing program origin.
        origin: ToolOrigin,
        /// Frozen Local catalog declaration authenticated before publication.
        program_role: rsi_tools_protocol::ToolProgramRole,
        /// Exact retained-result identity.
        identity: ToolResultIdentity,
        /// Exact registered Tool name.
        name: String,
        /// Canonical bounded arguments.
        arguments: serde_json::Value,
        /// One-shot live approval evidence when required by the resolved turn policy.
        approval: Option<ApprovalOutcome>,
        /// Tool-owner scheduling proof copied from the sealed definition.
        parallel_safe: bool,
    },
    /// New input superseded the unadmitted calls of a completed Conversation.
    /// Identity syntax is checked here. Kernel authenticates the completed source
    /// and commits this marker with Step closure, new Step and input entry; see the
    /// message-entry contract in `rsi-agent-kernel/README.md`.
    ToolCallsSuperseded {
        /// Exact target turn.
        turn_id: TurnId,
        /// Completed Conversation whose remaining calls will not execute.
        source_model_effect_id: EffectId,
    },
    /// One prepared Tool call was denied before intent or external execution.
    ToolRejected {
        /// Ordered messages supplied by policy to the next preparation of a model call.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        additional_contexts: Vec<rsi_tools_protocol::ToolContextMessage>,
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact producer, including rejected internal program calls.
        origin: ToolOrigin,
        /// Frozen Local dispatch declaration.
        program_role: rsi_tools_protocol::ToolProgramRole,
        /// Exact prepared effect identity, never started by this record.
        effect_id: EffectId,
        /// Prepared identity preserves the model call and pinned Tool generation.
        identity: ToolResultIdentity,
        /// Exact prepared Tool name.
        name: String,
        /// Canonical bounded arguments presented to the deciding policy or approval.
        arguments: serde_json::Value,
        /// Actual denial with bounded provenance.
        rejection: ToolRejection,
    },
    /// The prepared Tool call was authorized to start after intent durability.
    ToolStarted {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
        /// Exact retained-result identity.
        identity: ToolResultIdentity,
    },
    /// One complete Tool outcome containing Media references, never media bytes.
    ToolResult {
        /// Exact target turn.
        turn_id: TurnId,
        /// Exact effect identity.
        effect_id: EffectId,
        /// Exact retained-result identity.
        identity: ToolResultIdentity,
        /// Shared immutable result, encoded by value.
        result: std::sync::Arc<ToolResult>,
        /// Atomic accepted conclusion, if any.
        conclusion: Option<ToolConclusion>,
    },
    /// Sole terminal Fact for one turn.
    TurnTerminal {
        /// Exact target turn.
        turn_id: TurnId,
        /// Canonical terminal outcome.
        outcome: TurnOutcome,
        /// Exact structured result, only on successful completion.
        result: Option<AgentResultRef>,
    },
}

impl SessionFactBody {
    /// Decode a previously admitted Fact body after the Store checks its
    /// frame and index. Ordinary input must use normal deserialization.
    pub fn from_indexed_json(body: &[u8]) -> serde_json::Result<Self> {
        decode_indexed_body(body)
    }

    /// Revalidates all bounded semantic fields.
    pub fn validate(&self) -> Result<()> {
        if let Some(limit) = self.validate_at(None)? {
            bounded_compact_json_len(self, limit.maximum)?;
        }
        Ok(())
    }

    /// Returns the separate body budget for settlement variants.
    #[allow(clippy::too_many_lines)] // One exhaustive owning boundary for each semantic Fact variant.
    fn validate_at(&self, coordinate: Option<(u64, u64)>) -> Result<Option<BodyBudget>> {
        let seq = coordinate.map(|(seq, _)| seq);
        match self {
            Self::ImportedExchange {
                title,
                asked_at_ms,
                question,
                reply,
            } => {
                if *asked_at_ms == 0 || coordinate.is_some_and(|(_, end)| *asked_at_ms > end) {
                    return Err(SessionError::Invalid(
                        "invalid imported question time".into(),
                    ));
                }
                if let Some(title) = title
                    && (seq.is_some_and(|n| n != 1)
                        || title.trim().is_empty()
                        || title.len() > MAXIMUM_IMPORTED_TITLE_BYTES
                        || title.chars().any(char::is_control))
                {
                    return Err(SessionError::Invalid("invalid imported title".into()));
                }
                validate_safe_text(
                    "question",
                    question,
                    rsi_ai_protocol::MAX_REQUEST_BYTES,
                    true,
                )?;
                if let ImportedReply::Answer { text, reasoning } = reply {
                    validate_safe_text("answer", text, rsi_ai_protocol::MAX_REQUEST_BYTES, false)?;
                    if let Some(reasoning) = reasoning {
                        validate_safe_text(
                            "reasoning",
                            reasoning,
                            rsi_ai_protocol::MAX_REQUEST_BYTES,
                            false,
                        )?;
                    }
                }
                Ok(())
            }
            Self::TurnAccepted {
                text,
                model,
                reasoning_effort,
                ..
            } => {
                validate_effort_override(model.as_ref(), reasoning_effort.as_ref())?;
                validate_turn_text(text)
            }
            Self::MessageTurnAccepted {
                message_ids,
                model,
                reasoning_effort,
                ..
            } => {
                validate_effort_override(model.as_ref(), reasoning_effort.as_ref())?;
                validate_message_turn_acceptance(message_ids)
            }
            Self::InputMessageClaimed {
                source, content, ..
            } => validate_claimed_message(source, content),
            Self::ToolContextsClaimed { messages, .. } => {
                if !(1..=MAXIMUM_TOOL_CONTEXT_MESSAGES).contains(&messages.len()) {
                    return Err(SessionError::Invalid(
                        "invalid tool context batch length".into(),
                    ));
                }
                bounded_compact_json_len(messages, MAXIMUM_TOOL_CONTEXT_BYTES)?;
                for item in messages {
                    if item.ordinal >= 64 {
                        return Err(SessionError::Invalid("invalid tool context ordinal".into()));
                    }
                    item.message
                        .validate()
                        .map_err(|error| SessionError::Invalid(error.to_string()))?;
                }
                Ok(())
            }
            Self::StepPrepared {
                names,
                application,
                prompt,
                ..
            } => {
                if let Some(prompt) = prompt {
                    prompt.validate()?;
                }
                if names.len() > rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS
                    || names.windows(2).any(|pair| pair[0] >= pair[1])
                {
                    return Err(SessionError::Invalid(
                        "Step Tool names must be bounded, sorted and unique".into(),
                    ));
                }
                if let Some(view) = application {
                    view.validate_selected(names)?;
                }
                Ok(())
            }
            Self::StepEnded { outcome, .. } => outcome.validate(),
            Self::WorkspaceTouched { paths, .. } => validate_workspace_touch(paths),
            Self::ImageRequested { request, .. } => request
                .validate()
                .map_err(|error| SessionError::Invalid(error.to_string())),
            Self::CancelRequested { reason, .. } => {
                if let Some(reason) = reason {
                    reason.validate()?;
                }
                Ok(())
            }
            Self::ManualCompaction { event, .. } => match event {
                ManualCompactionEvent::Prepared(prepared) => {
                    let PreparedManualCompaction {
                        plan,
                        snapshot,
                        price_quote,
                        evidence,
                        ..
                    } = prepared.as_ref();
                    if !matches!(plan.trigger, CompactionTrigger::Manual)
                        || seq.is_some_and(|seq| plan.through_seq.checked_add(1) != Some(seq))
                    {
                        return Err(SessionError::Invalid(
                            "standalone compaction requires an explicit command".into(),
                        ));
                    }
                    plan.validate()?;
                    validate_snapshot_capability(
                        snapshot,
                        AiCapability::Language,
                        "summary requires a language model",
                    )?;
                    evidence.validate(seq)?;
                    validate_price_route(price_quote.as_ref(), snapshot)
                }
                ManualCompactionEvent::Started | ManualCompactionEvent::Installed => Ok(()),
                ManualCompactionEvent::Settled { attempt } => {
                    if attempt.scheduled_retry().is_some() {
                        return Err(SessionError::Invalid(
                            "manual compaction cannot schedule automatic retry".into(),
                        ));
                    }
                    return Ok(Some(attempt.body_budget()));
                }
            },
            Self::ModelIntent {
                snapshot,
                purpose,
                price_quote,
                evidence,
                ..
            } => {
                evidence.validate(seq)?;
                purpose.validate_snapshot(snapshot)?;
                validate_price_route(price_quote.as_ref(), snapshot)
            }
            Self::ImageIntent { snapshot, .. } => validate_snapshot_capability(
                snapshot,
                AiCapability::Image,
                "Agent image intent must target the Image capability",
            ),
            Self::ImageOutput { index, .. } => {
                if *index >= u32::from(MAX_IMAGE_OUTPUTS) {
                    return Err(SessionError::Invalid(
                        "image output index exceeds the protocol bound".into(),
                    ));
                }
                Ok(())
            }
            Self::StepStarted { .. }
            | Self::StepInputsPrepared { .. }
            | Self::ModelStarted { .. }
            | Self::ImageStarted { .. }
            | Self::ToolStarted { .. }
            | Self::ToolCallsSuperseded { .. } => Ok(()),
            Self::ContextCompactionInstalled { settlement_seq, .. } => {
                if *settlement_seq == 0 || seq.is_some_and(|at| *settlement_seq >= at) {
                    return Err(SessionError::Invalid(
                        "summary installation requires an earlier settlement".into(),
                    ));
                }
                Ok(())
            }
            Self::PluginContextCompacted {
                checkpoint,
                view_sha256,
                ..
            } => {
                validate_sha256("plugin checkpoint view", view_sha256)?;
                checkpoint.validate()?;
                if seq.is_some_and(|seq| seq.checked_sub(1) != Some(checkpoint.through_seq)) {
                    return Err(SessionError::Invalid(
                        "plugin checkpoint prefix changed".into(),
                    ));
                }
                Ok(())
            }
            Self::ModelAttemptSettled {
                effect_id, attempt, ..
            } => {
                if attempt
                    .scheduled_retry()
                    .is_some_and(|retry| &retry.effect_id == effect_id)
                {
                    return Err(SessionError::Invalid(
                        "scheduled retry must start a distinct model effect".into(),
                    ));
                }
                return Ok(Some(attempt.body_budget()));
            }
            Self::ToolIntent {
                identity,
                name,
                arguments,
                approval,
                origin,
                program_role,
                effect_id,
                ..
            } => {
                origin.validate_for(effect_id, *program_role)?;
                validate_tool_intent(identity, name, arguments, approval.as_ref())
            }
            Self::ToolRejected {
                additional_contexts,
                identity,
                name,
                arguments,
                rejection,
                origin,
                program_role,
                effect_id,
                ..
            } => {
                origin.validate_for(effect_id, *program_role)?;
                if !additional_contexts.is_empty() && !matches!(origin, ToolOrigin::Model { .. }) {
                    return Err(SessionError::Invalid(
                        "deferred Tool messages require a model call".into(),
                    ));
                }
                rsi_tools_protocol::ToolContextMessage::validate_batch(additional_contexts)
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                validate_tool_intent(identity, name, arguments, None)?;
                rejection.validate()
            }
            Self::ToolResult {
                result, conclusion, ..
            } => {
                result
                    .validate()
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                if let Some(conclusion) = conclusion {
                    conclusion.validate()?;
                    if result.is_error {
                        return Err(SessionError::Invalid(
                            "error result cannot conclude a Turn".into(),
                        ));
                    }
                }
                Ok(())
            }
            Self::TurnTerminal {
                turn_id,
                outcome,
                result,
            } => {
                outcome.validate()?;
                if let Some(result) = result {
                    result.validate()?;
                    if !matches!(outcome, TurnOutcome::Completed)
                        || &result.turn_id != turn_id
                        || seq.is_some_and(|seq| result.fact_seq >= seq)
                    {
                        return Err(SessionError::Invalid(
                            "terminal result does not precede its successful Turn".into(),
                        ));
                    }
                }
                Ok(())
            }
        }?;
        Ok(None)
    }

    /// Returns the turn identity affected by this Fact.
    pub const fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::ImportedExchange { .. } | Self::ManualCompaction { .. } => None,
            Self::TurnAccepted { turn_id, .. }
            | Self::MessageTurnAccepted { turn_id, .. }
            | Self::StepStarted { turn_id, .. }
            | Self::InputMessageClaimed { turn_id, .. }
            | Self::ToolContextsClaimed { turn_id, .. }
            | Self::StepPrepared { turn_id, .. }
            | Self::StepInputsPrepared { turn_id, .. }
            | Self::StepEnded { turn_id, .. }
            | Self::WorkspaceTouched { turn_id, .. }
            | Self::ImageRequested { turn_id, .. }
            | Self::CancelRequested { turn_id, .. }
            | Self::ModelIntent { turn_id, .. }
            | Self::ModelStarted { turn_id, .. }
            | Self::ImageIntent { turn_id, .. }
            | Self::ImageStarted { turn_id, .. }
            | Self::ImageOutput { turn_id, .. }
            | Self::ModelAttemptSettled { turn_id, .. }
            | Self::ContextCompactionInstalled { turn_id, .. }
            | Self::PluginContextCompacted { turn_id, .. }
            | Self::ToolIntent { turn_id, .. }
            | Self::ToolCallsSuperseded { turn_id, .. }
            | Self::ToolRejected { turn_id, .. }
            | Self::ToolStarted { turn_id, .. }
            | Self::ToolResult { turn_id, .. }
            | Self::TurnTerminal { turn_id, .. } => Some(turn_id),
        }
    }
}

fn validate_message_turn_acceptance(message_ids: &[MessageId]) -> Result<()> {
    if message_ids.is_empty()
        || message_ids.len() > MAXIMUM_PENDING_AGENT_MESSAGES
        || message_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != message_ids.len()
    {
        return Err(SessionError::Invalid(format!(
            "message Turn must claim 1..={MAXIMUM_PENDING_AGENT_MESSAGES} unique messages"
        )));
    }
    Ok(())
}

fn validate_workspace_touch(paths: &[String]) -> Result<()> {
    if paths.is_empty() || paths.len() > MAXIMUM_WORKSPACE_TOUCH_PATHS {
        return Err(SessionError::Invalid(format!(
            "workspace touch must contain 1..={MAXIMUM_WORKSPACE_TOUCH_PATHS} paths"
        )));
    }
    for path in paths {
        validate_canonical_path(path)?;
    }
    Ok(())
}

fn validate_price_route(quote: Option<&PriceQuote>, snapshot: &PreparedCallSnapshot) -> Result<()> {
    if quote.is_some_and(|quote| !quote.matches(snapshot)) {
        return Err(SessionError::Invalid(
            "price quote differs from prepared route".into(),
        ));
    }
    Ok(())
}

fn validate_snapshot_capability(
    snapshot: &PreparedCallSnapshot,
    expected: AiCapability,
    mismatch: &'static str,
) -> Result<()> {
    snapshot
        .validate()
        .map_err(|error| SessionError::Invalid(error.to_string()))?;
    if snapshot.capability != expected {
        return Err(SessionError::Invalid(mismatch.into()));
    }
    Ok(())
}

fn validate_claimed_message(
    source: &InputMessageSource,
    content: &[AgentMessageContent],
) -> Result<()> {
    source.validate()?;
    if !matches!(source, InputMessageSource::Human { .. })
        && content
            .iter()
            .any(|content| matches!(content, AgentMessageContent::Reference { .. }))
    {
        return Err(SessionError::Invalid(
            "only direct human input may contain frozen references".into(),
        ));
    }
    if let InputMessageSource::Continuation { source, .. } = source {
        let [AgentMessageContent::Text { text }] = content else {
            return Err(SessionError::Invalid(
                "continuation input must remain one text block".into(),
            ));
        };
        source.validate_text(text)?;
    }
    if matches!(
        source,
        InputMessageSource::PluginContext { .. } | InputMessageSource::RuntimeContext
    ) && content
        .iter()
        .any(|item| !matches!(item, AgentMessageContent::Text { .. }))
    {
        return Err(SessionError::Invalid(
            "runtime and plugin context must contain only text".into(),
        ));
    }
    let text_limit = if matches!(
        source,
        InputMessageSource::Agent { .. }
            | InputMessageSource::Command { .. }
            | InputMessageSource::Completion { .. }
    ) {
        MAXIMUM_AGENT_MESSAGE_BYTES
    } else {
        MAXIMUM_TURN_TEXT_BYTES
    };
    validate_message_content(content, text_limit)
}

fn validate_tool_intent(
    identity: &ToolResultIdentity,
    name: &str,
    arguments: &serde_json::Value,
    approval: Option<&ApprovalOutcome>,
) -> Result<()> {
    ToolCall::validate_fields(identity.call_id(), name, arguments)
        .map_err(|error| SessionError::Invalid(error.to_string()))?;
    if let Some(approval) = approval {
        approval
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        if approval.decision != ApprovalDecision::AllowOnce {
            return Err(SessionError::Invalid(
                "durable Tool intent cannot contain denied approval".into(),
            ));
        }
    }
    Ok(())
}

/// Durable proof of the producer of one Tool call.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolOrigin {
    /// One exact call produced by a completed Conversation response.
    Model {
        /// Producing model effect.
        effect_id: EffectId,
    },
    /// An internal call owned by a still-started coordinator Tool.
    Program {
        /// Enclosing coordinator effect, independent of provider call IDs.
        parent_effect_id: EffectId,
        /// Positive monotonic admission ordinal within this coordinator.
        ordinal: u32,
    },
}

/// Byte length of a compact Session Fact admitted at the writer or durable index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32")]
pub struct SessionFactLength(u32);

impl SessionFactLength {
    /// Exact compact byte count.
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl TryFrom<u32> for SessionFactLength {
    type Error = SessionError;

    fn try_from(length: u32) -> Result<Self> {
        Encoded::check_length("session Fact", length as usize, MAXIMUM_SESSION_FACT_BYTES)?;
        Ok(Self(length))
    }
}

/// One sequenced append-only session Fact.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionFact {
    seq: u64,
    timestamp_ms: u64,
    #[serde(flatten)]
    body: SessionFactBody,
    #[serde(skip)]
    encoded: Encoded,
}

impl<'de> Deserialize<'de> for SessionFact {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct WireFact {
            seq: u64,
            timestamp_ms: u64,
            #[serde(flatten)]
            body: SessionFactBody,
        }

        let wire = WireFact::deserialize(deserializer)?;
        Self::new(wire.seq, wire.timestamp_ms, wire.body).map_err(serde::de::Error::custom)
    }
}

impl SessionFact {
    fn scrub_failure(body: &mut SessionFactBody) {
        if let SessionFactBody::TurnTerminal {
            outcome:
                TurnOutcome::Failed { code, message } | TurnOutcome::PartialFailed { code, message, .. },
            ..
        } = body
        {
            rsi_ai_protocol::scrub_diagnostic(code, message);
        }
    }

    /// Drop optional diagnostic text for a reader other than the Host owner.
    pub fn without_failure_detail(&self) -> Result<Option<Self>> {
        use rsi_ai_protocol::WITHHELD_DIAGNOSTIC;
        let SessionFactBody::TurnTerminal {
            turn_id, outcome, ..
        } = &self.body
        else {
            return Ok(None);
        };
        let outcome = match outcome {
            TurnOutcome::Failed { code, message } if message != WITHHELD_DIAGNOSTIC => {
                TurnOutcome::Failed {
                    code: code.clone(),
                    message: WITHHELD_DIAGNOSTIC.into(),
                }
            }
            TurnOutcome::PartialFailed {
                media,
                code,
                message,
            } if message != WITHHELD_DIAGNOSTIC => TurnOutcome::PartialFailed {
                media: media.clone(),
                code: code.clone(),
                message: WITHHELD_DIAGNOSTIC.into(),
            },
            _ => return Ok(None),
        };
        Self::encode_validated(
            self.seq,
            self.timestamp_ms,
            SessionFactBody::TurnTerminal {
                turn_id: turn_id.clone(),
                outcome,
                result: None,
            },
            None,
        )
        .map(Some)
    }

    fn check_coordinates(seq: u64, timestamp_ms: u64) -> Result<()> {
        if seq == 0 || timestamp_ms == 0 {
            return Err(SessionError::Invalid(
                "Fact sequence and timestamp must be nonzero".into(),
            ));
        }
        Ok(())
    }

    /// Creates and validates one exact sequenced Fact.
    pub fn new(seq: u64, timestamp_ms: u64, mut body: SessionFactBody) -> Result<Self> {
        Self::check_coordinates(seq, timestamp_ms)?;
        let body_limit = body.validate_at(Some((seq, timestamp_ms)))?;
        Self::scrub_failure(&mut body);
        Self::encode_validated(seq, timestamp_ms, body, body_limit)
    }

    fn encode_validated(
        seq: u64,
        timestamp_ms: u64,
        body: SessionFactBody,
        body_limit: Option<BodyBudget>,
    ) -> Result<Self> {
        let encoded = Encoded::new(
            &body,
            seq,
            timestamp_ms,
            "session Fact",
            MAXIMUM_SESSION_FACT_BYTES,
            body_limit,
        )?;
        Ok(Self {
            seq,
            timestamp_ms,
            body,
            encoded,
        })
    }

    /// Moves a mailbox acceptance into a validated claim whose durable
    /// representation references the original message.
    pub fn from_accepted_message(
        seq: u64,
        timestamp_ms: u64,
        turn_id: TurnId,
        step_id: StepId,
        message: AgentMessage,
    ) -> Result<Self> {
        Self::check_coordinates(seq, timestamp_ms)?;
        let (source, content) = message.into_claimed_parts();
        validate_claimed_message(&source, &content)?;
        let body = SessionFactBody::InputMessageClaimed {
            turn_id,
            step_id,
            source,
            content,
        };
        let encoded = Encoded::claim(&body, seq, timestamp_ms)?;
        Ok(Self {
            seq,
            timestamp_ms,
            body,
            encoded,
        })
    }

    /// Compact bytes of an inline Fact. Referenced inputs and indexed
    /// reads retain only the length and can serialize the typed body.
    pub fn encoded_body(&self) -> Option<&[u8]> {
        self.encoded.body.as_deref()
    }

    /// Returns the admitted length for the durable index.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "all constructors bound the encoded length"
    )]
    pub const fn indexed_length(&self) -> SessionFactLength {
        const { assert!(MAXIMUM_SESSION_FACT_BYTES <= u32::MAX as usize) };
        SessionFactLength(self.encoded.len as u32)
    }

    /// Reconstructs one already-validated durable Fact whose compact JSON byte
    /// length was verified against its committed Store index without
    /// re-measuring compact JSON on read.
    pub fn from_durable_parts(
        seq: u64,
        timestamp_ms: u64,
        mut body: SessionFactBody,
        encoded_len: SessionFactLength,
    ) -> Result<Self> {
        Self::check_coordinates(seq, timestamp_ms)?;
        Self::scrub_failure(&mut body);
        Ok(Self {
            seq,
            timestamp_ms,
            body,
            encoded: Encoded {
                len: encoded_len.get() as usize,
                body: None,
            },
        })
    }

    /// Returns the exact compact-JSON byte length proven at construction.
    pub const fn encoded_len(&self) -> usize {
        self.encoded.len
    }

    /// Returns the nonzero sequence within its session.
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// Returns the creation timestamp in Unix milliseconds.
    pub const fn timestamp_ms(&self) -> u64 {
        self.timestamp_ms
    }

    /// Returns the semantic body.
    pub const fn body(&self) -> &SessionFactBody {
        &self.body
    }

    /// Number of original input messages claimed by this Fact, before preparation.
    pub fn claimed_input_count(&self) -> usize {
        match self.body() {
            SessionFactBody::TurnAccepted { .. } | SessionFactBody::InputMessageClaimed { .. } => 1,
            SessionFactBody::ToolContextsClaimed { messages, .. } => messages.len(),
            _ => 0,
        }
    }

    /// Consumes the Fact and returns its body.
    pub fn into_body(self) -> SessionFactBody {
        self.body
    }
}

// Value compares objects as maps, while command and generation identities bind key order.
fn same_json_encoding(
    left: &std::sync::Arc<serde_json::Value>,
    right: &std::sync::Arc<serde_json::Value>,
) -> bool {
    fn ordered(a: &serde_json::Value, b: &serde_json::Value) -> bool {
        use serde_json::Value::{Array, Object};
        match (a, b) {
            (Object(a), Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|((ka, va), (kb, vb))| ka == kb && ordered(va, vb))
            }
            (Array(a), Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| ordered(a, b))
            }
            _ => a == b,
        }
    }
    std::sync::Arc::ptr_eq(left, right) || ordered(left, right)
}

fn checked_json_len(
    value: &serde_json::Value,
    kind: &'static str,
    maximum: usize,
) -> Result<usize> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Budgets);
    rsi_counters::observe!(Counting);
    let actual = rsi_ai_protocol::validated_compact_json_len(value)
        .map_err(|error| SessionError::Invalid(error.to_string()))?;
    if rsi_counters::observe!(Budgets, actual > maximum) {
        return Err(SessionError::TooLarge {
            kind,
            maximum,
            actual,
        });
    }
    Ok(actual)
}

/// Counts compact UTF-8 JSON bytes of `value` without allocating a buffer.
pub fn compact_json_len(value: &(impl Serialize + ?Sized)) -> Result<usize> {
    bounded_compact_json_len(value, usize::MAX)
}
/// Measures compact JSON without a buffer, stopping at the first write beyond the limit.
///
/// # Errors
/// Returns an encoding error for oversized or unserializable input.
pub fn bounded_compact_json_len(
    value: &(impl Serialize + ?Sized),
    maximum: usize,
) -> Result<usize> {
    rsi_counters::observe!(Counting);
    rsi_counters::observe!(Serialization);
    #[cfg(feature = "parity-counters")]
    if maximum != usize::MAX {
        rsi_counters::observe!(Budgets);
    }
    write_bounded_compact_json(std::io::sink(), value, maximum)
        .map_err(|error| SessionError::Encoding(error.to_string()))
}

/// Validates one contiguous Fact sequence after an explicit cursor.
pub fn validate_fact_sequence<'a, I>(after_seq: u64, facts: I) -> Result<()>
where
    I: IntoIterator<Item = &'a SessionFact>,
    I::IntoIter: ExactSizeIterator,
{
    let facts = facts.into_iter();
    if facts.len() > MAXIMUM_FACTS_PER_READ {
        return Err(SessionError::TooLarge {
            kind: "Fact page",
            maximum: MAXIMUM_FACTS_PER_READ,
            actual: facts.len(),
        });
    }
    let mut expected = after_seq
        .checked_add(1)
        .ok_or_else(|| SessionError::Invalid("Fact sequence exhausted".into()))?;
    for fact in facts {
        if fact.seq != expected {
            return Err(SessionError::Invalid(format!(
                "Fact sequence is not contiguous: expected {expected}, got {}",
                fact.seq
            )));
        }
        expected = expected
            .checked_add(1)
            .ok_or_else(|| SessionError::Invalid("Fact sequence exhausted".into()))?;
    }
    Ok(())
}

/// Validates one contiguous Agent-control sequence after an explicit cursor.
pub fn validate_control_sequence(after_seq: u64, records: &[AgentControlRecord]) -> Result<()> {
    if records.len() > MAXIMUM_FACTS_PER_READ {
        return Err(SessionError::TooLarge {
            kind: "Agent control page",
            maximum: MAXIMUM_FACTS_PER_READ,
            actual: records.len(),
        });
    }
    let mut expected = after_seq
        .checked_add(1)
        .ok_or_else(|| SessionError::Invalid("control sequence exhausted".into()))?;
    for record in records {
        if record.seq() != expected {
            return Err(SessionError::Invalid(format!(
                "control sequence is not contiguous: expected {expected}, got {}",
                record.seq()
            )));
        }
        expected = expected
            .checked_add(1)
            .ok_or_else(|| SessionError::Invalid("control sequence exhausted".into()))?;
    }
    Ok(())
}

/// Closed durable-session contract failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum SessionError {
    /// Malformed or semantically invalid durable value.
    #[error("invalid session value: {0}")]
    Invalid(String),
    /// Exact schema/format mismatch; migration is intentionally absent.
    #[error("unsupported session format version {0}")]
    UnsupportedFormat(u32),
    /// Encoded durable value exceeded a contract bound.
    #[error("{kind} is too large: maximum {maximum}, actual {actual}")]
    TooLarge {
        /// Value family.
        kind: &'static str,
        /// Maximum accepted count or bytes.
        maximum: usize,
        /// Actual count or bytes.
        actual: usize,
    },
    /// Canonical encoding failed.
    #[error("session encoding failed: {0}")]
    Encoding(String),
}

/// Session contract result.
pub type Result<T> = std::result::Result<T, SessionError>;

/// Validates one durable identity grammar.
pub fn validate_identifier(kind: &str, value: &str) -> Result<()> {
    rsi_counters::observe!(Verification);
    if value.is_empty()
        || rsi_counters::observe!(Budgets, value.len() > MAXIMUM_AGENT_IDENTIFIER_BYTES)
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
    {
        return Err(SessionError::Invalid(format!(
            "{kind} identity must be bounded nonempty ASCII"
        )));
    }
    Ok(())
}

fn validate_sha256(kind: &str, value: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return Err(SessionError::Invalid(format!(
            "{kind} must be lowercase SHA-256"
        )));
    }
    Ok(())
}

/// Returns a bounded UTF-8 prefix, replacing unsafe diagnostic characters.
/// Empty input stays empty so the producer can choose an appropriate fallback.
#[must_use]
pub fn diagnostic_text(value: &str) -> Cow<'_, str> {
    let prefix = &value[..value.floor_char_boundary(MAXIMUM_AGENT_DIAGNOSTIC_BYTES)];
    if memchr::memchr2(0, 0x7f, prefix.as_bytes()).is_none() {
        return Cow::Borrowed(prefix);
    }
    let mut output = String::with_capacity(prefix.len());
    for character in prefix.chars() {
        let character = match character {
            '\0' | '\u{7f}' => '\u{fffd}',
            other => other,
        };
        if output.len() + character.len_utf8() > MAXIMUM_AGENT_DIAGNOSTIC_BYTES {
            break;
        }
        output.push(character);
    }
    Cow::Owned(output)
}

/// Validates one nonempty bounded diagnostic using the durable safety rules.
pub fn validate_safe_diagnostic(kind: &str, value: &str) -> Result<()> {
    validate_safe_text(kind, value, MAXIMUM_AGENT_DIAGNOSTIC_BYTES, false)
}

/// Validates one user turn text using the durable Fact contract.
pub fn validate_turn_text(value: &str) -> Result<()> {
    validate_safe_text("turn text", value, MAXIMUM_TURN_TEXT_BYTES, false)
}

/// Validates one plain-text task or reply in an agent mailbox.
pub fn validate_agent_message_text(value: &str) -> Result<()> {
    validate_safe_text(
        "Agent message text",
        value,
        MAXIMUM_AGENT_MESSAGE_BYTES,
        false,
    )
}

fn validate_plugin_name(plugin: &str) -> Result<()> {
    if plugin.is_empty()
        || plugin.len() > 256
        || !plugin.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(SessionError::Invalid(
            "plugin requires a bounded package identity".into(),
        ));
    }
    Ok(())
}

fn validate_safe_text(kind: &str, value: &str, maximum: usize, allow_empty: bool) -> Result<()> {
    if (!allow_empty && value.is_empty())
        || value.len() > maximum
        || memchr::memchr2(0, 0x7f, value.as_bytes()).is_some()
    {
        return Err(SessionError::Invalid(format!(
            "{kind} must contain {}..={maximum} safe UTF-8 bytes",
            usize::from(!allow_empty)
        )));
    }
    Ok(())
}

fn validate_canonical_path(value: &str) -> Result<()> {
    validate_safe_text(
        "canonical workspace path",
        value,
        MAXIMUM_WORKSPACE_PATH_BYTES,
        false,
    )?;
    if !rsi_workspace_path::is_absolute(value) {
        return Err(SessionError::Invalid(
            "workspace path must be absolute and lexically normalized".into(),
        ));
    }
    Ok(())
}

mod model_selection;
pub use model_selection::ModelSelection;

fn validate_effort_override(
    model: Option<&ModelRef>,
    effort: Option<&rsi_ai_protocol::ReasoningEffortId>,
) -> Result<()> {
    if effort.is_some() && model.is_none() {
        return Err(SessionError::Invalid(
            "effort override requires an explicit model".into(),
        ));
    }
    Ok(())
}

impl ToolOrigin {
    fn validate_for(
        &self,
        effect_id: &EffectId,
        role: rsi_tools_protocol::ToolProgramRole,
    ) -> Result<()> {
        if let Self::Program {
            parent_effect_id,
            ordinal,
        } = self
            && (*ordinal == 0
                || parent_effect_id == effect_id
                || role != rsi_tools_protocol::ToolProgramRole::Callable)
        {
            return Err(SessionError::Invalid(
                "invalid program Tool origin or role".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod generated_id_tests {
    use super::*;

    #[test]
    fn message_turns_preserve_session_and_sequence_across_forks() {
        let parent = SessionId::new("parent").unwrap();
        let child = SessionId::new("child").unwrap();
        let turn = TurnId::message(&parent, 3);
        assert_eq!(turn.as_str(), "m8bea8f26b4052c3c-3");
        assert_eq!(turn, TurnId::message(&parent, 3));
        assert_ne!(turn, TurnId::message(&parent, 4));
        assert_ne!(turn, TurnId::message(&child, 3));
        assert_ne!(StepId::message(3), StepId::context(3));
        assert_ne!(EffectId::generated(3, 1), EffectId::generated(1, 3));
    }

    #[test]
    fn generated_ids_stay_inline_for_ordinary_turns_and_round_trip_at_the_limit() {
        let session = SessionId::new("test").unwrap();
        for seq in [0, 99_999, u64::MAX] {
            for id in [
                ActivationId::message(seq).0,
                StepId::message(seq).0,
                StepId::context(seq).0,
                TurnId::message(&session, seq).0,
                EffectId::generated(u64::MAX, seq).0,
            ] {
                validate_identifier("generated", &id).unwrap();
                if seq <= 99_999 {
                    assert!(!id.is_heap_allocated(), "{id}");
                }
            }
        }
        let effect = EffectId::generated(u64::MAX, u64::MAX);
        assert_eq!(effect.as_str(), "effffffffffffffff-18446744073709551615");
        let bytes = serde_json::to_vec(&effect).unwrap();
        assert_eq!(effect, serde_json::from_slice(&bytes).unwrap());
    }
}

#[cfg(test)]
mod fingerprint_cache_tests {
    use super::*;

    #[test]
    fn header_fingerprint_caches_across_clones_and_invalidates_on_builders() {
        let model = ModelRef::new("provider", "model").unwrap();
        let settings = FrozenAgentSettings::new(
            "settings-cache",
            "be concise",
            model,
            SandboxMode::ReadOnly,
            false,
        )
        .unwrap();
        let header = SessionHeader::new_local(
            SessionId::new("sess-cache-test").unwrap(),
            1_700_000_000_000,
            "/workspace",
            AgentPresetId::new("default").unwrap(),
            settings,
        )
        .unwrap();
        let cloned = header.clone();
        assert!(std::sync::Arc::ptr_eq(&cloned.data, &header.data));
        let expected = hex::encode(Sha256::digest(serde_json::to_vec(&header).unwrap()));
        assert_eq!(header.fingerprint(), expected);
        assert!(header.data.cached_fingerprint.0.get().is_some());

        assert_eq!(cloned, header);
        let separate_settings = header.settings().clone();
        assert!(std::ptr::eq(
            header.settings().system_prompt(),
            separate_settings.system_prompt(),
        ));
        let restored: SessionHeader =
            serde_json::from_slice(&serde_json::to_vec(&header).unwrap()).unwrap();
        assert_eq!(restored, header);
        assert_eq!(restored.fingerprint(), expected);
        assert!(std::ptr::eq(header.fingerprint(), cloned.fingerprint()));
        assert_eq!(cloned.fingerprint(), expected);

        let rebound = header
            .clone()
            .with_agent_preset_id(AgentPresetId::new("custom-preset").unwrap())
            .unwrap();
        assert!(!std::sync::Arc::ptr_eq(&rebound.data, &cloned.data));
        assert_eq!(cloned.agent_preset_id().as_str(), "default");
        assert_eq!(cloned.fingerprint(), expected);
        assert!(rebound.data.cached_fingerprint.0.get().is_none());
        let rebound_expected = hex::encode(Sha256::digest(serde_json::to_vec(&rebound).unwrap()));
        assert_ne!(rebound_expected, expected);
        assert_eq!(rebound.fingerprint(), rebound_expected);

        let strict = rebound
            .with_execution_policy(SandboxMode::WorkspaceWrite, true)
            .unwrap();
        assert!(strict.data.cached_fingerprint.0.get().is_none());
        let strict_expected = hex::encode(Sha256::digest(serde_json::to_vec(&strict).unwrap()));
        assert_eq!(strict.fingerprint(), strict_expected);
    }

    #[test]
    fn compact_record_fixtures_cover_every_schema_variant() {
        use std::collections::BTreeSet;

        fn schema_variants<B: schemars::JsonSchema>() -> BTreeSet<String> {
            let schema = schemars::schema_for!(B);
            schema.as_value()["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .map(|case| {
                    case["properties"]["type"]["const"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
                .collect()
        }

        let fact_tags: BTreeSet<String> = include_str!("../tests/fixtures/compact-facts.jsonl")
            .lines()
            .map(|line| {
                let value: SessionFact = serde_json::from_str(line).unwrap();
                let json: serde_json::Value =
                    serde_json::from_slice(value.encoded_body().unwrap()).unwrap();
                json["type"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(fact_tags, schema_variants::<SessionFactBody>());

        let control_tags: BTreeSet<String> =
            include_str!("../tests/fixtures/compact-controls.jsonl")
                .lines()
                .map(|line| {
                    let value: AgentControlRecord = serde_json::from_str(line).unwrap();
                    let json: serde_json::Value =
                        serde_json::from_slice(value.encoded_body().unwrap()).unwrap();
                    json["type"].as_str().unwrap().to_owned()
                })
                .collect();
        assert_eq!(control_tags, schema_variants::<AgentControlRecordBody>());
    }
}
