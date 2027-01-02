//! Read-only transcript windows from the exact ancestors selected by a child.
use super::{Result, SessionError, SessionHeader, SessionStore, map_store_error};
use rsi_agent_session_protocol::{ImportedReply, ModelEventPurpose, SessionFact, SessionFactBody};
use rsi_agent_store_protocol::{InheritedReadError, capture_inherited_intervals};
use rsi_conversation::InputPart;
use rsi_session_protocol::{
    ImportedRow, InheritedCursor, InheritedMessage, InheritedPage, InheritedRole,
};

const PAGE_FACTS: usize = 32;
const DISPLAY_BYTES: usize = 64 * 1024;

pub(super) async fn read(
    store: &dyn SessionStore,
    header: &SessionHeader,
    cursor: InheritedCursor,
) -> Result<InheritedPage> {
    let intervals =
        capture_inherited_intervals(store, header)
            .await
            .map_err(|error| match error {
                InheritedReadError::Store(error) => map_store_error(error),
                other => SessionError::Invalid(other.to_string()),
            })?;
    let mut selected = intervals
        .iter()
        .rev()
        .map(|row| &row.access)
        .filter(|access| access.origin().effective_turns != 0);
    let invalid = || SessionError::Invalid("cursor is outside the inherited history".into());
    let Some(access) = selected.nth(cursor.interval) else {
        if cursor.interval == 0 && cursor.before.is_none() {
            return Ok(InheritedPage {
                source: None,
                messages: vec![],
                earlier: None,
            });
        }
        return Err(invalid());
    };
    let origin = access.origin();
    let end = origin
        .resolved_fact_seq
        .checked_add(1)
        .ok_or_else(invalid)?;
    let before = cursor.before.unwrap_or(end);
    if before > end || before <= origin.resolved_after_seq + 1 {
        return Err(invalid());
    }
    let count = usize::try_from((before - origin.resolved_after_seq - 1).min(PAGE_FACTS as u64))
        .expect("page count fits usize");
    let id = &origin.parent_session_id;
    let facts = store
        .read_inherited_facts(
            access,
            rsi_agent_store_protocol::InheritedCursor::Before(before),
            count,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .map_err(map_store_error)?;
    let first = facts.first().ok_or_else(invalid)?.seq();
    if first <= origin.resolved_after_seq
        || facts.last().is_none_or(|fact| fact.seq() != before - 1)
    {
        return Err(invalid());
    }
    let earlier = if first > origin.resolved_after_seq + 1 {
        Some(InheritedCursor {
            before: Some(first),
            ..cursor
        })
    } else {
        selected.next().map(|_| InheritedCursor {
            interval: cursor.interval + 1,
            before: None,
        })
    };
    let mut messages = Vec::new();
    for fact in &facts {
        if let SessionFactBody::ImportedExchange {
            question, reply, ..
        } = fact.body()
        {
            imported(&mut messages, fact.seq(), question, reply);
        } else if let Some(message) =
            message(store, access, origin.resolved_after_seq, fact, &facts).await?
        {
            messages.push(message);
        }
    }
    Ok(InheritedPage {
        source: Some(id.clone()),
        messages,
        earlier,
    })
}

fn imported(messages: &mut Vec<InheritedMessage>, seq: u64, question: &str, reply: &ImportedReply) {
    let mut push = |kind: ImportedRow, text: &str, reasoning: &str| {
        let mut entry = InheritedMessage {
            seq,
            role: if kind == ImportedRow::Question {
                InheritedRole::User
            } else {
                InheritedRole::Assistant
            },
            text: String::new(),
            reasoning: String::new(),
            truncated: false,
            imported: Some(kind),
            is_error: kind.notice().is_some(),
        };
        entry.truncated = append_part(&mut entry.text, text);
        entry.truncated |= append_part(&mut entry.reasoning, reasoning);
        messages.push(entry);
    };
    push(ImportedRow::Question, question, "");
    if let Some(kind) = ImportedRow::reply(reply) {
        match reply {
            ImportedReply::Answer { text, reasoning } => {
                push(kind, text, reasoning.as_deref().unwrap_or_default());
            }
            _ => push(kind, kind.notice().expect("omitted reply"), ""),
        }
    }
}

async fn message(
    store: &dyn SessionStore,
    access: &rsi_agent_store_protocol::InheritedAccess,
    after: u64,
    fact: &SessionFact,
    facts: &[SessionFact],
) -> Result<Option<InheritedMessage>> {
    let invalid =
        || SessionError::Invalid("input claim is outside the inherited preparation".into());
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut truncated = false;
    let mut is_error = false;
    let role = match fact.body() {
        SessionFactBody::StepInputsPrepared { .. } => {
            let original = |seq| async move {
                if seq <= after || seq >= fact.seq() {
                    return Err(invalid());
                }
                Ok(store
                    .read_inherited_facts(
                        access,
                        rsi_agent_store_protocol::InheritedCursor::After(seq - 1),
                        1,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                    )
                    .await
                    .map_err(map_store_error)?
                    .pop())
            };
            rsi_conversation::visit_inputs(
                fact,
                |seq| {
                    facts
                        .binary_search_by_key(&seq, SessionFact::seq)
                        .ok()
                        .map(|n| &facts[n])
                },
                original,
                invalid,
                |input| {
                    if input.is_human() {
                        for (_, part) in input.parts() {
                            let part_text = match part {
                                InputPart::Text(value) => value,
                                InputPart::File(file) => file.name(),
                                InputPart::Image(media, _) => media.mime(),
                            };
                            if append_part(&mut text, part_text) {
                                truncated = true;
                                return std::ops::ControlFlow::Break(());
                            }
                        }
                    }
                    std::ops::ControlFlow::Continue(())
                },
            )
            .await?;
            InheritedRole::User
        }
        SessionFactBody::ModelAttemptSettled {
            attempt,
            purpose: ModelEventPurpose::Conversation,
            ..
        } => {
            (text, reasoning, truncated) = attempt.visible_text_prefixes(DISPLAY_BYTES, true);
            InheritedRole::Assistant
        }
        SessionFactBody::ToolResult { result, .. } => {
            is_error = result.is_error;
            truncated = result.content.iter().any(|part| {
                append_part(
                    &mut text,
                    match part {
                        rsi_tools_protocol::ToolContent::Text { text } => text,
                        rsi_tools_protocol::ToolContent::Image { media } => media.mime(),
                    },
                )
            });
            if text.is_empty() && !result.value.is_null() {
                let window = rsi_conversation::FieldWindow::json(&result.value, 0, DISPLAY_BYTES)
                    .map_err(|error| SessionError::Backend(error.to_string()))?;
                text = window.text;
                truncated = window.more;
            }
            InheritedRole::Tool
        }
        _ => return Ok(None),
    };
    Ok(
        (!text.is_empty() || !reasoning.is_empty() || role == InheritedRole::Tool).then_some(
            InheritedMessage {
                seq: fact.seq(),
                text,
                reasoning,
                role,
                imported: None,
                truncated,
                is_error,
            },
        ),
    )
}
fn append_part(target: &mut String, value: &str) -> bool {
    if !target.is_empty() {
        if target.len() == DISPLAY_BYTES {
            return true;
        }
        target.push('\n');
    }
    let take = value.floor_char_boundary(value.len().min(DISPLAY_BYTES - target.len()));
    target.push_str(&value[..take]);
    take != value.len()
}
