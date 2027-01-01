//! Server-derived conversation transcript projection for fast Chat and Trajectory open.

use rsi_agent_session_protocol::auto_review::{Badge, Decision};
use rsi_agent_session_protocol::{
    ActivationOutcome, AgentMessageContent, EffectId, ImportedReply, InputMessageSource,
    ManualCompactionEvent, ModelEventPurpose, SessionFactBody, StepOutcome, ToolOrigin, TurnId,
};
use rsi_ai_protocol::TokenUsage;
use rsi_media_protocol::FileRef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Visible transcript entry role.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ConversationEntryRole {
    /// Human turn prompt or claimed human input message.
    User,
    /// Conversation-purpose model reply.
    Assistant,
    /// Settled tool execution result.
    Tool,
    /// A recorded transition or an expandable reference to its source.
    System,
}

/// Authorship without the payload or identifying fields of the input source.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSource {
    /// Admitted Session command.
    Command,
    /// Unattended application input.
    Application,
    /// Automatic continuation.
    Continuation,
    /// Another Agent.
    Agent,
    /// Child completed successfully.
    Completion,
    /// Child failed.
    CompletionFailed,
    /// Child cancelled.
    CompletionCancelled,
    /// Scheduled delivery or explicit schedule run.
    Schedule,
    /// Automatic goal continuation.
    Goal,
    /// Background job update.
    Job,
    /// Message from an application team.
    Team,
    /// Plugin-authored request.
    Plugin,
    /// Webhook delivery.
    Webhook,
    /// GitHub webhook delivery.
    Github,
    /// Workspace instructions.
    AgentInstructions,
    /// Available skills.
    SkillCatalog,
    /// Invoked skill.
    UserSkillInvocation,
    /// Runtime snapshot.
    RuntimeContext,
    /// Pinned context contribution.
    PluginContext,
    /// Additional messages authored during step preparation.
    StepInputs,
}

impl ContextSource {
    fn application(source: &serde_json::Value) -> Self {
        match source["kind"].as_str() {
            Some("tool-jobs") => Self::Job,
            Some("schedule") => Self::Schedule,
            Some("team-message") => Self::Team,
            Some("plugin") => Self::Plugin,
            Some("webhook") if source["provider"] == "github" => Self::Github,
            Some("webhook") => Self::Webhook,
            _ => Self::Application,
        }
    }
}

/// Small display coordinates. Read the corresponding Fact only on disclosure.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConversationNotice {
    /// Prepared instructions with explicit sections.
    SystemPrompt,
    /// An authored input or a non-human delivery.
    Context {
        /// Type of input that was added.
        source: ContextSource,
    },
    /// Installed automatic summary, potentially outside this page.
    Compaction {
        /// The settlement containing the summary text.
        summary_seq: u64,
    },
    /// Plugin-provided replacement with an optional summary range.
    PluginCompaction,
    /// Settled explicit command, independent of any Turn.
    CompactCommand,
    /// A step exhausted its output allowance.
    MaxTokens,
    /// Recorded decision to wait before another provider attempt.
    Retry {
        /// Model failure category, without the message.
        cause: rsi_ai_protocol::ErrorKind,
        /// One-based attempt number in the retry policy.
        number: u8,
        /// Planned wait in milliseconds.
        delay_ms: u64,
    },
}

/// Admission relationship recorded by a coordinator for a nested Tool call.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationSubcall {
    /// Enclosing coordinator effect in the same Turn.
    pub parent_effect_id: EffectId,
    /// Admission order among calls of this coordinator.
    pub ordinal: u32,
}

/// Read-only source of an imported row, independent of local model execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportedRow {
    /// The user's original question.
    Question,
    /// A completed answer.
    Answer,
    /// The original generation did not finish.
    Unfinished,
    /// The source returned only a template.
    Template,
    /// No readable content was available.
    Empty,
}

impl ImportedRow {
    /// A question without a reply stands on its own.
    pub const fn reply(reply: &ImportedReply) -> Option<Self> {
        match reply {
            ImportedReply::Answer { .. } => Some(Self::Answer),
            ImportedReply::Missing {} => None,
            ImportedReply::Unfinished {} => Some(Self::Unfinished),
            ImportedReply::Template {} => Some(Self::Template),
            ImportedReply::Empty {} => Some(Self::Empty),
        }
    }
    /// English fallback for readers without localized notices.
    pub const fn notice(self) -> Option<&'static str> {
        match self {
            Self::Question | Self::Answer => None,
            Self::Unfinished => Some("The original reply did not finish."),
            Self::Template => Some("The original reply contained only a template."),
            Self::Empty => Some("The original reply was empty."),
        }
    }
}

/// One projected visible conversation entry derived from durable Session Facts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationEntryView {
    /// Display role.
    pub role: ConversationEntryRole,
    /// Historical source when this is not a local interaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<ImportedRow>,
    /// Owning Turn. An explicit idle compaction has no Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// For expandable evidence and retry notices on partial replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<ConversationNotice>,
    /// Owning effect identifier for assistant and tool entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<EffectId>,
    /// Authoritative local Fact sequence.
    pub fact_seq: u64,
    /// Exact paired Tool intent, when present on this page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_seq: Option<u64>,
    /// Timestamp of the visible Fact in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<u64>,
    /// Originating human message ID when claimed from the inbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<rsi_agent_session_protocol::MessageId>,
    /// Assembled visible display text.
    pub text: String,
    /// Plain prompt text when distinct from attachment-annotated display text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,
    /// Verbatim attachments on a claimed human message in content order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileRef>,
    /// Assembled visible reasoning text when nonempty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Registered Tool name for tool entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Selected intent field for the compact Tool summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_meta: Option<ConversationToolMeta>,
    /// Decision on the direct Tool call, even when its source is on the previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Decision>,
    /// Optional structured reason that a reviewed Tool never started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_failure: Option<rsi_agent_session_protocol::auto_review::Failure>,
    /// Recorded parent and admission order of a Program subcall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcall: Option<ConversationSubcall>,
    /// Original bounded tool outcome for tool entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<Arc<rsi_tools_protocol::ToolResult>>,
    /// Read-only historical `ui_mount` surface summary when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_surface: Option<serde_json::Value>,
    /// Whether this tool result or assistant attempt failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// Display labels selected from the Tool's original arguments.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConversationToolMeta {
    /// Authored program or shell description or skill name.
    Description(String),
    /// Ordered labels for the recorded user answers.
    Prompts(Vec<String>),
    /// Submitted subagent name.
    TaskName(String),
    /// Destination of a child message or interruption.
    Target(String),
    /// File path as authored.
    Path(String),
    /// Search expression.
    Pattern(String),
    /// Requested Web page.
    Url(String),
    /// Submitted search query.
    Query(String),
}

impl ConversationToolMeta {
    fn take(name: &str, arguments: &mut serde_json::Value) -> Option<Self> {
        let object = arguments.as_object_mut()?;
        if name == "ask_user" {
            let questions = object.get_mut("questions")?.as_array_mut()?;
            if !(1..=3).contains(&questions.len()) {
                return None;
            }
            let mut labels = Vec::with_capacity(questions.len());
            for question in questions {
                let serde_json::Value::String(mut prompt) =
                    question.as_object_mut()?.remove("prompt")?
                else {
                    return None;
                };
                if prompt.trim().is_empty() {
                    return None;
                }
                if prompt.len() > 512 {
                    prompt.truncate(prompt.floor_char_boundary(512 - '…'.len_utf8()));
                    prompt.push('…');
                }
                labels.push(prompt);
            }
            return Some(Self::Prompts(labels));
        }
        let (field, wrap): (_, fn(String) -> Self) = match name {
            "run_code" | "bash" | "pwsh" => ("description", Self::Description),
            "skill" => ("name", Self::Description),
            "document_render" | "document_convert" | "document_recalculate" => {
                ("input", Self::Path)
            }
            "subagent" | "subagent_fork" => ("task_name", Self::TaskName),
            "send_message" | "interrupt_agent" => ("target", Self::Target),
            "read" | "write" | "edit" if object.contains_key("file_path") => {
                ("file_path", Self::Path)
            }
            "read" | "file_read" => ("path", Self::Path),
            "grep" | "glob" => ("pattern", Self::Pattern),
            "web_fetch" => ("url", Self::Url),
            "web_search" => ("query", Self::Query),
            _ => return None,
        };
        let serde_json::Value::String(mut value) = object.remove(field)? else {
            return None;
        };
        if !matches!(field, "path" | "file_path" | "input" | "url") {
            value.truncate(value.floor_char_boundary(512));
        }
        Some(wrap(value))
    }
}

