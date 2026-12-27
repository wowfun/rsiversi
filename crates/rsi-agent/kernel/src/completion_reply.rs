//! Bounded public reply projection for an exact child's ordinary completion.
use super::*;
use rsi_ai_protocol::{ContentBlock, FinishReason, LanguageAssembler, LanguageEvent};
const SCAN_BYTES: usize = 4 * 1024 * 1024;
const REPLY_BYTES: usize = rsi_agent_session_protocol::MAXIMUM_COMPLETION_MESSAGE_BYTES;
const SCAN_PAGES: usize = 128;

pub(super) async fn read(
    inner: &KernelInner,
    session: &SessionId,
    turn: &TurnId,
    through: u64,
) -> Option<String> {
    match read_projection(inner, session, turn, through).await {
        Ok(reply) => reply,
        Err(_) => Some(
            "[Child reply omitted: its history could not be read. Inspect the child history.]"
                .into(),
        ),
    }
}
async fn read_projection(
    inner: &KernelInner,
    session: &SessionId,
    turn: &TurnId,
    through: u64,
) -> TurnResult<Option<String>> {
    let mut before = through
        .checked_add(1)
        .ok_or_else(|| TurnError::Invariant("reply cursor overflow".into()))?;
    let mut scanned = 0usize;
    for _ in 0..SCAN_PAGES {
        let limit = MAXIMUM_FACTS_PER_READ;
        let ((page, limit), _permit, _lease) = store_reads::page(
            inner,
            session,
            limit,
            move |store, id, limit, bytes| async move {
                store.read_facts_before(&id, before, limit, bytes).await
            },
        )
        .await
        .map_err(turn_store_error)?;
        page.validate().map_err(turn_store_error)?;
        if page.before_seq != before || page.facts.len() > limit {
            return Err(TurnError::Invariant(
                "reply page changed its requested cursor".into(),
            ));
        }
        for fact in page.facts.into_iter().rev() {
            scanned = scanned.saturating_add(fact.encoded_len());
            if scanned > SCAN_BYTES {
                return Ok(Some(omitted()));
            }
            before = fact.seq();
            if fact.body().turn_id() != Some(turn) {
                continue;
            }
            match fact.body() {
                SessionFactBody::ModelAttemptSettled {
                    effect_id,
                    attempt,
                    purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                    ..
                } => {
                    let mut reply = Reply::default();
                    reply.start(effect_id.clone());
                    for item in attempt.events() {
                        let (_, event) =
                            item.map_err(|error| TurnError::Invalid(error.to_string()))?;
                        reply.event(effect_id, &event);
                    }
                    return Ok(reply.text);
                }
                SessionFactBody::TurnAccepted { .. } => return Ok(None),
                _ => {}
            }
        }
        if !page.has_more {
            return Ok(None);
        }
    }
    Ok(Some(omitted()))
}
fn omitted() -> String {
    "[Child reply omitted: its final attempt exceeds the 4 MiB or 128-page completion scan bound. Inspect the child history.]".into()
}
// The reservation covers the complete serialized AgentMessage, including identifiers
// and JSON escaping. The source projection's raw-byte bound alone cannot enforce it.
pub(super) fn bound_message(message: &mut AgentMessage) -> TurnResult<()> {
    use rsi_agent_session_protocol::MAXIMUM_COMPLETION_MESSAGE_BYTES;
    const MARKER: &str =
        "\n[Child reply truncated to fit the completion message; inspect the child history.]";
    let [AgentMessageContent::Text { text }] = message.content.as_mut_slice() else {
        return Err(TurnError::Invariant(
            "ordinary completion must contain one text block".into(),
        ));
    };
    let mut safe = std::mem::take(text);
    for (character, escape) in [('\0', "\\0"), ('\u{7f}', "\\x7f")] {
        if safe.contains(character) {
            safe = safe.replace(character, escape);
        }
    }
    let overhead = message
        .encoded_len()
        .map_err(|error| TurnError::Invariant(error.to_string()))?;
    rsi_counters::observe!(Budgets);
    let maximum = MAXIMUM_COMPLETION_MESSAGE_BYTES.saturating_sub(overhead);
    // JSON expands any source byte to at most six bytes. Smaller replies
    // never need an exact count. Larger ones keep a single valid cut.
    if safe.len() > maximum / 6 {
        let marker = MARKER.len() + 1; // the leading newline is escaped
        let mut used = 0;
        let mut keep = 0;
        rsi_counters::observe!(Counting);
        for (offset, character) in safe.char_indices() {
            used += json_character_bytes(character);
            if used + marker <= maximum {
                keep = offset + character.len_utf8();
            } else if used > maximum {
                if marker > maximum {
                    return Err(TurnError::Invariant(
                        "completion metadata exhausts its reservation".into(),
                    ));
                }
                safe.truncate(keep);
                safe.push_str(MARKER);
                break;
            }
        }
    }
    message.content[0] = AgentMessageContent::Text { text: safe };
    Ok(())
}
fn json_character_bytes(character: char) -> usize {
    match character {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\u{0}'..='\u{1f}' => 6,
        _ => character.len_utf8(),
    }
}
#[derive(Default)]
struct Reply {
    active: Option<(EffectId, LanguageAssembler)>,
    text: Option<String>,
}
impl Reply {
    fn start(&mut self, id: EffectId) {
        self.text = None;
        self.active = Some((id, LanguageAssembler::new()));
    }
    fn event(&mut self, id: &EffectId, event: &LanguageEvent) {
        let Some((active, assembler)) = &mut self.active else {
            return;
        };
        if active != id {
            return;
        }
        if assembler.push(event).is_err() {
            self.active = None;
            return;
        }
        if !matches!(
            event,
            LanguageEvent::Finished { .. } | LanguageEvent::Failed { .. }
        ) {
            return;
        }
        let (_, assembler) = self.active.take().expect("observed active response");
        let Ok(output) = assembler.finish() else {
            return;
        };
        if output.finish_reason != FinishReason::Stop
            || output
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolCall(_)))
        {
            return;
        }
        let mut text = String::new();
        let mut truncated = false;
        for block in output.content {
            if let ContentBlock::Text { text: part } = block {
                let left = REPLY_BYTES.saturating_sub(text.len());
                let mut end = part.len().min(left);
                while !part.is_char_boundary(end) {
                    end -= 1;
                }
                text.push_str(&part[..end]);
                truncated |= end < part.len();
            }
        }
        if truncated {
            text.push_str("\n[Child reply truncated at 8 KiB; inspect the child history for the complete answer.]");
        }
        if !text.trim().is_empty() {
            self.text = Some(text);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason};
    #[test]
    fn truncated_or_filtered_final_attempt_is_not_a_complete_reply() {
        for reason in [
            FinishReason::MaxTokens,
            FinishReason::ContentFilter,
            FinishReason::Cancelled,
        ] {
            let mut reply = Reply::default();
            let first = EffectId::new("first").unwrap();
            reply.start(first.clone());
            output(&mut reply, &first, "old answer");
            let last = EffectId::new("last").unwrap();
            reply.start(last.clone());
            for event in [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("partial answer".into()),
                },
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::Finished {
                    reason: reason.clone(),
                    replay: None,
                },
            ] {
                reply.event(&last, &event);
            }
            assert!(reply.text.is_none(), "{reason:?}");
        }
    }
    fn output(reply: &mut Reply, id: &EffectId, text: &str) {
        for event in [
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Reasoning,
            },
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Reasoning("private reasoning".into()),
            },
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::ContentStarted {
                index: 1,
                content: ContentStart::Text,
            },
            LanguageEvent::ContentDelta {
                index: 1,
                delta: ContentDelta::Text(text.into()),
            },
            LanguageEvent::ContentFinished { index: 1 },
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        ] {
            reply.event(id, &event);
        }
    }
    #[test]
    fn failed_final_attempt_discards_partial_text_and_earlier_success() {
        let mut reply = Reply::default();
        let first = EffectId::new("first").unwrap();
        reply.start(first.clone());
        output(&mut reply, &first, "earlier answer");
        let last = EffectId::new("failed").unwrap();
        reply.start(last.clone());
        for event in [
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Text("partial answer".into()),
            },
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::Failed {
                error: rsi_ai_protocol::AiError::new(
                    rsi_ai_protocol::ErrorKind::Transport,
                    rsi_ai_protocol::ErrorPhase::Stream,
                    rsi_ai_protocol::DispatchStatus::Unknown,
                    "fixture failure",
                )
                .unwrap(),
                replay: None,
            },
        ] {
            reply.event(&last, &event);
        }
        assert!(reply.text.is_none());
        assert!(reply.active.is_none());
    }
    #[test]
    fn empty_or_tool_producing_final_attempt_never_reuses_an_earlier_answer() {
        for tool in [false, true] {
            let mut reply = Reply::default();
            let first = EffectId::new("first").unwrap();
            let last = EffectId::new("last").unwrap();
            reply.start(first.clone());
            output(&mut reply, &first, "earlier answer");
            reply.start(last.clone());
            if tool {
                for event in [
                    LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::ToolCall {
                            id: "call".into(),
                            name: "read".into(),
                            kind: rsi_ai_protocol::ToolCallKind::Function,
                        },
                    },
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::ToolArguments("{}".into()),
                    },
                    LanguageEvent::ContentFinished { index: 0 },
                    LanguageEvent::Finished {
                        reason: FinishReason::ToolCalls,
                        replay: None,
                    },
                ] {
                    reply.event(&last, &event);
                }
            } else {
                output(&mut reply, &last, " ");
            }
            assert!(reply.text.is_none());
        }
    }
    fn completion(text: String) -> AgentMessage {
        AgentMessage {
            message_id: MessageId::new("message").unwrap(),
            source: AgentMessageSource::Completion {
                child_session_id: SessionId::new("child").unwrap(),
                activation_id: rsi_agent_session_protocol::ActivationId::new("activation").unwrap(),
                outcome: rsi_agent_session_protocol::ActivationOutcome::Completed { result: None },
            },
            content: vec![AgentMessageContent::Text { text }],
            options: MessageOptions::default(),
        }
    }

    #[test]
    fn exact_fit_preserves_reply_storage_and_does_not_add_a_notice() {
        let overhead = completion(String::new()).encoded_len().unwrap();
        let text = "x".repeat(REPLY_BYTES - overhead);
        let allocation = text.as_ptr();
        let mut message = completion(text);
        bound_message(&mut message).unwrap();
        message.validate().unwrap();
        assert_eq!(message.encoded_len().unwrap(), REPLY_BYTES);
        let AgentMessageContent::Text { text } = &message.content[0] else {
            unreachable!()
        };
        assert_eq!(text.as_ptr(), allocation);
        assert!(!text.contains("truncated"));

        let mut message = completion("a\0b\u{7f}c".into());
        bound_message(&mut message).unwrap();
        message.validate().unwrap();
        assert!(
            matches!(&message.content[0], AgentMessageContent::Text { text } if text == r"a\0b\x7fc")
        );
    }
    #[test]
    fn encoded_completion_cost_matches_json_and_preserves_the_reservation() {
        let sample = (0..=0x7f)
            .map(|c| char::from_u32(c).unwrap())
            .chain("界🦀\u{2028}".chars())
            .collect::<String>();
        assert_eq!(
            sample.chars().map(json_character_bytes).sum::<usize>() + 2,
            serde_json::to_string(&sample).unwrap().len()
        );
        for text in [
            "界".repeat(4000),
            "\"\\\t\n".repeat(4000),
            sample.repeat(100),
        ] {
            let mut message = completion(text);
            bound_message(&mut message).unwrap();
            message.validate().unwrap();
            assert!(
                serde_json::to_vec(&message).unwrap().len()
                    <= rsi_agent_session_protocol::MAXIMUM_COMPLETION_MESSAGE_BYTES
            );
            assert!(
                serde_json::to_string(&message)
                    .unwrap()
                    .contains("truncated")
            );
        }
    }
    #[test]
    fn final_reply_excludes_reasoning_and_previous_requests_and_bounds_utf8() {
        let mut reply = Reply::default();
        let first = EffectId::new("first").unwrap();
        let next = EffectId::new("next").unwrap();
        reply.start(first.clone());
        output(&mut reply, &first, "public answer");
        assert_eq!(reply.text.as_deref(), Some("public answer"));
        reply.start(next.clone());
        assert!(reply.text.is_none());
        output(&mut reply, &first, "wrong effect");
        assert!(reply.text.is_none());
        output(&mut reply, &next, &"界".repeat(4000));
        let text = reply.text.unwrap();
        assert!(text.starts_with('界'));
        assert!(text.contains("truncated"));
        assert!(text.len() < REPLY_BYTES + 100);
        assert!(!text.contains("private reasoning"));
    }
    #[test]
    fn complete_message_has_one_intact_notice_after_both_projection_bounds() {
        for part in ["x", "界", "\"\\\n"] {
            let mut reply = Reply::default();
            let effect = EffectId::new("model").unwrap();
            reply.start(effect.clone());
            output(&mut reply, &effect, &part.repeat(REPLY_BYTES + 1));
            let mut message = completion(reply.text.unwrap());
            bound_message(&mut message).unwrap();
            let AgentMessageContent::Text { text } = &message.content[0] else {
                unreachable!()
            };
            assert_eq!(text.matches("[Child reply truncated").count(), 1);
            assert!(text.ends_with(
                "[Child reply truncated to fit the completion message; inspect the child history.]"
            ));
            assert!(!text.contains("8 KiB"));
        }
    }
}
