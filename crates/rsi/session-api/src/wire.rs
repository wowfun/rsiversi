use rsi_agent_session_protocol::{
    CancelReason, CommandRevision, DomainRequestId, MessageId, SessionId, TurnId,
};
use rsi_agent_turn_protocol::{CancelTarget, ObservationCursor};
use rsi_api_protocol::{
    ApiError, OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding,
};
use rsi_session_protocol::{RecentSessionCursor, SessionError};
use serde::{Deserialize, Serialize};

pub(crate) const HEADER_REPLY: usize = rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES;
pub(crate) const ATTACH_NAME: &str = "attach";
pub(crate) const SUBMIT_NAME: &str = "submit";
pub(crate) const MESSAGE_STATUS_NAME: &str = "message-status";
pub(crate) const CANCEL_NAME: &str = "cancel";
pub(crate) const HISTORY_NAME: &str = "history";
pub(crate) const CAPTURE_REFERENCE_NAME: &str = "reference-capture";
pub(crate) const MODEL_REPLY: usize = 256 * 1024;
pub(crate) const GOAL_REPLY: usize = 16 * 1024;
const DRAFT_REPLY: usize =
    HEADER_REPLY + rsi_agent_session_protocol::MAXIMUM_COMMAND_INPUT_BYTES + 8192;
pub(crate) const LARGE_REPLY: usize = rsi_api_protocol::MAXIMUM_API_BYTES;
pub(crate) const OBSERVATION_REPLY: usize =
    rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES + 64 * 1024;
pub(crate) const INTERACTION_REPLY: usize = 32 * 1024 * 1024 + 64 * 1024;
pub(crate) const PROJECTION_REPLY: usize =
    rsi_agent_session_protocol::MAXIMUM_SESSION_PROJECTION_BYTES + 64 * 1024;
pub(crate) const fn surface_frame_limit(source: rsi_session_protocol::SurfaceSource) -> usize {
    use rsi_session_protocol::SurfaceSource;
    let maximum = match source {
        SurfaceSource::History => OBSERVATION_REPLY,
        SurfaceSource::Model => MODEL_REPLY,
        SurfaceSource::Interactions => INTERACTION_REPLY,
        SurfaceSource::Projections => PROJECTION_REPLY,
        SurfaceSource::Goal => GOAL_REPLY,
        SurfaceSource::BackgroundJobs => 512 * 1024,
    };
    maximum + 256
}
pub(crate) const RECENT_READ_LIMIT: usize = (LARGE_REPLY - 64 * 1024) / HEADER_REPLY;