/// Unsettled Tool intent at the end of a page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationToolIntentView {
    /// Exact Tool intent Fact sequence.
    pub intent_seq: u64,
    /// Turn within which the effect is unique.
    pub turn_id: TurnId,
    /// Tool effect identifier.
    pub effect_id: EffectId,
    /// Registered Tool name.
    pub name: String,
    /// Selected intent field for the compact Tool summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_meta: Option<ConversationToolMeta>,
    /// The start of execution was recorded in this window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub started: bool,
    /// Review decision carried with the intent until its result arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Decision>,
    /// Recorded parent and admission order, carried across page boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcall: Option<ConversationSubcall>,
    /// Historical `ui_mount` surface summary when `name == "ui_mount"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_surface: Option<serde_json::Value>,
}

/// Outcome of a settled Turn. Details are optional and private to the Host owner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConversationTurnEnd {
    /// Normal completion with its recorded timestamp.
    Completed {
        /// Timestamp of the terminal Fact.
        at_ms: u64,
    },
    /// The request was blocked before execution.
    Blocked,
    /// Durable cancellation ended the Turn.
    Cancelled,
    /// Failure ended the Turn.
    Failed {
        /// Stable failure category for client explanations.
        code: String,
        /// Optional owner-facing diagnostic. Authentication failures omit it.
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic: Option<String>,
    },
    /// Committed outputs remain after a failure.
    PartialFailed {
        /// Stable failure category for client explanations.
        code: String,
        /// Optional owner-facing diagnostic. Authentication failures omit it.
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic: Option<String>,
    },
    /// Recovery interrupted the Turn.
    Interrupted,
    /// The model reached its output limit.
    MaxTokens,
}

/// Evidence from one Turn within the scanned window, including invisible attempts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationTurnUsage {
    /// Timestamp of the acceptance Fact in this window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admitted_ms: Option<u64>,
    /// Outcome when the terminal Fact falls in this window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<ConversationTurnEnd>,
    /// Attempt starts in this window, including retries and compaction.
    pub started: u64,
    /// Attempt settlements in this window, even when usage is unavailable.
    pub settled: u64,
    /// Missing for no settlements, a missing report or an unrepresentable sum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenUsage>,
}

impl ConversationTurnUsage {
    fn settle(&mut self, usage: Option<TokenUsage>) {
        self.tokens = if self.settled == 0 {
            usage
        } else {
            self.tokens
                .zip(usage)
                .and_then(|(a, b)| rsi_conversation::sum_token_usage(a, b).ok())
        };
        self.settled += 1;
    }
}

/// Identity and read coordinates for a pending human message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationQueuedInput {
    /// Current routing, including promotion after a steering Turn closed.
    pub target: rsi_agent_session_protocol::MessageTarget,
    /// Steering Turn, absent after promotion.
    pub bound_turn_id: Option<TurnId>,
    /// Initial identity, stable across replacements.
    pub slot_id: rsi_agent_session_protocol::QueueSlotId,
    /// Original slot order, independent of replacement time.
    pub slot_seq: u64,
    /// Exact immutable message in this slot.
    pub message_id: rsi_agent_session_protocol::MessageId,
    /// Control that accepted this version of the input.
    pub accepted_control_seq: u64,
}

/// Server-derived conversation page with exact `(durable_seq, durable_control_seq)` watermarks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationHistoryPage {
    /// Automatic review decisions in the scanned range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<Badge>,
    /// Number of complete local Turns preceding this window.
    pub earlier_turns: u64,
    /// The attached Session has no execution owner.
    pub is_root: bool,
    /// Durable control watermark paired with `durable_seq`.
    pub durable_control_seq: u64,
    /// Exclusive upper bound used for this backward scan.
    pub before_seq: u64,
    /// Durable Fact watermark at snapshot capture.
    pub durable_seq: u64,
    /// Exact backward cursor, present when earlier local Facts remain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before_seq: Option<u64>,
    /// Latest pending human inputs in their original queue order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<ConversationQueuedInput>,
    /// Whether queued work awaits a new waking input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inbox_paused: bool,
    /// Open-Turn state at the latest cut. Earlier pages reflect only their scanned Facts.
    pub running: bool,
    /// Last terminal Turn observed within this scanned window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_terminal_turn: Option<TurnId>,
    /// Adjacent pages can contain different parts of one Turn.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub turn_usage: BTreeMap<TurnId, ConversationTurnUsage>,
    /// Model effects in Fact order, including partial requests on page boundaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_requests: Vec<crate::ConversationModelRequest>,
    /// Last conversation settlement in the scanned window, including invisible attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_settled_seq: Option<u64>,
    /// Tool intents with no matching result or terminal Turn in this page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched_tool_intents: Vec<ConversationToolIntentView>,
    /// Ordered visible transcript entries derived from the scanned Fact window.
    pub entries: Vec<ConversationEntryView>,
}

/// One authorized, local outline mark. Text is normalized to the rail's two preview widths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnOutlineEntry {
    /// One-based position, counting any imported exchanges first.
    pub number: std::num::NonZeroU64,
    /// First Fact of the Turn or the imported exchange itself.
    pub seq: u64,
    /// First Human prompt, excluding injected context.
    pub prompt: String,
    /// Final text-bearing assistant response, absent until settlement.
    pub response: String,
}

fn snippet<'a>(parts: impl IntoIterator<Item = &'a str>, limit: usize) -> String {
    let mut text = String::new();
    let mut count = 0;
    let mut space = false;
    for part in parts {
        for ch in part.chars() {
            if ch.is_whitespace() {
                space = !text.is_empty();
                continue;
            }
            if count + usize::from(space) >= limit {
                if count == limit {
                    text.pop();
                    if text.ends_with(' ') {
                        text.pop();
                    }
                }
                text.push('…');
                return text;
            }
            if space {
                text.push(' ');
                count += 1;
                space = false;
            }
            text.push(ch);
            count += 1;
        }
        space = !text.is_empty();
    }
    text
}

impl TurnOutlineEntry {
    /// Human preview, including room to mask credentials before display.
    pub const PROMPT_LIMIT: usize = 256;
    /// Visible answer preview in Unicode scalar values.
    pub const RESPONSE_LIMIT: usize = 120;

    /// Projects the one indexed excerpt without exposing reasoning or Tool arguments.
    #[must_use]
    pub fn project(
        number: std::num::NonZeroU64,
        excerpt: &rsi_agent_store_protocol::StoreTurnExcerpt,
    ) -> Self {
        let mut row = Self {
            number,
            seq: excerpt.seq,
            prompt: String::new(),
            response: String::new(),
        };
        match excerpt
            .prompt
            .as_ref()
            .map(rsi_agent_session_protocol::SessionFact::body)
        {
            Some(SessionFactBody::ImportedExchange {
                question, reply, ..
            }) => {
                row.prompt = snippet([question.as_str()], Self::PROMPT_LIMIT);
                if let ImportedReply::Answer { text, .. } = reply {
                    row.response = snippet([text.as_str()], Self::RESPONSE_LIMIT);
                }
            }
            Some(SessionFactBody::TurnAccepted { text, .. }) => {
                row.prompt = snippet([text.as_str()], Self::PROMPT_LIMIT);
            }
            Some(SessionFactBody::InputMessageClaimed { content, .. }) => {
                row.prompt = snippet(
                    content.iter().filter_map(|block| match block {
                        AgentMessageContent::Text { text } => Some(text.as_str()),
                        _ => None,
                    }),
                    Self::PROMPT_LIMIT,
                );
            }
            _ => {}
        }
        if let Some(SessionFactBody::ModelAttemptSettled { attempt, .. }) = excerpt
            .response
            .as_ref()
            .map(rsi_agent_session_protocol::SessionFact::body)
        {
            let (text, _, _) = attempt.visible_text_prefixes(4 * (Self::RESPONSE_LIMIT + 1), false);
            row.response = snippet([text.as_str()], Self::RESPONSE_LIMIT);
        }
        row
    }
}

