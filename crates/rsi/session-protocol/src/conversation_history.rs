//! Server-derived conversation transcript projection for fast Chat and Trajectory open.

use crate::SessionHistoryPage;
use rsi_agent_session_protocol::{
    AgentMessageContent, EffectId, InputMessageSource, ModelEventPurpose, SessionFactBody,
    ToolOrigin,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

/// One projected visible conversation entry derived from durable Session Facts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationEntryView {
    /// Stable display entry identifier (`user-<seq>`, `assistant-<effect_id>`, `tool-<seq>`).
    pub id: String,
    /// Display role.
    pub role: ConversationEntryRole,
    /// Owning Turn identifier when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Owning effect identifier for assistant and tool entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<String>,
    /// Authoritative local Fact sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact_seq: Option<u64>,
    /// Fact timestamp in Unix milliseconds for user and assistant entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<u64>,
    /// Originating human message ID when claimed from the inbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Assembled visible display text.
    pub text: String,
    /// Plain prompt text when distinct from attachment-annotated display text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,
    /// Assembled visible reasoning text when nonempty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Registered Tool name for tool entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Recorded parent and admission order of a Program subcall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcall: Option<ConversationSubcall>,
    /// Original bounded tool outcome for tool entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<rsi_tools_protocol::ToolResult>,
    /// Read-only historical `ui_mount` surface summary when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_surface: Option<serde_json::Value>,
    /// Whether the tool result ended in an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// Tool intent metadata carried only when its `ToolResult` lies in a later page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationToolIntentView {
    /// Tool effect identifier.
    pub effect_id: String,
    /// Registered Tool name.
    pub name: String,
    /// Recorded parent and admission order, carried across page boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcall: Option<ConversationSubcall>,
    /// Historical `ui_mount` surface summary when `name == "ui_mount"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub historical_surface: Option<serde_json::Value>,
}

/// Server-derived conversation page with exact `(durable_seq, durable_control_seq)` watermarks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationHistoryPage {
    /// Durable control watermark paired with `durable_seq`.
    pub durable_control_seq: u64,
    /// Exclusive upper bound used for this backward scan.
    pub before_seq: u64,
    /// Durable Fact watermark at snapshot capture.
    pub durable_seq: u64,
    /// Whether earlier local Facts remain before this page.
    pub has_more: bool,
    /// Exact backward cursor to request the preceding page when `has_more` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before_seq: Option<u64>,
    /// Whether a durable Turn is open at the end of this scanned window.
    pub running: bool,
    /// Last terminal Turn observed within this scanned window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_terminal_turn: Option<String>,
    /// Settled conversation-purpose model effect IDs in this page for live reconciliation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settled_effects: Vec<String>,
    /// Tool intents in this page whose matching `ToolResult` was not in this same page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched_tool_intents: Vec<ConversationToolIntentView>,
    /// Ordered visible transcript entries derived from the scanned Fact window.
    pub entries: Vec<ConversationEntryView>,
}

fn extract_historical_surface(args: &serde_json::Value) -> Option<serde_json::Value> {
    let obj = args.as_object()?;
    let surface_id = obj.get("surface_id")?.as_str()?;
    if surface_id.is_empty() {
        return None;
    }
    match obj.get("kind").and_then(serde_json::Value::as_str)? {
        "declarative" => {
            let raw_view = obj.get("view")?.as_object()?;
            let title = raw_view.get("title")?.as_str()?;
            let elements = raw_view.get("elements")?.as_array()?;
            Some(serde_json::json!({
                "kind": "declarative",
                "surfaceId": surface_id,
                "view": {
                    "title": title,
                    "elements": elements,
                },
            }))
        }
        "sandbox_esm" => {
            let title = obj
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(surface_id);
            Some(serde_json::json!({
                "kind": "sandbox_esm",
                "surfaceId": surface_id,
                "title": title,
            }))
        }
        _ => None,
    }
}

/// Projects one validated raw [`SessionHistoryPage`] into a compact [`ConversationHistoryPage`].
#[must_use]
pub fn project_history_page(page: SessionHistoryPage) -> ConversationHistoryPage {
    project_facts(
        page.durable_control_seq,
        page.before_seq,
        page.durable_seq,
        page.has_more,
        page.has_more
            .then(|| {
                page.facts
                    .first()
                    .map(rsi_agent_session_protocol::SessionFact::seq)
            })
            .flatten(),
        page.facts,
    )
}