#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum Operation {
    CasGcPreview,
    CasGc,
    CasGcStatus,
    PurgePreview,
    Purge,
    PurgeStatus,
    TeamTask,
    WorkflowReadiness,
    ListWorkflows,
    ReadWorkflow,
    CancelWorkflow,
    Export,
    Terminal,
    TerminalShells,
    TerminalOutput,
    TerminalInput,
    Create,
    WorkspaceConversation,
    ChatImportLimits,
    ImportChat,
    Attach,
    ReadSummary,
    Recent,
    ScheduledTasks,
    ScheduledTasksObserve,
    ScheduledTaskHistory,
    DeleteInactiveSchedules,
    DeleteScheduledTask,
    RunScheduledTask,
    Submit,
    Commands,
    PrepareApplicationCommands,
    ExecuteCommand,
    /// Change a Session model through its independent picker.
    SelectModel,
    ModelSelection,
    MessageFeedback,
    ToolResult,
    ChangeMessageFeedback,
    PluginRecords,
    PluginRecordSegment,
    AppendPluginRecords,
    Compact,
    CompactStatus,
    CommandStatus,
    DraftSnapshot,
    DraftObserve,
    DiscardDraftInputs,
    SelectPreset,
    PresetView,
    SelectPublishedPreset,
    Image,
    MutateQueue,
    QueueMutationStatus,
    MessageStatus,
    ReadMessage,
    Cancel,
    WaitIdle,
    History,
    ConversationHistory,
    InheritedHistory,
    Observe,
    SurfaceObserve,
    ModelObserve,
    Interactions,
    Projections,
    Resource,
    CaptureReference,
    PreviewReference,
    ReadReference,
    ReleaseReference,
    GoalControl,
    GoalStatus,
    GoalObserve,
    Jobs,
    PeekJob,
    IsHostOwner,
    ObserveBackgroundOutput,
    StopBackgroundJob,
    AgentSubtree,
    Inspect,
    Metrics,
    TreeMetrics,
    Evidence,
    Questions,
    AnswerQuestion,
    Approvals,
    AnswerApproval,
    HoldInteraction,
}
impl Operation {
    /// Current Session operation descriptors.
    pub const ALL: [Self; 88] = [
        Self::CasGcPreview,
        Self::CasGc,
        Self::CasGcStatus,
        Self::PurgePreview,
        Self::Purge,
        Self::PurgeStatus,
        Self::TeamTask,
        Self::WorkflowReadiness,
        Self::ListWorkflows,
        Self::ReadWorkflow,
        Self::CancelWorkflow,
        Self::Export,
        Self::Terminal,
        Self::TerminalShells,
        Self::TerminalOutput,
        Self::TerminalInput,
        Self::Create,
        Self::WorkspaceConversation,
        Self::ChatImportLimits,
        Self::ImportChat,
        Self::Attach,
        Self::ReadSummary,
        Self::Recent,
        Self::ScheduledTasks,
        Self::ScheduledTasksObserve,
        Self::ScheduledTaskHistory,
        Self::DeleteInactiveSchedules,
        Self::DeleteScheduledTask,
        Self::RunScheduledTask,
        Self::Submit,
        Self::Commands,
        Self::PrepareApplicationCommands,
        Self::ExecuteCommand,
        Self::SelectModel,
        Self::ModelSelection,
        Self::MessageFeedback,
        Self::ToolResult,
        Self::ChangeMessageFeedback,
        Self::PluginRecords,
        Self::PluginRecordSegment,
        Self::AppendPluginRecords,
        Self::Compact,
        Self::CompactStatus,
        Self::CommandStatus,
        Self::DraftSnapshot,
        Self::DraftObserve,
        Self::DiscardDraftInputs,
        Self::SelectPreset,
        Self::PresetView,
        Self::SelectPublishedPreset,
        Self::Image,
        Self::MutateQueue,
        Self::QueueMutationStatus,
        Self::MessageStatus,
        Self::ReadMessage,
        Self::Cancel,
        Self::WaitIdle,
        Self::History,
        Self::ConversationHistory,
        Self::InheritedHistory,
        Self::Observe,
        Self::SurfaceObserve,
        Self::ModelObserve,
        Self::Interactions,
        Self::Projections,
        Self::Resource,
        Self::CaptureReference,
        Self::PreviewReference,
        Self::ReadReference,
        Self::ReleaseReference,
        Self::GoalControl,
        Self::GoalStatus,
        Self::GoalObserve,
        Self::Jobs,
        Self::PeekJob,
        Self::IsHostOwner,
        Self::ObserveBackgroundOutput,
        Self::StopBackgroundJob,
        Self::AgentSubtree,
        Self::Inspect,
        Self::Metrics,
        Self::TreeMetrics,
        Self::Evidence,
        Self::Questions,
        Self::AnswerQuestion,
        Self::Approvals,
        Self::AnswerApproval,
        Self::HoldInteraction,
    ];
    /// Returns the local call semantics and default policy.
    ///
    /// # Panics
    /// Panics if a built-in operation identity is invalid.
    #[allow(clippy::too_many_lines, clippy::match_same_arms)]
    pub fn spec(self) -> OperationSpec {
        use OperationClass::{Control, Data, Subscription};
        use OperationEffect::{Mutation, Read};
        let (name, class, effect, input, output) = match self {
            Self::CasGcPreview => ("cas-gc-preview", Data, Read, 64, 64 * 1024),
            Self::CasGc => ("cas-gc", Control, Mutation, 4096, 4096),
            Self::CasGcStatus => ("cas-gc-status", Data, Read, 1024, 4096),
            Self::PurgePreview => ("purge-preview", Data, Read, 256 * 1024, 256 * 1024),
            Self::Purge => ("purge", Data, Mutation, 256 * 1024, 256 * 1024),
            Self::PurgeStatus => ("purge-status", Data, Read, 1024, 4096),
            Self::TeamTask => ("team-task", Data, Read, 8192, 128 * 1024),
            Self::WorkflowReadiness => ("workflow-readiness", Data, Read, 8192, 8192),
            Self::ListWorkflows => ("list-workflows", Data, Read, 8192, 4 * 1024 * 1024),
            Self::ReadWorkflow => ("read-workflow", Data, Read, 8192, 2 * 1024 * 1024),
            Self::CancelWorkflow => ("cancel-workflow", Control, Mutation, 8192, 32768),
            Self::Export => ("export", Subscription, Read, 8192, 512 * 1024),
            Self::Terminal => ("terminal", Control, Mutation, 8192, 128 * 1024),
            Self::TerminalShells => ("terminal-shells", Data, Read, 8192, 64 * 1024),
            Self::TerminalInput => (
                crate::terminal_input::NAME,
                Data,
                Mutation,
                crate::terminal_input::MAX_BYTES,
                8192,
            ),
            Self::TerminalOutput => ("terminal-output", Subscription, Read, 8192, 512 * 1024),
            Self::Create => ("create", Data, Mutation, 8192, DRAFT_REPLY + 8192),
            Self::ChatImportLimits => ("chat-import-limits", Control, Read, 16, 4096),
            Self::ImportChat => (
                "import-chat",
                Data,
                Mutation,
                rsi_session_protocol::MAXIMUM_CHAT_IMPORT_BYTES,
                8192,
            ),
            Self::WorkspaceConversation => {
                ("workspace-conversation", Data, Mutation, 8192, HEADER_REPLY)
            }
            Self::ReadSummary => ("read-summary", Data, Read, 4096, HEADER_REPLY + 256),
            Self::Attach => (ATTACH_NAME, Data, Read, 4096, HEADER_REPLY),
            Self::Recent => ("recent", Data, Read, 4096, LARGE_REPLY),
            Self::ScheduledTasks => ("scheduled-tasks", Data, Read, 4096, LARGE_REPLY),
            Self::ScheduledTaskHistory => ("scheduled-task-history", Data, Read, 4096, 32 * 1024),
            Self::DeleteInactiveSchedules => (
                "delete-inactive-schedules",
                Data,
                Mutation,
                256 * 1024,
                4096,
            ),
            Self::DeleteScheduledTask => ("delete-scheduled-task", Data, Mutation, 4096, 4096),
            Self::RunScheduledTask => ("run-scheduled-task", Data, Mutation, 4096, 4096),
            Self::ScheduledTasksObserve => (
                "scheduled-tasks-observe",
                Subscription,
                Read,
                64,
                2 * 1024 * 1024,
            ),
            Self::Submit => (SUBMIT_NAME, Data, Mutation, 8 * 1024 * 1024, 16 * 1024),
            Self::Commands => ("commands", Data, Read, 8192, 512 * 1024),
            Self::PrepareApplicationCommands => {
                ("prepare-application-commands", Data, Mutation, 8192, 8192)
            }
            Self::ToolResult => ("tool-result", Data, Read, 8192, 256 * 1024),
            Self::MessageFeedback => ("message-feedback", Data, Read, 8192, 65536),
            Self::ChangeMessageFeedback => {
                ("change-message-feedback", Data, Mutation, 65536, 65536)
            }
            Self::PluginRecords => ("plugin-records", Data, Read, 8192, 512 * 1024),
            Self::PluginRecordSegment => {
                ("plugin-record-segment", Data, Read, 8192, 4 * 1024 * 1024)
            }
            Self::AppendPluginRecords => (
                "append-plugin-records",
                Data,
                Mutation,
                4 * 1024 * 1024,
                512 * 1024,
            ),
            Self::CompactStatus => ("compact-status", Data, Read, 8192, 8192),
            Self::Compact => ("compact", Data, Mutation, 8192, 8192),
            Self::ExecuteCommand => ("execute-command", Data, Mutation, 128 * 1024, 8192),
            Self::SelectModel => ("select-model", Data, Mutation, 8192, 8192),
            Self::ModelSelection => ("model-selection", Data, Read, 8192, 64 * 1024),
            Self::DiscardDraftInputs => (
                "discard-draft-inputs",
                Data,
                Mutation,
                32 * 1024,
                DRAFT_REPLY,
            ),
            Self::CommandStatus => ("command-status", Data, Read, 8192, 8192),
            Self::DraftSnapshot => ("draft-snapshot", Data, Read, 8192, DRAFT_REPLY),
            Self::DraftObserve => ("draft-observe", Subscription, Read, 8192, 8192),
            Self::SelectPreset => ("select-preset", Data, Mutation, 8192, DRAFT_REPLY),
            Self::PresetView => ("preset-view", Data, Read, 8192, 8192),
            Self::SelectPublishedPreset => ("select-published-preset", Data, Mutation, 8192, 8192),
            Self::Image => ("image", Data, Mutation, LARGE_REPLY, 16 * 1024),
            Self::MutateQueue => ("mutate-queue", Data, Mutation, 8 * 1024 * 1024, 8192),
            Self::QueueMutationStatus => ("queue-mutation-status", Control, Read, 8192, 8192),
            Self::MessageStatus => (MESSAGE_STATUS_NAME, Control, Read, 8192, 16 * 1024),
            Self::ReadMessage => ("read-message", Data, Read, 8192, OBSERVATION_REPLY),
            Self::Cancel => (CANCEL_NAME, Control, Mutation, 128 * 1024, 8192),
            Self::WaitIdle => ("wait-idle", Data, Read, 8192, 8192),
            Self::InheritedHistory => ("inherited-history", Data, Read, 8192, LARGE_REPLY),
            Self::History => (HISTORY_NAME, Data, Read, 8192, LARGE_REPLY),
            Self::ConversationHistory => ("conversation-history", Data, Read, 8192, LARGE_REPLY),
            Self::ModelObserve => ("model-observe", Subscription, Read, 8192, MODEL_REPLY),
            Self::Observe => ("observe", Subscription, Read, 8192, OBSERVATION_REPLY),
            Self::SurfaceObserve => (
                "surface-observe",
                Subscription,
                Read,
                8192,
                INTERACTION_REPLY
                    .max(OBSERVATION_REPLY)
                    .max(PROJECTION_REPLY)
                    + 256,
            ),
            Self::Interactions => ("interactions", Subscription, Read, 8192, INTERACTION_REPLY),
            Self::Projections => ("projections", Subscription, Read, 8192, PROJECTION_REPLY),
            Self::Resource => (
                "resource",
                Data,
                Read,
                32 * 1024,
                rsi_agent_session_protocol::MAXIMUM_SESSION_RESOURCE_BYTES + 64 * 1024,
            ),
            Self::CaptureReference => (CAPTURE_REFERENCE_NAME, Data, Read, 8192, 64 * 1024),
            Self::PreviewReference => ("reference-preview", Data, Read, 64 * 1024, 512 * 1024),
            Self::ReleaseReference => ("reference-release", Control, Mutation, 8192, 8192),
            Self::ReadReference => ("reference-read", Data, Read, 8192, 512 * 1024),
            Self::GoalControl => ("goal-control", Data, Mutation, 32 * 1024, 16 * 1024),
            Self::GoalStatus => ("goal-status", Control, Read, 8192, 16 * 1024),
            Self::GoalObserve => ("goal-observe", Subscription, Read, 8192, GOAL_REPLY),
            Self::Jobs => (
                "jobs",
                Data,
                Read,
                8192,
                rsi_agent_turn_protocol::MAXIMUM_TURN_JOBS_BYTES + 8192,
            ),
            Self::Metrics => ("metrics", Data, Read, 8192, 64 * 1024),
            Self::TreeMetrics => ("tree-metrics", Data, Read, 8192, 256 * 1024),
            Self::IsHostOwner => ("is-host-owner", Control, Read, 8192, 4096),
            Self::ObserveBackgroundOutput => {
                ("background-job-output", Subscription, Read, 8192, 32768)
            }
            Self::StopBackgroundJob => ("stop-background-job", Control, Mutation, 8192, 4096),
            Self::PeekJob => ("peek-job", Data, Read, 8192, 64 * 1024),
            Self::Evidence => ("evidence", Data, Read, 8192, 2 * 1024 * 1024),
            Self::AgentSubtree => ("agent-subtree", Data, Read, 8192, LARGE_REPLY),
            Self::Inspect => ("inspect", Data, Read, 8192, LARGE_REPLY),
            Self::Questions => ("questions", Data, Read, 8192, INTERACTION_REPLY),
            Self::AnswerQuestion => ("answer-question", Control, Mutation, 128 * 1024, 8192),
            Self::Approvals => ("approvals", Data, Read, 8192, INTERACTION_REPLY),
            Self::HoldInteraction => ("hold-interaction", Control, Mutation, 128 * 1024, 8192),
            Self::AnswerApproval => ("answer-approval", Control, Mutation, 128 * 1024, 8192),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("session", name, self.version()).expect("constant operation"),
            class,
            effect,
            access: if matches!(
                self,
                Self::Cancel
                    | Self::WorkspaceConversation
                    | Self::ChatImportLimits
                    | Self::ImportChat
                    | Self::CancelWorkflow
                    | Self::GoalControl
                    | Self::StopBackgroundJob
                    | Self::IsHostOwner
                    | Self::ExecuteCommand
                    | Self::PrepareApplicationCommands
                    | Self::SelectPreset
                    | Self::SelectPublishedPreset
                    | Self::Compact
            ) {
                rsi_api_protocol::OperationAccess::Credential
            } else {
                rsi_api_protocol::OperationAccess::Authenticated
            },
            encoding: if self == Self::TerminalInput {
                RequestEncoding::Binary
            } else {
                RequestEncoding::Json
            },
            maximum_request_bytes: input,
            maximum_response_bytes: output,
        }
    }