fn extract_historical_surface(mut args: serde_json::Value) -> Option<serde_json::Value> {
    let obj = args.as_object_mut()?;
    let kind = obj.remove_entry("kind")?;
    let id = obj.remove("surface_id")?;
    let surface_id = id.as_str()?;
    if surface_id.is_empty() {
        return None;
    }
    let summary = match kind.1.as_str()? {
        "declarative" => {
            let (key, mut view) = obj.remove_entry("view")?;
            let fields = view.as_object_mut()?;
            let title = fields.remove_entry("title")?;
            let elements = fields.remove_entry("elements")?;
            title.1.as_str()?;
            elements.1.as_array()?;
            fields.clear();
            fields.extend([title, elements]);
            (key, view)
        }
        "sandbox_esm" => {
            let title = obj
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(surface_id);
            ("title".into(), title.into())
        }
        _ => return None,
    };
    obj.clear();
    obj.extend([kind, ("surfaceId".into(), id), summary]);
    Some(args)
}

/// Disclosure class supplied by the Host after authorizing a history request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConversationReader {
    /// Eligible for public failure diagnostics.
    HostOwner,
    /// Receives the same outcome category without diagnostic text.
    Other,
}

/// Projects a filtered Store conversation window into a compact [`ConversationHistoryPage`].
#[must_use]
pub fn project_conversation_window(
    window: rsi_agent_store_protocol::StoreConversationFactWindow,
    is_root: bool,
    reader: ConversationReader,
) -> ConversationHistoryPage {
    let mut page = ConversationHistoryPage {
        reviews: window.reviews,
        earlier_turns: window.earlier_turns,
        is_root,
        durable_control_seq: window.durable_control_seq,
        before_seq: window.before_seq,
        durable_seq: window.durable_seq,
        next_before_seq: window
            .has_more
            .then_some(window.first_scanned_seq)
            .flatten(),
        pending: Vec::new(),
        inbox_paused: window.inbox_paused,
        running: false,
        last_terminal_turn: None,
        turn_usage: BTreeMap::new(),
        model_requests: Vec::new(),
        last_settled_seq: None,
        unmatched_tool_intents: Vec::new(),
        entries: Vec::new(),
    };
    page.project(window.facts, window.preceding_review.as_ref(), reader);
    if let Some(running) = window.latest_has_open_turn {
        page.running = running;
    }
    page.pending = window
        .pending
        .into_iter()
        .filter(|row| row.source_kind == rsi_agent_session_protocol::AgentMessageSourceKind::Human)
        .map(|row| ConversationQueuedInput {
            target: row.target,
            bound_turn_id: match row.target {
                rsi_agent_session_protocol::MessageTarget::NextStep => row.bound_turn_id,
                rsi_agent_session_protocol::MessageTarget::NextTurn => None,
            },
            slot_id: row.queue_slot.id,
            slot_seq: row.queue_slot.control_seq,
            message_id: row.message_id,
            accepted_control_seq: row.accepted_control_seq,
        })
        .collect();
    page.pending.sort_unstable_by_key(|row| row.slot_seq);
    page
}

impl ConversationEntryView {
    fn at(role: ConversationEntryRole, turn: impl Into<Option<TurnId>>, seq: u64) -> Self {
        Self {
            role,
            imported: None,
            fact_seq: seq,
            intent_seq: None,
            turn_id: turn.into(),
            notice: None,
            effect_id: None,
            timestamp_ms: None,
            message_id: None,
            text: String::new(),
            prompt_text: None,
            files: Vec::new(),
            reasoning: None,
            tool_name: None,
            tool_meta: None,
            tool_result: None,
            review: None,
            review_failure: None,
            subcall: None,
            historical_surface: None,
            is_error: false,
        }
    }

    fn system(
        turn: impl Into<Option<TurnId>>,
        seq: u64,
        ms: u64,
        notice: ConversationNotice,
    ) -> Self {
        Self {
            notice: Some(notice),
            timestamp_ms: Some(ms),
            ..Self::at(ConversationEntryRole::System, turn, seq)
        }
    }

    fn user(turn: &TurnId, seq: u64, ms: u64, text: String) -> Self {
        Self {
            timestamp_ms: Some(ms),
            text,
            ..Self::at(ConversationEntryRole::User, turn.clone(), seq)
        }
    }

    fn standalone(body: SessionFactBody, seq: u64, ms: u64) -> Option<Self> {
        match body {
            SessionFactBody::ToolRejected {
                turn_id,
                effect_id,
                name,
                arguments,
                rejection: rsi_agent_session_protocol::ToolRejection::AutoReview { code, reason },
                ..
            } => Some(Self {
                timestamp_ms: Some(ms),
                effect_id: Some(effect_id),
                tool_meta: ConversationToolMeta::take(&name, &mut arguments.into_value()),
                tool_name: Some(name),
                review_failure: Some(code),
                is_error: true,
                text: reason,
                ..Self::at(ConversationEntryRole::Tool, turn_id, seq)
            }),
            SessionFactBody::StepInputsPrepared {
                turn_id, decision, ..
            } if decision.authored_content().next().is_some() => Some(Self::system(
                turn_id,
                seq,
                ms,
                ConversationNotice::Context {
                    source: ContextSource::StepInputs,
                },
            )),
            SessionFactBody::StepPrepared {
                turn_id,
                prompt: Some(prompt),
                ..
            } if !prompt.sections().is_empty() => Some(Self::system(
                turn_id,
                seq,
                ms,
                ConversationNotice::SystemPrompt,
            )),
            SessionFactBody::StepEnded {
                turn_id,
                outcome: StepOutcome::MaxTokens,
                ..
            } => Some(Self::system(
                turn_id,
                seq,
                ms,
                ConversationNotice::MaxTokens,
            )),
            SessionFactBody::ContextCompactionInstalled {
                turn_id,
                settlement_seq,
                ..
            } => Some(Self::system(
                turn_id,
                seq,
                ms,
                ConversationNotice::Compaction {
                    summary_seq: settlement_seq,
                },
            )),
            SessionFactBody::PluginContextCompacted { turn_id, .. } => Some(Self::system(
                turn_id,
                seq,
                ms,
                ConversationNotice::PluginCompaction,
            )),
            SessionFactBody::ManualCompaction {
                event: ManualCompactionEvent::Settled { attempt },
                ..
            } => Some(Self {
                is_error: matches!(
                    attempt.terminal(),
                    rsi_ai_protocol::LanguageEvent::Failed { .. }
                ),
                ..Self::system(None, seq, ms, ConversationNotice::CompactCommand)
            }),
            _ => None,
        }
    }

    fn claimed(
        turn: &TurnId,
        seq: u64,
        ms: u64,
        source: InputMessageSource,
        content: Vec<AgentMessageContent>,
    ) -> Option<Self> {
        use InputMessageSource as Source;
        let source_notice = |source| {
            Some(Self::system(
                turn.clone(),
                seq,
                ms,
                ConversationNotice::Context { source },
            ))
        };
        let message_id = match source {
            Source::Human { message_id, .. } => message_id,
            Source::Command { source, .. } if source.command.as_str() == "rsi.schedule.run" => {
                return source_notice(ContextSource::Schedule);
            }
            Source::Command { .. } => return source_notice(ContextSource::Command),
            Source::Application { attribution, .. } => {
                return source_notice(attribution.map_or(ContextSource::Application, |origin| {
                    ContextSource::application(&origin.source)
                }));
            }
            Source::Continuation { source, .. } => {
                return source_notice(match source.domain.id() {
                    "rsi.schedule" => ContextSource::Schedule,
                    "rsi.goal" => ContextSource::Goal,
                    _ => ContextSource::Continuation,
                });
            }
            Source::Agent { .. } => return source_notice(ContextSource::Agent),
            Source::Completion { outcome, .. } => {
                return source_notice(match outcome {
                    ActivationOutcome::Completed { .. } => ContextSource::Completion,
                    ActivationOutcome::Failed { .. } => ContextSource::CompletionFailed,
                    ActivationOutcome::Cancelled => ContextSource::CompletionCancelled,
                });
            }
            Source::AgentInstructions { .. } => {
                return source_notice(ContextSource::AgentInstructions);
            }
            Source::SkillCatalog { .. } => return source_notice(ContextSource::SkillCatalog),
            Source::UserSkillInvocation { .. } => {
                return source_notice(ContextSource::UserSkillInvocation);
            }
            Source::RuntimeContext => return source_notice(ContextSource::RuntimeContext),
            Source::PluginContext { .. } => return source_notice(ContextSource::PluginContext),
        };
        let (text, prompt_text, files) = claimed_content(content);
        (!text.is_empty()).then(|| Self {
            message_id: Some(message_id),
            prompt_text,
            files,
            ..Self::user(turn, seq, ms, text)
        })
    }