/// Projects a filtered Store conversation window into a compact [`ConversationHistoryPage`].
#[must_use]
pub fn project_conversation_window(
    window: rsi_agent_store_protocol::StoreConversationFactWindow,
) -> ConversationHistoryPage {
    project_facts(
        window.durable_control_seq,
        window.before_seq,
        window.durable_seq,
        window.has_more,
        window
            .has_more
            .then_some(window.first_scanned_seq)
            .flatten(),
        window.facts,
    )
}

fn project_facts(
    durable_control_seq: u64,
    before_seq: u64,
    durable_seq: u64,
    has_more: bool,
    next_before_seq: Option<u64>,
    facts: Vec<rsi_agent_session_protocol::SessionFact>,
) -> ConversationHistoryPage {
    let mut entries = Vec::new();
    let mut settled_effects = Vec::new();
    let mut tool_intents = HashMap::new();
    let mut running = false;
    let mut last_terminal_turn = None;

    for fact in facts {
        let seq = fact.seq();
        let ms = fact.timestamp_ms();
        match fact.into_body() {
            SessionFactBody::TurnAccepted { turn_id, text, .. } => {
                running = true;
                if !text.is_empty() {
                    entries.push(ConversationEntryView {
                        id: format!("user-{seq}"),
                        role: ConversationEntryRole::User,
                        turn_id: Some(turn_id.as_str().to_owned()),
                        effect_id: None,
                        fact_seq: Some(seq),
                        timestamp_ms: Some(ms),
                        message_id: None,
                        text,
                        prompt_text: None,
                        reasoning: None,
                        tool_name: None,
                        tool_result: None,
                        subcall: None,
                        historical_surface: None,
                        is_error: false,
                    });
                }
            }
            SessionFactBody::MessageTurnAccepted { .. } => {
                running = true;
            }
            SessionFactBody::InputMessageClaimed {
                turn_id,
                source,
                content,
                ..
            } => {
                running = true;
                if let InputMessageSource::Human { message_id, .. } = source {
                    let mut text_parts = Vec::with_capacity(content.len());
                    let mut prompt_text = String::new();
                    for block in content {
                        match block {
                            AgentMessageContent::Text { text } => {
                                prompt_text.push_str(&text);
                                text_parts.push(text);
                            }
                            AgentMessageContent::File { file } => {
                                let name = file.name();
                                let label = if name.is_empty() { "attachment" } else { name };
                                text_parts.push(format!("[{label}]"));
                            }
                            AgentMessageContent::Image { .. }
                            | AgentMessageContent::Reference { .. } => {}
                        }
                    }
                    let joined = text_parts.join("\n");
                    if !joined.is_empty() {
                        let distinct_prompt = (prompt_text != joined).then_some(prompt_text);
                        entries.push(ConversationEntryView {
                            id: format!("user-{seq}"),
                            role: ConversationEntryRole::User,
                            turn_id: Some(turn_id.as_str().to_owned()),
                            effect_id: None,
                            fact_seq: Some(seq),
                            timestamp_ms: Some(ms),
                            message_id: Some(message_id.as_str().to_owned()),
                            text: joined,
                            prompt_text: distinct_prompt,
                            reasoning: None,
                            tool_name: None,
                            tool_result: None,
                            subcall: None,
                            historical_surface: None,
                            is_error: false,
                        });
                    }
                }
            }
            SessionFactBody::ModelAttemptSettled {
                turn_id,
                effect_id,
                attempt,
                purpose,
            } if purpose == ModelEventPurpose::Conversation => {
                let effect_str = effect_id.as_str().to_owned();
                settled_effects.push(effect_str.clone());
                let (text, reasoning) = attempt
                    .extract_visible_text_and_reasoning()
                    .unwrap_or_default();
                if !text.is_empty() || !reasoning.is_empty() {
                    entries.push(ConversationEntryView {
                        id: format!("assistant-{effect_str}"),
                        role: ConversationEntryRole::Assistant,
                        turn_id: Some(turn_id.as_str().to_owned()),
                        effect_id: Some(effect_str),
                        fact_seq: Some(seq),
                        timestamp_ms: Some(ms),
                        message_id: None,
                        text,
                        prompt_text: None,
                        reasoning: (!reasoning.is_empty()).then_some(reasoning),
                        tool_name: None,
                        tool_result: None,
                        subcall: None,
                        historical_surface: None,
                        is_error: false,
                    });
                }
            }
            SessionFactBody::ToolIntent {
                effect_id,
                name,
                arguments,
                origin,
                ..
            } => {
                let subcall = match origin {
                    ToolOrigin::Program {
                        parent_effect_id,
                        ordinal,
                    } => Some(ConversationSubcall {
                        parent_effect_id,
                        ordinal,
                    }),
                    ToolOrigin::Model { .. } => None,
                };
                let surface = (name == "ui_mount")
                    .then(|| extract_historical_surface(&arguments))
                    .flatten();
                tool_intents.insert(effect_id, (name, surface, subcall));
            }
            SessionFactBody::ToolResult {
                turn_id,
                effect_id,
                result,
                ..
            } => {
                let (tool_name, surface, subcall) = tool_intents
                    .remove(&effect_id)
                    .unwrap_or_else(|| ("tool".to_owned(), None, None));
                let is_error = result.is_error;
                let historical_surface = if is_error { None } else { surface };
                entries.push(ConversationEntryView {
                    id: format!("tool-{seq}"),
                    role: ConversationEntryRole::Tool,
                    turn_id: Some(turn_id.as_str().to_owned()),
                    effect_id: Some(effect_id.as_str().to_owned()),
                    fact_seq: Some(seq),
                    timestamp_ms: None,
                    message_id: None,
                    text: String::new(),
                    prompt_text: None,
                    reasoning: None,
                    tool_name: Some(tool_name),
                    tool_result: Some(result),
                    subcall,
                    historical_surface,
                    is_error,
                });
            }
            SessionFactBody::TurnTerminal { turn_id, .. } => {
                running = false;
                last_terminal_turn = Some(turn_id.as_str().to_owned());
            }
            _ => {}
        }
    }

    let unmatched_tool_intents = tool_intents
        .into_iter()
        .map(
            |(effect_id, (name, historical_surface, subcall))| ConversationToolIntentView {
                effect_id: effect_id.as_str().to_owned(),
                name,
                subcall,
                historical_surface,
            },
        )
        .collect();

    ConversationHistoryPage {
        durable_control_seq,
        before_seq,
        durable_seq,
        has_more,
        next_before_seq,
        running,
        last_terminal_turn,
        settled_effects,
        unmatched_tool_intents,
        entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{SessionFact, TurnId};
    use rsi_tools_protocol::{ToolContent, ToolProgramRole, ToolResult, ToolResultIdentity};
    use serde_json::json;

    #[test]
    fn page_moves_settled_tool_output_and_returns_only_unmatched_intents() {
        let turn = TurnId::new("turn").unwrap();
        let identity = |id: &str| ToolResultIdentity::new("owner", id, id, "b".repeat(64)).unwrap();
        let intent = |seq, id: &str, name: &str| {
            SessionFact::new(
                seq,
                seq,
                SessionFactBody::ToolIntent {
                    turn_id: turn.clone(),
                    effect_id: EffectId::new(id).unwrap(),
                    origin: ToolOrigin::Program {
                        parent_effect_id: EffectId::new("coordinator").unwrap(),
                        ordinal: u32::try_from(seq).unwrap(),
                    },
                    program_role: ToolProgramRole::Callable,
                    identity: identity(id),
                    name: name.into(),
                    arguments: json!({"kind":"sandbox_esm","surface_id":"view","title":"Preview"}),
                    approval: None,
                    parallel_safe: false,
                },
            )
            .unwrap()
        };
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
        let buffer = result.value.as_str().unwrap().as_ptr();
        let settled = SessionFact::new(
            3,
            3,
            SessionFactBody::ToolResult {
                turn_id: turn,
                effect_id: EffectId::new("a").unwrap(),
                identity: identity("a"),
                result,
                conclusion: None,
            },
        )
        .unwrap();
        let page = project_facts(0, 4, 3, false, None, vec![read, mount, settled]);
        let [entry] = page.entries.as_slice() else {
            panic!("expected one result")
        };
        let origin = |ordinal| {
            Some(ConversationSubcall {
                parent_effect_id: EffectId::new("coordinator").unwrap(),
                ordinal,
            })
        };
        assert_eq!(entry.subcall, origin(1));
        assert!(entry.is_error);
        assert_eq!(entry.tool_name.as_deref(), Some("read_file"));
        let outcome = entry.tool_result.as_ref().unwrap();
        assert_eq!(outcome.value.as_str().unwrap().as_ptr(), buffer);
        assert_eq!(serde_json::to_value(outcome).unwrap(), wire);
        let [pending] = page.unmatched_tool_intents.as_slice() else {
            panic!("expected one intent")
        };
        assert_eq!(pending.effect_id, "b");
        assert_eq!(pending.subcall, origin(2));
        assert_eq!(
            pending.historical_surface,
            Some(json!({"kind":"sandbox_esm","surfaceId":"view","title":"Preview"}))
        );
    }
}