    #[allow(clippy::match_same_arms)]
    const fn version(self) -> u16 {
        match self {
            Self::History | Self::Recent => 11,
            Self::InheritedHistory => 2,
            Self::ModelObserve => 6,
            Self::SurfaceObserve => 8,
            Self::Interactions | Self::Questions => 3,
            Self::Cancel | Self::TerminalOutput => 5,
            Self::Terminal => 5,
            Self::MessageStatus | Self::Projections => 4,
            Self::Create => 12,
            Self::ConversationHistory => 14,
            Self::ScheduledTasks | Self::ScheduledTasksObserve => 5,
            Self::Inspect | Self::DraftSnapshot | Self::SelectPreset | Self::Observe => 10,
            Self::ListWorkflows => 3,
            Self::Submit => 8,
            Self::ReadMessage => 7,
            Self::ExecuteCommand | Self::Jobs | Self::MutateQueue => 3,
            Self::Commands
            | Self::TerminalInput
            | Self::Purge
            | Self::PurgeStatus
            | Self::CancelWorkflow
            | Self::GoalControl
            | Self::ReadWorkflow
            | Self::Approvals
            | Self::AnswerQuestion
            | Self::DiscardDraftInputs
            | Self::Compact
            | Self::Export => 2,
            Self::Attach => 9,
            _ => 1,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandleRequest<T, Address = SessionId> {
    pub target: Address,
    pub input: T,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandleReply<T, Address = SessionId> {
    pub target: Address,
    pub body: T,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TerminalFormat {
    Text,
    Binary,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TerminalRead {
    pub format: TerminalFormat,
    pub terminal: String,
    pub attachment: String,
    pub stream_epoch: u64,
    pub cursor: u64,
    pub wait_for_output: bool,
}
#[derive(Serialize)]
pub(crate) struct TerminalPage {
    pub terminal: rsi_session_protocol::terminal::Terminal,
    pub attachment: String,
    pub stream_epoch: u64,
    pub reset: bool,
    pub cursor: u64,
    pub next_cursor: u64,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Attach {
    pub session_id: SessionId,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReferencePreview {
    pub reference: rsi_agent_session_protocol::FrozenReference,
    pub offset: usize,
    pub maximum: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Created {
    pub creation: rsi_session_protocol::CreateSession,
    pub draft: rsi_session_protocol::SessionDraftView,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recent {
    pub after: Option<RecentSessionCursor>,
    pub limit: usize,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_coordinates: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_inherited: bool,
    pub before: Option<u64>,
    pub limit: usize,
}
pub(crate) type HistoryRequest = HandleRequest<History>;
#[derive(Serialize)]
pub(crate) struct HistoryReply<T> {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_inherited: bool,
    pub target: SessionId,
    pub body: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinates: Option<rsi_agent_session_protocol::ExecutionCoordinates>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageRead {
    pub message_id: MessageId,
    pub accepted_control_seq: u64,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageReadReply {
    pub accepted_control_seq: u64,
    pub message: rsi_agent_session_protocol::AgentMessage,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cancel {
    pub target: CancelTarget,
    pub reason: Option<CancelReason>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QuestionAnswer {
    pub id: String,
    pub answer: rsi_user_questions_protocol::QuestionAnswer,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApprovalAnswer {
    pub owner: SessionId,
    pub id: String,
    pub decision: rsi_approval_protocol::ApprovalDecision,
}

pub(crate) type Observe = HandleRequest<ObservationCursor>;

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Observation<C, F> {
    Control {
        record: C,
        fact_cursor: u64,
        durable_control_seq: u64,
    },
    Fact {
        fact: F,
        durable_fact_seq: u64,
    },
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Failure {
    MaintenanceOutcomeUnknown {
        kind: rsi_session_protocol::MaintenanceKind,
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId,
    },
    WorkflowUnavailable {
        reason: rsi_session_protocol::WorkflowRuntimeKind,
    },
    WorkflowOutcomeUnknown {
        session: SessionId,
        run: rsi_agent_session_protocol::ProgramRunId,
    },
    Terminal {
        error: rsi_session_protocol::terminal::PtyError,
    },
    TerminalKeyRetired {},
    SetupRequired {},
    Invalid {
        message: String,
    },
    NotFound {},
    DraftConflict {
        session: SessionId,
    },
    Conflict {
        session: SessionId,
        turn: TurnId,
    },
    QueueOperationConflict {},
    QueueOutcomeUnknown {
        operation_id: rsi_agent_session_protocol::QueueOperationId,
    },
    MessageConflict {
        session: SessionId,
        message: MessageId,
    },
    MessageOutcomeUnknown {
        session: SessionId,
        message: MessageId,
    },
    CommandConflict {
        request_id: DomainRequestId,
    },
    CommandRevisionConflict {
        expected: CommandRevision,
        actual: CommandRevision,
    },
    CommandOutcomeUnknown {
        request_id: DomainRequestId,
    },
    Capacity {},
    ShuttingDown {},
}
pub(crate) fn domain<T>(
    result: rsi_session_protocol::Result<T>,
) -> rsi_api_protocol::Result<Result<T, Failure>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(error) => failure(error).map(Err),
    }
}
pub(crate) fn failure(error: SessionError) -> rsi_api_protocol::Result<Failure> {
    let invalid = |_| ApiError::Backend("invalid Session error identity".into());
    Ok(match error {
        SessionError::MaintenanceOutcomeUnknown { kind, operation_id } => {
            Failure::MaintenanceOutcomeUnknown { kind, operation_id }
        }
        SessionError::WorkflowUnavailable(reason) => Failure::WorkflowUnavailable { reason },
        SessionError::WorkflowOutcomeUnknown { session, run } => {
            Failure::WorkflowOutcomeUnknown { session, run }
        }
        SessionError::Terminal(error) => Failure::Terminal { error },
        SessionError::TerminalKeyRetired => Failure::TerminalKeyRetired {},
        SessionError::SetupRequired => Failure::SetupRequired {},
        SessionError::Api(error) => return Err(error),
        SessionError::Backend(_) => {
            return Err(ApiError::Backend("Session backend failed".into()));
        }
        SessionError::Invalid(mut message) => {
            let mut end = message.len().min(4096);
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
            Failure::Invalid { message }
        }
        SessionError::NotFound(_) => Failure::NotFound {},
        SessionError::DraftConflict { session } => Failure::DraftConflict {
            session: SessionId::new(session).map_err(invalid)?,
        },
        SessionError::Conflict { session, turn } => Failure::Conflict {
            session: SessionId::new(session).map_err(invalid)?,
            turn: TurnId::new(turn).map_err(invalid)?,
        },
        SessionError::MessageConflict { session, message } => Failure::MessageConflict {
            session: SessionId::new(session).map_err(invalid)?,
            message: MessageId::new(message).map_err(invalid)?,
        },
        SessionError::MessageOutcomeUnknown { session, message } => {
            Failure::MessageOutcomeUnknown {
                session: SessionId::new(session).map_err(invalid)?,
                message: MessageId::new(message).map_err(invalid)?,
            }
        }
        SessionError::QueueOperationConflict => Failure::QueueOperationConflict {},
        SessionError::QueueOutcomeUnknown { operation_id } => {
            Failure::QueueOutcomeUnknown { operation_id }
        }
        SessionError::Capacity => Failure::Capacity {},
        SessionError::CommandConflict { request_id } => Failure::CommandConflict { request_id },
        SessionError::CommandRevisionConflict { expected, actual } => {
            Failure::CommandRevisionConflict { expected, actual }
        }
        SessionError::CommandOutcomeUnknown { request_id } => {
            Failure::CommandOutcomeUnknown { request_id }
        }
        SessionError::ShuttingDown => Failure::ShuttingDown {},
    })
}
impl Failure {
    pub fn into_error(self) -> SessionError {
        match self {
            Self::MaintenanceOutcomeUnknown { kind, operation_id } => {
                SessionError::MaintenanceOutcomeUnknown { kind, operation_id }
            }
            Self::WorkflowUnavailable { reason } => SessionError::WorkflowUnavailable(reason),
            Self::WorkflowOutcomeUnknown { session, run } => {
                SessionError::WorkflowOutcomeUnknown { session, run }
            }
            Self::Terminal { error } => SessionError::Terminal(error),
            Self::TerminalKeyRetired {} => SessionError::TerminalKeyRetired,
            Self::SetupRequired {} => SessionError::SetupRequired,
            Self::Invalid { message } => SessionError::Invalid(message),
            Self::NotFound {} => SessionError::NotFound("remote Session object".into()),
            Self::DraftConflict { session } => SessionError::DraftConflict {
                session: session.to_string(),
            },
            Self::Conflict { session, turn } => SessionError::Conflict {
                session: session.to_string(),
                turn: turn.to_string(),
            },
            Self::MessageConflict { session, message } => SessionError::MessageConflict {
                session: session.to_string(),
                message: message.to_string(),
            },
            Self::MessageOutcomeUnknown { session, message } => {
                SessionError::MessageOutcomeUnknown {
                    session: session.to_string(),
                    message: message.to_string(),
                }
            }
            Self::QueueOperationConflict {} => SessionError::QueueOperationConflict,
            Self::QueueOutcomeUnknown { operation_id } => {
                SessionError::QueueOutcomeUnknown { operation_id }
            }
            Self::Capacity {} => SessionError::Capacity,
            Self::CommandConflict { request_id } => SessionError::CommandConflict { request_id },
            Self::CommandRevisionConflict { expected, actual } => {
                SessionError::CommandRevisionConflict { expected, actual }
            }
            Self::CommandOutcomeUnknown { request_id } => {
                SessionError::CommandOutcomeUnknown { request_id }
            }
            Self::ShuttingDown {} => SessionError::ShuttingDown,
        }
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;
    #[test]
    fn session_stop_uses_the_extended_cancel_contract() {
        use rsi_agent_turn_protocol::CancelTarget;
        assert_eq!(Operation::Cancel.spec().id.version(), 5);
        for operation in [
            Operation::Cancel,
            Operation::GoalControl,
            Operation::CancelWorkflow,
            Operation::ExecuteCommand,
            Operation::SelectPreset,
            Operation::SelectPublishedPreset,
            Operation::WorkspaceConversation,
            Operation::ChatImportLimits,
            Operation::ImportChat,
            Operation::Compact,
        ] {
            assert_eq!(
                operation.spec().access,
                rsi_api_protocol::OperationAccess::Credential
            );
        }
        let clear = serde_json::json!({"kind":"inbox"});
        assert_eq!(serde_json::to_value(CancelTarget::Inbox).unwrap(), clear);
        assert_eq!(
            serde_json::from_value::<CancelTarget>(clear).unwrap(),
            CancelTarget::Inbox
        );
        for keep_inbox in [false, true] {
            let target = CancelTarget::Session { keep_inbox };
            let wire = serde_json::to_value(&target).unwrap();
            assert_eq!(
                wire,
                serde_json::json!({"kind":"session","id":{"keep_inbox":keep_inbox}})
            );
            assert_eq!(
                serde_json::from_value::<CancelTarget>(wire).unwrap(),
                target
            );
        }
        assert!(
            serde_json::from_value::<CancelTarget>(serde_json::json!({"kind":"session","id":{}}))
                .is_err()
        );
    }
    #[test]
    fn closed_review_operations_advertise_the_new_wire_version() {
        assert_eq!(Operation::ConversationHistory.spec().id.version(), 14);
        assert_eq!(Operation::ModelObserve.spec().id.version(), 6);
        assert_eq!(Operation::SurfaceObserve.spec().id.version(), 8);
        assert_eq!(Operation::Projections.spec().id.version(), 4);
        assert_eq!(Operation::HoldInteraction.spec().id.version(), 1);
        assert_eq!(Operation::Interactions.spec().id.version(), 3);
        assert_eq!(Operation::Questions.spec().id.version(), 3);
        assert_eq!(Operation::ListWorkflows.spec().id.version(), 3);
        for operation in [
            Operation::ReadWorkflow,
            Operation::Approvals,
            Operation::AnswerQuestion,
        ] {
            assert_eq!(operation.spec().id.version(), 2);
        }
    }
    #[test]
    fn setup_error_roundtrips_without_exposing_backend_diagnostics() {
        let wire = domain::<()>(Err(SessionError::SetupRequired))
            .unwrap()
            .unwrap_err();
        let bytes = serde_json::to_vec(&wire).unwrap();
        let restored: Failure = serde_json::from_slice(&bytes).unwrap();
        assert!(matches!(restored.into_error(), SessionError::SetupRequired));
        let message = SessionError::SetupRequired.to_string();
        assert!(message.contains("rsi.agent.default_model"));
        assert!(!message.contains("/login") && !message.contains("/model"));
        assert!(
            matches!(domain::<()>(Err(SessionError::Backend("private-diagnostic".into()))), Err(ApiError::Backend(message)) if message == "Session backend failed")
        );
    }
}

#[cfg(test)]
mod workflow_admission_tests {
    use super::*;
    use rsi_agent_session_protocol::{
        MAXIMUM_AGENT_DIAGNOSTIC_BYTES, MAXIMUM_PROGRAM_PHASE_BYTES,
        MAXIMUM_PROGRAM_PROGRESS_BYTES, ProgramBlob, ProgramChildReceipt, ProgramOutcome,
        ProgramRunId,
    };
    use rsi_agent_turn_protocol::{ProgramChildView, ProgramOverview};
    use rsi_session_protocol::{
        MAXIMUM_WORKFLOW_FRAGMENT_BYTES, MAXIMUM_WORKFLOW_HISTORY_ROWS, WORKFLOW_CHILD_PAGE_SIZE,
        WorkflowDetail, WorkflowList, WorkflowPage, WorkflowRead, WorkflowResultFragment,
    };

    fn run(id: u64) -> ProgramOverview {
        let session = SessionId::new("parent").unwrap();
        let blob = ProgramBlob {
            sha256: "a".repeat(64),
            bytes: MAXIMUM_WORKFLOW_FRAGMENT_BYTES as u64,
        };
        let failure = ProgramOutcome::Failed {
            code: "failed".into(),
            message: "\u{1}".repeat(MAXIMUM_AGENT_DIAGNOSTIC_BYTES),
        };
        ProgramOverview {
            session_id: session,
            run_id: ProgramRunId::new(format!("run-{id}")).unwrap(),
            accepted_control_seq: id,
            control_seq: u64::MAX,
            started: true,
            detached: true,
            cancelling: false,
            orphaned: false,
            children: WORKFLOW_CHILD_PAGE_SIZE,
            settled_children: WORKFLOW_CHILD_PAGE_SIZE,
            phase: Some("\u{1}".repeat(MAXIMUM_PROGRAM_PHASE_BYTES)),
            progress: Some("\u{1}".repeat(MAXIMUM_PROGRAM_PROGRESS_BYTES)),
            outcome: Some(failure),
            script_ref: blob,
            result_ref: None,
        }
    }
    #[test]
    fn escaped_history_fits_a_full_page() {
        let limit = MAXIMUM_WORKFLOW_HISTORY_ROWS;
        let page = WorkflowPage {
            seed_control_seq: u64::MAX,
            runs: (1..=limit as u64).rev().map(run).collect(),
            next: None,
        };
        let session = &page.runs[0].session_id;
        page.validate(
            session,
            &WorkflowList {
                cursor: None,
                limit,
            },
        )
        .unwrap();
        let history = domain(Ok(HandleReply {
            target: session,
            body: &page,
        }))
        .unwrap();
        assert!(
            serde_json::to_vec(&history).unwrap().len()
                <= Operation::ListWorkflows.spec().maximum_response_bytes
        );
    }
    #[test]
    fn escaped_detail_fits_children_and_both_fragments() {
        let mut completed = run(1);
        let failed = completed
            .outcome
            .replace(ProgramOutcome::Completed)
            .unwrap();
        let fragment = WorkflowResultFragment {
            sha256: completed.script_ref.sha256.clone(),
            offset: 0,
            next_offset: None,
            fragment: "\u{1}".repeat(MAXIMUM_WORKFLOW_FRAGMENT_BYTES),
        };
        completed.result_ref = Some(completed.script_ref.clone());
        let detail = WorkflowDetail {
            run: completed,
            children: (1..=WORKFLOW_CHILD_PAGE_SIZE)
                .map(|n| {
                    let ordinal = u32::try_from(n).unwrap();
                    let session_id = SessionId::new(format!("child-{n}")).unwrap();
                    ProgramChildView {
                        ordinal,
                        session_id: session_id.clone(),
                        receipt: Some(ProgramChildReceipt {
                            ordinal,
                            child_session_id: session_id,
                            activation_id: None,
                            outcome: failed.clone(),
                            result: None,
                        }),
                    }
                })
                .collect(),
            children_offset: 0,
            next_children_offset: None,
            script: Some(fragment.clone()),
            result: Some(fragment),
        };
        detail
            .validate(
                &detail.run.session_id,
                &WorkflowRead {
                    run_id: detail.run.run_id.clone(),
                    expected_control_seq: Some(u64::MAX),
                    children_offset: 0,
                    script_offset: Some(0),
                    result_offset: Some(0),
                },
            )
            .unwrap();
        let reply = domain(Ok(HandleReply {
            target: &detail.run.session_id,
            body: &detail,
        }))
        .unwrap();
        assert!(
            serde_json::to_vec(&reply).unwrap().len()
                <= Operation::ReadWorkflow.spec().maximum_response_bytes
        );
    }
}

#[cfg(test)]
mod terminal_admission_tests {
    use super::*;
    #[test]
    fn output_polling_does_not_occupy_data_admission() {
        let spec = Operation::TerminalOutput.spec();
        assert_eq!(spec.class, OperationClass::Subscription);
        assert_eq!(spec.effect, OperationEffect::Read);
        assert_eq!(spec.id.version(), 5);
        assert_eq!(Operation::Terminal.spec().id.version(), 5);
        let input = Operation::TerminalInput.spec();
        assert_eq!(input.id.version(), 2);
        assert_eq!(input.encoding, RequestEncoding::Binary);
        assert_eq!(input.maximum_request_bytes, 65940);
        let shells = Operation::TerminalShells.spec();
        assert_eq!(shells.class, OperationClass::Data);
        assert_eq!(shells.effect, OperationEffect::Read);
        assert_eq!(shells.id.version(), 1);
    }
}