    fn answer(
        turn: &TurnId,
        seq: u64,
        ms: u64,
        effect: EffectId,
        attempt: &rsi_agent_session_protocol::ModelAttemptLog,
    ) -> Option<Self> {
        let (text, reasoning) = attempt.extract_visible_text_and_reasoning();
        if text.is_empty() && reasoning.is_empty() {
            return None;
        }
        Some(Self {
            timestamp_ms: Some(ms),
            effect_id: Some(effect),
            text,
            reasoning: (!reasoning.is_empty()).then_some(reasoning),
            is_error: matches!(
                attempt.terminal(),
                rsi_ai_protocol::LanguageEvent::Failed { .. }
            ),
            ..Self::at(ConversationEntryRole::Assistant, turn.clone(), seq)
        })
    }
}

fn claimed_content(content: Vec<AgentMessageContent>) -> (String, Option<String>, Vec<FileRef>) {
    let mut text = String::new();
    let mut files = Vec::new();
    let mut prompt = None;
    let mut first = true;
    for block in content {
        match block {
            AgentMessageContent::Text { text: part } if first => text = part,
            AgentMessageContent::Text { text: part } => {
                prompt.get_or_insert_with(|| text.clone()).push_str(&part);
                text.push('\n');
                text.push_str(&part);
            }
            AgentMessageContent::File { file } => {
                prompt.get_or_insert_with(|| text.clone());
                if !first {
                    text.push('\n');
                }
                text.push('[');
                text.push_str(file.name());
                text.push(']');
                files.push(file);
            }
            AgentMessageContent::Image { .. } | AgentMessageContent::Reference { .. } => continue,
        }
        first = false;
    }
    (text, prompt, files)
}

struct ToolIntent {
    review: Option<Decision>,
    intent_seq: u64,
    tool_meta: Option<ConversationToolMeta>,
    started: bool,
    name: String,
    historical_surface: Option<serde_json::Value>,
    subcall: Option<ConversationSubcall>,
}

impl ToolIntent {
    fn new(
        intent_seq: u64,
        name: String,
        mut arguments: serde_json::Value,
        origin: ToolOrigin,
        badge: Option<&Badge>,
    ) -> Self {
        let (review, subcall) = match origin {
            ToolOrigin::Program {
                parent_effect_id,
                ordinal,
            } => (
                None,
                Some(ConversationSubcall {
                    parent_effect_id,
                    ordinal,
                }),
            ),
            ToolOrigin::Model { effect_id } => (
                badge.filter(|b| b.source == effect_id).map(|b| b.decision),
                None,
            ),
        };
        let tool_meta = ConversationToolMeta::take(&name, &mut arguments);
        let historical_surface = if name == "ui_mount" {
            extract_historical_surface(arguments)
        } else {
            None
        };
        Self {
            review,
            intent_seq,
            name,
            tool_meta,
            started: false,
            historical_surface,
            subcall,
        }
    }

    fn unmatched(self, turn_id: TurnId, effect_id: EffectId) -> ConversationToolIntentView {
        ConversationToolIntentView {
            intent_seq: self.intent_seq,
            turn_id,
            effect_id,
            name: self.name,
            tool_meta: self.tool_meta,
            started: self.started,
            review: self.review,
            subcall: self.subcall,
            historical_surface: self.historical_surface,
        }
    }

    fn result(
        intent: Option<Self>,
        turn: TurnId,
        seq: u64,
        ms: u64,
        effect: EffectId,
        result: Arc<rsi_tools_protocol::ToolResult>,
    ) -> ConversationEntryView {
        let (intent_seq, name, tool_meta, historical_surface, subcall, review) = match intent {
            Some(intent) => (
                Some(intent.intent_seq),
                intent.name,
                intent.tool_meta,
                intent.historical_surface,
                intent.subcall,
                intent.review,
            ),
            None => (None, "tool".into(), None, None, None, None),
        };
        ConversationEntryView {
            timestamp_ms: Some(ms),
            intent_seq,
            effect_id: Some(effect),
            tool_name: Some(name),
            tool_meta,
            subcall,
            review,
            historical_surface: if result.is_error {
                None
            } else {
                historical_surface
            },
            is_error: result.is_error,
            tool_result: Some(result),
            ..ConversationEntryView::at(ConversationEntryRole::Tool, turn, seq)
        }
    }
}

impl ConversationTurnEnd {
    /// Every known settlement except an interruption permits a branch.
    pub const fn branchable(&self) -> bool {
        match self {
            Self::Interrupted => false,
            Self::Completed { .. }
            | Self::Cancelled
            | Self::Blocked
            | Self::MaxTokens
            | Self::Failed { .. }
            | Self::PartialFailed { .. } => true,
        }
    }

    fn from_outcome(
        outcome: rsi_agent_session_protocol::TurnOutcome,
        ms: u64,
        reader: ConversationReader,
    ) -> Self {
        use rsi_agent_session_protocol::TurnOutcome;
        let detail = |message: String| {
            (reader == ConversationReader::HostOwner
                && message != rsi_ai_protocol::WITHHELD_DIAGNOSTIC
                && !message.trim().is_empty())
            .then_some(message)
        };
        match outcome {
            TurnOutcome::Completed => Self::Completed { at_ms: ms },
            TurnOutcome::Blocked => Self::Blocked,
            TurnOutcome::Cancelled => Self::Cancelled,
            TurnOutcome::Failed { code, message } => Self::Failed {
                code,
                diagnostic: detail(message),
            },
            TurnOutcome::PartialFailed { code, message, .. } => Self::PartialFailed {
                code,
                diagnostic: detail(message),
            },
            TurnOutcome::Interrupted { .. } => Self::Interrupted,
            TurnOutcome::MaxTokens => Self::MaxTokens,
        }
    }
}

impl ConversationHistoryPage {
    fn imported(
        &mut self,
        seq: u64,
        ms: u64,
        asked_at_ms: u64,
        question: String,
        reply: ImportedReply,
    ) {
        let turn = TurnId::imported(seq);
        self.entries.push(ConversationEntryView {
            imported: Some(ImportedRow::Question),
            ..ConversationEntryView::user(&turn, seq, asked_at_ms, question)
        });
        if let Some(source) = ImportedRow::reply(&reply) {
            let (text, reasoning) = match reply {
                ImportedReply::Answer { text, reasoning } => (text, reasoning),
                _ => (source.notice().expect("omitted reply").to_owned(), None),
            };
            self.entries.push(ConversationEntryView {
                imported: Some(source),
                timestamp_ms: Some(ms),
                text,
                reasoning,
                is_error: source != ImportedRow::Answer,
                ..ConversationEntryView::at(ConversationEntryRole::Assistant, turn, seq)
            });
        }
    }

    fn accepted(&mut self, turn_id: TurnId, ms: u64) {
        self.running = true;
        self.turn_usage.entry(turn_id).or_default().admitted_ms = Some(ms);
    }

    fn settled(
        &mut self,
        turn_id: &TurnId,
        seq: u64,
        ms: u64,
        effect_id: EffectId,
        purpose: ModelEventPurpose,
        attempt: &rsi_agent_session_protocol::ModelAttemptLog,
    ) {
        let mut entry = if purpose == ModelEventPurpose::Conversation {
            self.last_settled_seq = Some(seq);
            ConversationEntryView::answer(turn_id, seq, ms, effect_id, attempt)
        } else {
            None
        };
        if let Some(retry) = attempt.scheduled_retry() {
            let rsi_ai_protocol::LanguageEvent::Failed { error, .. } = attempt.terminal() else {
                unreachable!("only failed attempts can be retried")
            };
            let notice = ConversationNotice::Retry {
                cause: error.kind(),
                number: retry.number,
                delay_ms: retry.delay_ms,
            };
            if let Some(reply) = &mut entry {
                reply.notice = Some(notice);
            } else {
                entry = Some(ConversationEntryView::system(
                    turn_id.clone(),
                    seq,
                    ms,
                    notice,
                ));
            }
        }
        self.entries.extend(entry);
    }

    fn project(
        &mut self,
        facts: Vec<rsi_agent_session_protocol::SessionFact>,
        preceding: Option<&Badge>,
        reader: ConversationReader,
    ) {
        let mut tool_intents = HashMap::new();
        for fact in facts {
            let seq = fact.seq();
            let ms = fact.timestamp_ms();
            let usage = fact.body().language_attempt().and_then(|attempt| {
                crate::ConversationModelRequest::observe(&mut self.model_requests, &fact, attempt)
            });
            match fact.into_body() {
                SessionFactBody::ImportedExchange {
                    asked_at_ms,
                    question,
                    reply,
                    ..
                } => {
                    self.imported(seq, ms, asked_at_ms, question, reply);
                }
                SessionFactBody::TurnAccepted { turn_id, text, .. } => {
                    if !text.is_empty() {
                        self.entries
                            .push(ConversationEntryView::user(&turn_id, seq, ms, text));
                    }
                    self.accepted(turn_id, ms);
                }
                SessionFactBody::MessageTurnAccepted { turn_id, .. } => self.accepted(turn_id, ms),
                SessionFactBody::InputMessageClaimed {
                    turn_id,
                    source,
                    content,
                    ..
                } => {
                    self.running = true;
                    self.entries.extend(ConversationEntryView::claimed(
                        &turn_id, seq, ms, source, content,
                    ));
                }
                SessionFactBody::ModelStarted { turn_id, .. } => {
                    self.turn_usage.entry(turn_id).or_default().started += 1;
                }
                SessionFactBody::ModelAttemptSettled {
                    turn_id,
                    effect_id,
                    attempt,
                    purpose,
                } => {
                    self.settled(&turn_id, seq, ms, effect_id, purpose, &attempt);
                    self.turn_usage.entry(turn_id).or_default().settle(usage);
                }
                SessionFactBody::ToolIntent {
                    turn_id,
                    effect_id,
                    name,
                    arguments,
                    origin,
                    ..
                } => {
                    let through = self
                        .reviews
                        .partition_point(|badge| badge.fact_anchor < seq);
                    let badge = self.reviews[..through].last().or(preceding);
                    tool_intents.insert(
                        (turn_id, effect_id),
                        ToolIntent::new(seq, name, arguments.into_value(), origin, badge),
                    );
                }
                SessionFactBody::ToolStarted {
                    turn_id, effect_id, ..
                } => {
                    if let Some(intent) = tool_intents.get_mut(&(turn_id, effect_id)) {
                        intent.started = true;
                    }
                }
                SessionFactBody::ToolResult {
                    turn_id,
                    effect_id,
                    result,
                    ..
                } => {
                    let key = (turn_id, effect_id);
                    let intent = tool_intents.remove(&key);
                    self.entries
                        .push(ToolIntent::result(intent, key.0, seq, ms, key.1, result));
                }
                SessionFactBody::TurnTerminal {
                    turn_id, outcome, ..
                } => {
                    self.running = false;
                    self.last_terminal_turn = Some(turn_id.clone());
                    self.turn_usage.entry(turn_id).or_default().end =
                        Some(ConversationTurnEnd::from_outcome(outcome, ms, reader));
                }
                other => self
                    .entries
                    .extend(ConversationEntryView::standalone(other, seq, ms)),
            }
        }
        self.finish_tools(tool_intents);
    }

    fn finish_tools(&mut self, tool_intents: HashMap<(TurnId, EffectId), ToolIntent>) {
        self.unmatched_tool_intents = tool_intents
            .into_iter()
            .filter_map(|((turn, effect), intent)| {
                self.turn_usage
                    .get(&turn)
                    .is_none_or(|part| part.end.is_none())
                    .then(|| intent.unmatched(turn, effect))
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{ModelAttemptLog, SessionFact, TurnOutcome};
    use rsi_tools_protocol::{ToolContent, ToolProgramRole, ToolResult, ToolResultIdentity};
    use serde_json::json;

    #[test]
    fn turn_triggers_preserve_recorded_sources_without_exposing_the_message() {
        use rsi_agent_session_protocol::{ActivationId, MessageAttribution, MessageId, SessionId};
        let check = |source, expected| {
            let row = ConversationEntryView::claimed(
                &TurnId::new("turn").unwrap(),
                1,
                2,
                source,
                vec![AgentMessageContent::Text {
                    text: "cancelled due to error in a background job".into(),
                }],
            )
            .unwrap();
            assert_eq!(
                row.notice,
                Some(ConversationNotice::Context { source: expected })
            );
            assert!(row.text.is_empty());
        };
        for (source, expected) in [
            (json!({"kind":"tool-jobs"}), ContextSource::Job),
            (json!({"kind":"schedule"}), ContextSource::Schedule),
            (json!({"kind":"team-message"}), ContextSource::Team),
            (json!({"kind":"plugin"}), ContextSource::Plugin),
            (json!({"kind":"webhook"}), ContextSource::Webhook),
            (
                json!({"kind":"webhook","provider":"github"}),
                ContextSource::Github,
            ),
            (json!({"kind":"unknown"}), ContextSource::Application),
        ] {
            check(
                InputMessageSource::Application {
                    message_id: MessageId::new("message").unwrap(),
                    attribution: Some(MessageAttribution {
                        id: "id".into(),
                        source,
                    }),
                },
                expected,
            );
        }
        for (outcome, expected) in [
            (
                ActivationOutcome::Completed { result: None },
                ContextSource::Completion,
            ),
            (
                ActivationOutcome::Failed {
                    code: "failure".into(),
                    message: "details".into(),
                },
                ContextSource::CompletionFailed,
            ),
            (
                ActivationOutcome::Cancelled,
                ContextSource::CompletionCancelled,
            ),
        ] {
            check(
                InputMessageSource::Completion {
                    message_id: MessageId::new("message").unwrap(),
                    child_session_id: SessionId::new("child").unwrap(),
                    activation_id: ActivationId::new("run").unwrap(),
                    outcome,
                },
                expected,
            );
        }
    }

    #[test]
    fn turn_outline_retains_masking_context_and_clips_the_visible_answer_only() {
        let number = std::num::NonZeroU64::new(1).unwrap();
        let question = format!("{} sk-{}", "q".repeat(42), "a1".repeat(20));
        let prompt = SessionFact::new(
            1,
            5,
            SessionFactBody::ImportedExchange {
                asked_at_ms: 3,
                title: None,
                question: question.clone(),
                reply: ImportedReply::Answer {
                    text: "答".repeat(123),
                    reasoning: Some("private reasoning".into()),
                },
            },
        )
        .unwrap();
        let item = TurnOutlineEntry::project(
            number,
            &rsi_agent_store_protocol::StoreTurnExcerpt {
                seq: 1,
                prompt: Some(prompt),
                response: None,
            },
        );
        assert_eq!(item.prompt, question);
        assert_eq!(item.response, format!("{}…", "答".repeat(119)));
        assert_eq!(snippet(["A\n  B", " C"], 5), "A B C");
        assert_eq!(snippet(["A B C"], 4), "A B…");
    }

    #[test]
    fn imported_rows_share_a_fact_but_never_a_model_effect_or_usage() {
        let facts = [
            ImportedReply::Answer {
                text: "answer".into(),
                reasoning: Some("thought".into()),
            },
            ImportedReply::Missing {},
            ImportedReply::Unfinished {},
            ImportedReply::Empty {},
            ImportedReply::Template {},
        ]
        .into_iter()
        .enumerate()
        .map(|(i, reply)| {
            let seq = i as u64 + 1;
            SessionFact::new(
                seq,
                seq * 2,
                SessionFactBody::ImportedExchange {
                    asked_at_ms: seq * 2 - 1,
                    title: None,
                    question: format!("question {seq}"),
                    reply,
                },
            )
            .unwrap()
        })
        .collect();
        let page = project_facts(true, 1, 6, 5, None, facts);
        assert!(!page.running && page.turn_usage.is_empty() && page.last_settled_seq.is_none());
        let rows = page.entries;
        assert_eq!(rows.len(), 9);
        assert!(rows.iter().all(|entry| entry.effect_id.is_none()));
        assert_eq!(rows[0].timestamp_ms, Some(1));
        assert_eq!(rows[1].timestamp_ms, Some(2));
        assert_eq!(rows[0].fact_seq, rows[1].fact_seq);
        assert_ne!(rows[0].role, rows[1].role);
        assert_eq!(rows[1].reasoning.as_deref(), Some("thought"));
        assert_eq!(rows[2].text, "question 2");
        assert_eq!(rows[3].text, "question 3");
        assert_eq!(rows[4].imported, Some(ImportedRow::Unfinished));
        assert_eq!(rows.iter().filter(|entry| entry.is_error).count(), 3);
    }

    #[test]
    fn notices_keep_source_coordinates_without_loading_a_summary_or_creating_a_turn() {
        let (turn, facts) = usage_facts();
        let SessionFactBody::ModelAttemptSettled { attempt, .. } =
            facts.into_iter().nth(2).unwrap().into_body()
        else {
            panic!()
        };
        let source = [
            SessionFactBody::ContextCompactionInstalled {
                turn_id: turn.clone(),
                effect_id: EffectId::new("summary").unwrap(),
                settlement_seq: 3,
            },
            SessionFactBody::StepEnded {
                turn_id: turn,
                step_id: rsi_agent_session_protocol::StepId::new("step").unwrap(),
                outcome: StepOutcome::MaxTokens,
            },
            SessionFactBody::ManualCompaction {
                command_id: rsi_agent_session_protocol::DomainRequestId::new("command").unwrap(),
                effect_id: EffectId::new("manual").unwrap(),
                event: ManualCompactionEvent::Settled { attempt },
            },
        ];
        let facts = source
            .into_iter()
            .enumerate()
            .map(|(i, body)| SessionFact::new(i as u64 + 4, 100, body).unwrap())
            .collect();
        let page = project_facts(true, 0, 6, 6, Some(4), facts);
        assert_eq!(page.entries.len(), 3);
        let entries = serde_json::to_value(&page.entries).unwrap();
        assert_eq!(
            entries[0]["notice"],
            json!({"kind":"compaction","summary_seq":3})
        );
        assert_eq!(entries[1]["notice"]["kind"], "max_tokens");
        assert_eq!(entries[2]["notice"]["kind"], "compact_command");
        let [request] = page.model_requests.as_slice() else {
            panic!()
        };
        assert_eq!(request.effect_id.as_str(), "manual");
        assert!(request.turn_id.is_none());
        assert_eq!(request.purpose, Some(ModelEventPurpose::ContextCompaction));
        assert!(entries[2].get("turn_id").is_none());
        assert!(page.entries.iter().all(|item| item.text.is_empty()));
        assert_eq!(page.last_settled_seq, None);
    }

    fn usage_facts() -> (TurnId, Vec<SessionFact>) {
        use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};
        let mut facts = Vec::new();
        let turn_id = TurnId::new("turn").unwrap();
        let mut push = |body| {
            let seq = facts.len() as u64 + 1;
            facts.push(SessionFact::new(seq, seq, body).unwrap());
        };
        push(
            serde_json::from_value(json!({
                "type":"turn_accepted","turn_id":"turn","text":"Count usage","model":null,
                "reasoning_effort":null,"sandbox":"workspace-write","require_approval":false
            }))
            .unwrap(),
        );
        for (id, purpose, cached) in [
            ("summary", ModelEventPurpose::ContextCompaction, None),
            ("answer", ModelEventPurpose::Conversation, Some(7)),
        ] {
            let effect_id = EffectId::new(id).unwrap();
            let usage = TokenUsage::new(10, 5, cached, None, Some(3)).unwrap();
            let attempt = ModelAttemptLog::from_events(
                [
                    (
                        0,
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: ContentStart::Text,
                        },
                    ),
                    (
                        1,
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::Text(id.into()),
                        },
                    ),
                    (1, LanguageEvent::ContentFinished { index: 0 }),
                    (1, LanguageEvent::Usage { usage }),
                    (
                        2,
                        LanguageEvent::Finished {
                            reason: FinishReason::Stop,
                            replay: None,
                        },
                    ),
                ],
                true,
            )
            .unwrap();
            push(SessionFactBody::ModelStarted {
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
            });
            push(SessionFactBody::ModelAttemptSettled {
                turn_id: turn_id.clone(),
                effect_id,
                attempt,
                purpose,
            });
        }
        push(SessionFactBody::TurnTerminal {
            turn_id: turn_id.clone(),
            outcome: TurnOutcome::Completed,
            result: None,
        });
        (turn_id, facts)
    }

    #[test]
    fn page_accounts_for_invisible_attempts_and_preserves_unknown_buckets() {
        let (turn_id, mut facts) = usage_facts();
        let tail = facts.split_off(4);
        let first = project_facts(true, 0, 5, 6, None, facts.clone());
        let last = project_facts(true, 0, 7, 6, Some(5), tail.clone());
        let [summary, start] = first.model_requests.as_slice() else {
            panic!()
        };
        assert_eq!(summary.purpose, Some(ModelEventPurpose::ContextCompaction));
        assert_eq!(
            (summary.seq, summary.started_seq, summary.settled_seq),
            (2, Some(2), Some(3))
        );
        assert_eq!(summary.first_output_ms, Some(1));
        assert_eq!(summary.elapsed_ms, Some(2));
        assert_eq!(
            summary.finish_reason,
            Some(rsi_ai_protocol::FinishReason::Stop)
        );
        assert!(summary.tokens.is_some());
        let [settled] = last.model_requests.as_slice() else {
            panic!()
        };
        assert_eq!(start.effect_id, settled.effect_id);
        assert_eq!((start.started_seq, start.settled_seq), (Some(4), None));
        assert_eq!((settled.started_seq, settled.settled_seq), (None, Some(5)));
        let before = &first.turn_usage[&turn_id];
        assert!(first.is_root && before.admitted_ms == Some(1) && before.end.is_none());
        assert_eq!((before.started, before.settled), (2, 1));
        let after = &last.turn_usage[&turn_id];
        assert_eq!(first.last_terminal_turn, None);
        assert_eq!(last.last_terminal_turn.as_ref(), Some(&turn_id));
        assert_eq!(after.admitted_ms, None);
        assert_eq!(after.end, Some(ConversationTurnEnd::Completed { at_ms: 6 }));
        assert_eq!((after.started, after.settled), (0, 1));
        facts.extend(tail);
        let page = project_facts(true, 0, 7, 6, None, facts);
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[1].text, "answer");
        assert_eq!(page.entries[1].turn_id.as_ref(), Some(&turn_id));
        assert_eq!(
            page.entries[1].effect_id.as_ref().map(EffectId::as_str),
            Some("answer")
        );
        let wire = serde_json::to_value(&page).unwrap();
        assert!(
            wire["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("id").is_none())
        );
        assert!(wire.get("settled_effects").is_none());
        assert_eq!(first.last_settled_seq, None);
        assert_eq!(last.last_settled_seq, Some(5));
        assert_eq!(page.last_settled_seq, Some(5));
        let row = &page.turn_usage[&turn_id];
        assert_eq!(
            row.tokens,
            Some(TokenUsage::new(20, 10, None, None, Some(6)).unwrap())
        );
        assert_eq!(wire["last_terminal_turn"], turn_id.as_str());
        let decoded: ConversationHistoryPage = serde_json::from_value(wire).unwrap();
        assert_eq!(decoded, page);
    }

    #[test]
    fn context_identifies_the_input_without_retaining_its_body_or_identity() {
        let row = ConversationEntryView::claimed(
            &TurnId::new("turn").unwrap(),
            42,
            17,
            InputMessageSource::SkillCatalog {
                sha256: "a".repeat(64),
            },
            vec![AgentMessageContent::Text {
                text: "available skills".into(),
            }],
        )
        .unwrap();
        assert_eq!(row.timestamp_ms, Some(17));
        assert!(row.text.is_empty());
        assert_eq!(
            serde_json::to_value(row.notice).unwrap(),
            json!({"kind":"context","source":"skill_catalog"})
        );
    }
    #[test]
    fn single_text_moves_the_body_and_separate_blocks_keep_the_original_prompt() {
        let text = "original".to_owned();
        let buffer = text.as_ptr();
        let (body, prompt, files) = claimed_content(vec![AgentMessageContent::Text { text }]);
        assert_eq!(body.as_ptr(), buffer);
        assert_eq!(prompt, None);
        assert!(files.is_empty());
        let part = |s: &str| AgentMessageContent::Text { text: s.to_owned() };
        assert_eq!(
            claimed_content(vec![part("a"), part(""), part("b")]),
            ("a\n\nb".to_owned(), Some("ab".to_owned()), vec![])
        );
        let id = rsi_media_protocol::MediaId::new("a".repeat(64)).unwrap();
        let file = rsi_media_protocol::FileRef::new(id, "map.png", 12).unwrap();
        let attachment = AgentMessageContent::File { file: file.clone() };
        assert_eq!(
            claimed_content(vec![attachment.clone()]),
            (
                "[map.png]".to_owned(),
                Some(String::new()),
                vec![file.clone()]
            )
        );
        assert_eq!(
            claimed_content(vec![
                part("left "),
                attachment.clone(),
                part("right"),
                attachment
            ]),
            (
                "left \n[map.png]\nright\n[map.png]".to_owned(),
                Some("left right".to_owned()),
                vec![file.clone(), file]
            )
        );
    }

    #[test]
    fn failed_turns_explain_the_category_without_the_diagnostic() {
        let turn_id = TurnId::new("failed").unwrap();
        let fact = SessionFact::new(
            1,
            1,
            SessionFactBody::TurnTerminal {
                turn_id: turn_id.clone(),
                outcome: TurnOutcome::Failed {
                    code: "provider.authentication".into(),
                    message: "private diagnostic".into(),
                },
                result: None,
            },
        )
        .unwrap();
        let page = project_facts(true, 0, 2, 1, None, vec![fact]);
        assert_eq!(
            serde_json::to_value(&page.turn_usage[&turn_id].end).unwrap(),
            serde_json::json!({"status":"failed","code":"provider.authentication"})
        );
    }

    #[test]
    fn diagnostic_visibility_is_per_reader_and_never_exposes_a_credential() {
        let turn_id = TurnId::new("failed").unwrap();
        for (code, message, visible) in [
            ("AUTH", "masked key xxx...yyy", false),
            ("ACCOUNT_TOKEN_INVALID", "masked key xxx...yyy", false),
            ("provider.server", "Bearer pretend-token", false),
            ("provider.protocol", "missing final provider event", true),
        ] {
            let fact = SessionFact::new(
                1,
                1,
                SessionFactBody::TurnTerminal {
                    turn_id: turn_id.clone(),
                    outcome: TurnOutcome::Failed {
                        code: code.into(),
                        message: message.into(),
                    },
                    result: None,
                },
            )
            .unwrap();
            assert_eq!(
                serde_json::to_string(&fact).unwrap().contains(message),
                visible
            );
            let owner = project_facts(true, 0, 2, 1, None, vec![fact.clone()]);
            let mut other = project_facts(true, 0, 2, 1, None, vec![]);
            other.project(vec![fact], None, ConversationReader::Other);
            assert!(
                !serde_json::to_string(&other)
                    .unwrap()
                    .contains("diagnostic")
            );
            assert_eq!(
                serde_json::to_string(&owner).unwrap().contains(message),
                visible
            );
        }
    }

    #[test]
    fn branch_availability_matches_the_store_for_all_eight_turn_states() {
        use rsi_agent_session_protocol::TurnOutcome::*;
        let id = TurnId::new("cut").unwrap();
        for (outcome, expected) in [
            (None, false),
            (Some(Completed), true),
            (Some(Cancelled), true),
            (Some(Blocked), true),
            (Some(MaxTokens), true),
            (
                Some(Failed {
                    code: "provider.server".into(),
                    message: "Unavailable".into(),
                }),
                true,
            ),
            (
                Some(PartialFailed {
                    code: "image.failed".into(),
                    message: "Partial".into(),
                    media: vec![
                        rsi_media_protocol::MediaRef::new(
                            rsi_media_protocol::MediaId::new("a".repeat(64)).unwrap(),
                            "image/png",
                            1,
                            1,
                            1,
                        )
                        .unwrap(),
                    ],
                }),
                true,
            ),
            (
                Some(Interrupted {
                    effect: None,
                    reason: "restart".into(),
                }),
                false,
            ),
        ] {
            let facts = outcome
                .map(|outcome| {
                    assert_eq!(outcome.branchable(), expected);
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnTerminal {
                            turn_id: id.clone(),
                            outcome,
                            result: None,
                        },
                    )
                    .unwrap()
                })
                .into_iter()
                .collect();
            let page = project_facts(true, 0, 2, 1, None, facts);
            let end = page.turn_usage.get(&id).and_then(|row| row.end.as_ref());
            assert_eq!(page.last_terminal_turn.as_ref(), end.map(|_| &id));
            assert_eq!(end.is_some_and(ConversationTurnEnd::branchable), expected);
        }
    }

    #[test]
    fn filtered_window_uses_the_scan_cursor_even_without_a_visible_entry() {
        let window = rsi_agent_store_protocol::StoreConversationFactWindow {
            preceding_review: None,
            reviews: Vec::new(),
            earlier_turns: 0,
            latest_has_open_turn: Some(true),
            pending: Vec::new(),
            inbox_paused: false,
            durable_control_seq: 2,
            durable_seq: 12,
            before_seq: 13,
            has_more: true,
            first_scanned_seq: Some(8),
            facts: Vec::new(),
        };
        let page = project_conversation_window(window, true, ConversationReader::HostOwner);
        assert!(page.running);
        assert!(page.entries.is_empty());
        let wire = serde_json::to_value(&page).unwrap();
        assert_eq!(wire["next_before_seq"], 8);
        assert!(wire.get("has_more").is_none());
    }

    #[test]
    fn incomplete_usage_cannot_turn_into_a_partial_total() {
        for first in [None, TokenUsage::new(u64::MAX, 0, None, None, None).ok()] {
            let mut part = ConversationTurnUsage::default();
            part.settle(first);
            part.settle(Some(TokenUsage::new(1, 0, None, None, None).unwrap()));
            part.settle(Some(TokenUsage::default()));
            assert_eq!(part.settled, 3);
            assert_eq!(part.tokens, None);
        }
    }

    #[test]
    fn history_moves_view_elements_and_omits_live_bindings() {
        let origin = || ToolOrigin::Program {
            parent_effect_id: EffectId::new("coordinator").unwrap(),
            ordinal: 1,
        };
        let project =
            |args| ToolIntent::new(1, "ui_mount".into(), args, origin(), None).historical_surface;
        let args = json!({
            "kind":"declarative", "surface_id":"report", "actions":{"button":{}},
            "view":{"elements":[{"kind":"text","text":"ready"}],"unknown":4,"title":"Results"}
        });
        let buffer = args["view"]["elements"].as_array().unwrap().as_ptr();
        let summary = project(args).unwrap();
        assert_eq!(
            summary,
            json!({
                "kind":"declarative","surfaceId":"report",
                "view":{"title":"Results","elements":[{"kind":"text","text":"ready"}]}
            })
        );
        assert_eq!(
            buffer,
            summary["view"]["elements"].as_array().unwrap().as_ptr()
        );

        for (title, want) in [("  Panel  ", "Panel"), ("   ", "report")] {
            let sandbox = json!({"kind":"sandbox_esm","surface_id":"report","title":title,
                "module_js":"private","props":{"data":14},"capabilities":["copy_text"]});
            assert_eq!(
                project(sandbox),
                Some(json!({"kind":"sandbox_esm","surfaceId":"report","title":want}))
            );
        }
        for invalid in [
            json!({"kind":"sandbox_esm","surface_id":""}),
            json!({"kind":"declarative","surface_id":"v","view":{"title":"Broken","elements":null}}),
            json!({"kind":"declarative","surface_id":"v","view":{"title":0,"elements":[]}}),
        ] {
            assert!(project(invalid).is_none());
        }
    }

    #[test]
    fn question_labels_keep_the_order_without_options_or_partial_utf8() {
        let mut args = json!({"questions":[
            {"id":"one","prompt":"Which branch?","options":["canary"]},
            {"id":"two","prompt":"界".repeat(180)}
        ]});
        let labels = ConversationToolMeta::take("ask_user", &mut args);
        assert_eq!(
            serde_json::to_value(labels).unwrap(),
            json!({
                "prompts":["Which branch?",format!("{}…","界".repeat(169))]
            })
        );
        assert!(args["questions"][0].get("prompt").is_none());
        assert_eq!(args["questions"][0]["options"][0], "canary");
        for prompts in [
            json!([]),
            json!([{"prompt":"a"},{}]),
            json!([{"prompt":" "}]),
            json!([{"prompt":"a"},{"prompt":"b"},{"prompt":"c"},{"prompt":"d"}]),
        ] {
            assert_eq!(
                ConversationToolMeta::take("ask_user", &mut json!({"questions":prompts})),
                None
            );
        }
    }

    #[test]
    fn tool_metadata_moves_only_the_selected_display_field() {
        let mut args = json!({"task_name":"Run tests","message":"private details"});
        let meta = ConversationToolMeta::take("subagent_fork", &mut args).unwrap();
        assert_eq!(
            serde_json::to_value(meta).unwrap(),
            json!({"taskName":"Run tests"})
        );
        assert_eq!(args, json!({"message":"private details"}));
        let label = "测".repeat(600);
        let mut args = json!({"description":label,"code":"return 42"});
        let Some(ConversationToolMeta::Description(text)) =
            ConversationToolMeta::take("run_code", &mut args)
        else {
            panic!()
        };
        assert_eq!(text, "测".repeat(170));
        assert_eq!(args, json!({"code":"return 42"}));
        assert_eq!(ConversationToolMeta::take("plugin", &mut args), None);
        let mut args = json!({"input":"draft.odt","output":"temp.pdf"});
        assert_eq!(
            ConversationToolMeta::take("document_convert", &mut args),
            Some(ConversationToolMeta::Path("draft.odt".into()))
        );
        let mut args = json!({"name":"workspace-review","description":"unrelated"});
        assert_eq!(
            ConversationToolMeta::take("skill", &mut args),
            Some(ConversationToolMeta::Description("workspace-review".into()))
        );
    }

    fn identity(id: &str) -> ToolResultIdentity {
        ToolResultIdentity::new("owner", id, id, "b".repeat(64)).unwrap()
    }
    fn project_facts(
        is_root: bool,
        durable_control_seq: u64,
        before_seq: u64,
        durable_seq: u64,
        next_before_seq: Option<u64>,
        facts: Vec<SessionFact>,
    ) -> ConversationHistoryPage {
        project_conversation_window(
            rsi_agent_store_protocol::StoreConversationFactWindow {
                preceding_review: None,
                reviews: Vec::new(),
                earlier_turns: 0,
                latest_has_open_turn: None,
                pending: Vec::new(),
                inbox_paused: false,
                durable_control_seq,
                before_seq,
                durable_seq,
                has_more: next_before_seq.is_some(),
                first_scanned_seq: next_before_seq,
                facts,
            },
            is_root,
            ConversationReader::HostOwner,
        )
    }

    fn intent(seq: u64, id: &str, name: &str) -> SessionFact {
        SessionFact::new(
            seq,
            seq,
            SessionFactBody::ToolIntent {
                turn_id: TurnId::new("turn").unwrap(),
                effect_id: EffectId::new(id).unwrap(),
                origin: ToolOrigin::Program {
                    parent_effect_id: EffectId::new("coordinator").unwrap(),
                    ordinal: u32::try_from(seq).unwrap(),
                },
                program_role: ToolProgramRole::Callable,
                identity: identity(id),
                name: name.into(),
                arguments: json!({"kind":"sandbox_esm","surface_id":"view","title":"Preview"})
                    .try_into()
                    .unwrap(),
                approval: None,
                parallel_safe: false,
            },
        )
        .unwrap()
    }

    #[test]
    fn auto_rejection_is_a_failure_row_without_intent_or_mounted_surface() {
        use rsi_agent_session_protocol::{ToolRejection, auto_review::Failure};
        let fact = SessionFact::new(
            1, 2, SessionFactBody::ToolRejected {
                turn_id: TurnId::new("turn").unwrap(),
                effect_id: EffectId::new("call").unwrap(),
                origin: ToolOrigin::Model { effect_id: EffectId::new("model").unwrap() },
                name: "ui_mount".into(),
                arguments: json!({"kind":"sandbox_esm","surface_id":"view","title":"Preview", "code":"private"}).try_into().unwrap(),
                program_role: ToolProgramRole::Callable,
                identity: identity("call"),
                additional_contexts: vec![],
                rejection: ToolRejection::AutoReview {code: Failure::Stopped,reason: "Another call was denied".into()},
            },
        ).unwrap();
        let page = project_facts(true, 0, 2, 1, None, vec![fact]);
        assert!(page.unmatched_tool_intents.is_empty());
        let entry = &page.entries[0];
        assert_eq!(entry.tool_name.as_deref(), Some("ui_mount"));
        assert_eq!(entry.review_failure, Some(Failure::Stopped));
        assert!(entry.is_error && entry.historical_surface.is_none() && entry.intent_seq.is_none());
        assert_eq!(entry.text, "Another call was denied");
        assert!(!serde_json::to_string(entry).unwrap().contains("private"));
    }

    #[test]
    fn review_decisions_follow_only_the_exact_model_origin() {
        let source = EffectId::new("response").unwrap();
        let badge = Badge {
            source: source.clone(),
            fact_anchor: 4,
            decision: Decision::Exempt,
        };
        let call =
            |origin| ToolIntent::new(5, "read".into(), json!({}), origin, Some(&badge)).review;
        assert_eq!(
            call(ToolOrigin::Model {
                effect_id: source.clone()
            }),
            Some(Decision::Exempt)
        );
        assert_eq!(
            call(ToolOrigin::Model {
                effect_id: EffectId::new("other").unwrap()
            }),
            None
        );
        assert_eq!(
            call(ToolOrigin::Program {
                parent_effect_id: source,
                ordinal: 1
            }),
            None
        );
    }

    #[test]
    fn pending_tool_intents_track_start_and_cancellation() {
        let turn = TurnId::new("turn").unwrap();
        let terminal = SessionFact::new(
            2,
            2,
            SessionFactBody::TurnTerminal {
                turn_id: turn.clone(),
                outcome: TurnOutcome::Cancelled,
                result: None,
            },
        )
        .unwrap();
        let closed = project_facts(
            true,
            0,
            3,
            2,
            None,
            vec![intent(1, "a", "ui_mount"), terminal],
        );
        assert!(closed.unmatched_tool_intents.is_empty());

        let started = SessionFact::new(
            2,
            2,
            SessionFactBody::ToolStarted {
                turn_id: turn.clone(),
                effect_id: EffectId::new("a").unwrap(),
                identity: identity("a"),
            },
        )
        .unwrap();
        let running = project_facts(true, 0, 3, 2, None, vec![intent(1, "a", "bash"), started]);
        assert!(running.unmatched_tool_intents[0].started);
    }

    #[test]
    fn page_moves_settled_tool_output_and_returns_only_unmatched_intents() {
        let turn = TurnId::new("turn").unwrap();
        let read = intent(1, "a", "read_file");
        let mount = intent(2, "b", "ui_mount");
        let result = ToolResult::new(
            json!("file unreadable"),
            vec![ToolContent::Text {
                text: "permission denied".into(),
            }],
            true,
        )
        .unwrap();
        let wire = serde_json::to_value(&result).unwrap();
        let result = Arc::new(result);
        let settled = SessionFact::new(
            3,
            3,
            SessionFactBody::ToolResult {
                turn_id: turn,
                effect_id: EffectId::new("a").unwrap(),
                identity: identity("a"),
                result: result.clone(),
                conclusion: None,
            },
        )
        .unwrap();
        let page = project_facts(false, 0, 4, 3, None, vec![read, mount, settled]);
        assert!(!page.is_root);
        let [entry] = page.entries.as_slice() else {
            panic!("expected one result")
        };
        let origin = |ordinal| {
            Some(ConversationSubcall {
                parent_effect_id: EffectId::new("coordinator").unwrap(),
                ordinal,
            })
        };
        assert_eq!((entry.intent_seq, entry.fact_seq), (Some(1), 3));
        assert_eq!(entry.timestamp_ms, Some(3));
        assert_eq!(entry.subcall, origin(1));
        assert!(entry.is_error);
        assert_eq!(entry.tool_name.as_deref(), Some("read_file"));
        let outcome = entry.tool_result.as_ref().unwrap();
        assert!(Arc::ptr_eq(outcome, &result));
        assert_eq!(serde_json::to_value(outcome).unwrap(), wire);
        let [pending] = page.unmatched_tool_intents.as_slice() else {
            panic!("expected one intent")
        };
        assert!(!pending.started);
        assert_eq!(pending.intent_seq, 2);
        assert_eq!(pending.turn_id.as_str(), "turn");
        assert_eq!(pending.effect_id.as_str(), "b");
        assert_eq!(pending.subcall, origin(2));
        assert_eq!(
            pending.historical_surface,
            Some(json!({"kind":"sandbox_esm","surfaceId":"view","title":"Preview"}))
        );
    }
}
