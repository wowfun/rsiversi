//! Pure, coordinate-preserving views of original interaction units.

use crate::TurnKey;
use crate::{ContextError, Result};
use rsi_ai_protocol::{Message, MessageContent, MessageRole};
use std::{borrow::Cow, collections::BTreeMap};
pub(crate) type ProjectedTurns<'a> = BTreeMap<&'a TurnKey, Cow<'a, [Message]>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PruneMode {
    CanonicalPruned,
    Expanded,
}

const THRESHOLD: usize = 8192;
const HEAD: usize = 4096;
const TAIL: usize = 1024;
const MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

pub(crate) struct InteractionUnit<'a> {
    pub turn: &'a TurnKey,
    pub first: usize,
    pub count: usize,
    pub complete: bool,
}

pub(super) struct UnitShape {
    pub first: usize,
    pub count: usize,
    pub complete: bool,
}

pub(crate) fn units<'a>(
    turn: &'a TurnKey,
    messages: &[Message],
    allow_incomplete: bool,
) -> impl Iterator<Item = Result<InteractionUnit<'a>>> {
    shapes(messages, allow_incomplete).map(move |shape| {
        let shape = shape?;
        Ok(InteractionUnit {
            turn,
            first: shape.first,
            count: shape.count,
            complete: shape.complete,
        })
    })
}

/// Missing results remain evidence; an orphan or reordered result never does.
pub(super) fn shapes(
    messages: &[Message],
    allow_incomplete: bool,
) -> impl Iterator<Item = Result<UnitShape>> {
    let invalid = |message: &str| ContextError::Invalid(message.into());
    let mut index = 0;
    std::iter::from_fn(move || {
        let first = index;
        let message = messages.get(index)?;
        index += 1;
        if message.role() == MessageRole::Tool {
            return Some(Err(invalid("orphan Tool result in compaction input")));
        }
        let mut complete = true;
        for call in message
            .content()
            .iter()
            .filter_map(|content| match content {
                MessageContent::ToolCall(call) => Some(call.id.as_str()),
                _ => None,
            })
        {
            if messages.get(index).is_some_and(|message| message.content().iter().any(|content| matches!(content, MessageContent::ToolResult { call_id, .. } if call_id == call))) {
                index += 1;
            } else if allow_incomplete {
                complete = false;
            } else {
                return Some(Err(invalid("unfinished or misordered live Tool batch in compaction input")));
            }
        }
        Some(Ok(UnitShape {
            first,
            count: index - first,
            complete,
        }))
    })
}

pub(crate) fn project<'a, 'b>(
    mode: PruneMode,
    turns: impl IntoIterator<Item = (&'a TurnKey, &'a [Message], &'b crate::outcomes::Batches)>,
) -> Result<ProjectedTurns<'a>> {
    let mut tool_units = Vec::new();
    let mut latest = None;
    let mut projected = BTreeMap::new();
    for (id, messages, batches) in turns {
        for unit in shapes(messages, true) {
            let unit = unit?;
            if unit.complete {
                latest = Some((id, unit.first));
            }
            if unit.count > 1 {
                tool_units.push((id, unit, batches));
            }
        }
        projected.insert(id, Cow::Borrowed(messages));
    }
    for units in tool_units.chunk_by(|a, b| a.0 == b.0) {
        let (turn, _, batches) = units[0];
        let messages = projected.get_mut(turn).expect("captured Turn");
        let mut changed = None;
        for (_, unit, _) in units {
            let prune = mode == PruneMode::CanonicalPruned
                && unit.complete
                && Some((turn, unit.first)) != latest;
            let calls = batches.get(&unit.first);
            for index in unit.first + 1..unit.first + unit.count {
                let message = &messages[index];
                let spills = match message.content() {
                    [MessageContent::ToolResult { call_id, .. }] => calls
                        .and_then(|batch| batch.calls.get(call_id))
                        .map_or(&[][..], |call| call.spills.as_slice()),
                    _ => &[],
                };
                if let Some(pruned) = prune_message(message, spills, prune)? {
                    let next = changed.get_or_insert_with(|| Vec::with_capacity(messages.len()));
                    next.extend_from_slice(&messages[next.len()..index]);
                    next.push(pruned);
                }
            }
        }
        if let Some(mut next) = changed {
            next.extend_from_slice(&messages[next.len()..]);
            *messages = Cow::Owned(next);
        }
    }
    Ok(projected)
}

fn prune_message(
    message: &Message,
    spills: &[rsi_spill::SpillRef],
    prune: bool,
) -> Result<Option<Message>> {
    let [
        MessageContent::ToolResult {
            call_id,
            content,
            is_error,
        },
    ] = message.content()
    else {
        return Ok(None);
    };
    let mut blocks = if prune && let Some(pruned) = prune_content(content) {
        pruned
    } else if spills.is_empty() {
        return Ok(None);
    } else {
        content.clone()
    };
    append_spill_notices(&mut blocks, spills);
    Message::tool_result(call_id, blocks, *is_error)
        .map(Some)
        .map_err(|error| ContextError::Invalid(error.to_string()))
}

fn prune_content(content: &[MessageContent]) -> Option<Vec<MessageContent>> {
    let texts = content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            MessageContent::Text { text } => Some((index, text)),
            _ => None,
        });
    let bytes: usize = texts.clone().map(|(_, text)| text.len()).sum();
    if bytes <= THRESHOLD
        || (bytes <= THRESHOLD * char::MAX_LEN_UTF8
            && texts
                .clone()
                .map(|(_, text)| text.chars().count())
                .sum::<usize>()
                <= THRESHOLD)
    {
        return None;
    }
    let points =
        texts.flat_map(|(index, text)| text.char_indices().map(move |(offset, _)| (index, offset)));
    let (first, head_end) = points.clone().nth(HEAD)?;
    let (last, tail_start) = points.rev().nth(TAIL - 1)?;
    let mut blocks = Vec::with_capacity(content.len());
    for (index, block) in content.iter().enumerate() {
        if (first..=last).contains(&index)
            && let MessageContent::Text { text } = block
        {
            let tail = if index == last {
                &text[tail_start..]
            } else {
                ""
            };
            if index == first {
                blocks.push(MessageContent::Text {
                    text: [&text[..head_end], MARKER, tail].concat(),
                });
            } else if index == last {
                blocks.push(MessageContent::Text {
                    text: tail.to_owned(),
                });
            }
        } else {
            blocks.push(block.clone());
        }
    }
    Some(blocks)
}

pub(super) fn append_spill_notices(
    content: &mut Vec<MessageContent>,
    spills: &[rsi_spill::SpillRef],
) {
    for reference in spills {
        let notice = rsi_spill::retrieval_notice(reference);
        if content
            .iter()
            .any(|block| matches!(block, MessageContent::Text { text } if text.contains(&notice)))
        {
            continue;
        }
        match content.last_mut() {
            Some(MessageContent::Text { text }) => {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&notice);
            }
            _ => content.push(MessageContent::Text { text: notice }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_ai_protocol::{ToolCall, ToolCallKind};

    fn project<'a>(
        turns: impl IntoIterator<Item = (&'a TurnKey, &'a [Message])>,
    ) -> Result<ProjectedTurns<'a>> {
        let batches = crate::outcomes::Batches::new();
        super::project(
            PruneMode::CanonicalPruned,
            turns
                .into_iter()
                .map(|(id, messages)| (id, messages, &batches)),
        )
    }
    fn prune_message(message: &Message) -> Result<Option<Message>> {
        super::prune_message(message, &[], true)
    }

    #[test]
    fn pruning_redraws_all_typed_locators_even_when_the_footer_exceeds_the_tail_window() {
        let references: Vec<_> = (0..12)
            .map(|i| rsi_spill::SpillRef {
                locator: rsi_spill::SpillLocator::new(
                    &rsi_spill::SpillScope::new("session", "fixture"),
                    [i; 16],
                ),
                bytes: 100_000,
            })
            .collect();
        let tail = "Z".repeat(TAIL);
        let mut result = rsi_tools_protocol::ToolResult::new(
            serde_json::json!({}),
            vec![rsi_tools_protocol::ToolContent::Text {
                text: format!("{}{}", "界🦀".repeat(10_000), tail),
            }],
            false,
        )
        .unwrap();
        for reference in &references {
            result.push_spill(reference.clone()).unwrap();
        }
        let original = crate::tool_message("call", &result).unwrap();
        let full = super::prune_message(&original, &references, false)
            .unwrap()
            .unwrap();
        let encoded_full = serde_json::to_string(full.content()).unwrap();
        assert!(!encoded_full.contains(MARKER));
        assert_eq!(
            encoded_full.matches("[Full output:").count(),
            references.len()
        );
        assert!(encoded_full.contains(&"界🦀".repeat(10_000)));
        let mut empty = vec![MessageContent::Text {
            text: String::new(),
        }];
        append_spill_notices(&mut empty, &references[..1]);
        assert_eq!(
            empty,
            vec![MessageContent::Text {
                text: rsi_spill::retrieval_notice(&references[0])
            }]
        );
        let pruned = super::prune_message(&original, &references, true)
            .unwrap()
            .unwrap();
        let [MessageContent::ToolResult { content, .. }] = pruned.content() else {
            panic!("tool result");
        };
        let rendered = serde_json::to_string(content).unwrap();
        assert!(
            rendered.contains(&tail),
            "retrieval notices must not consume the output tail"
        );
        assert_eq!(rendered.matches("[Full output:").count(), references.len());
        for reference in references {
            assert!(rendered.contains(reference.locator.as_str()));
        }
    }

    fn batch(text: String) -> Vec<Message> {
        named_batch("call", text)
    }
    fn named_batch(id: &str, text: String) -> Vec<Message> {
        vec![
            Message::assistant(vec![MessageContent::ToolCall(ToolCall {
                id: id.into(),
                name: "read".into(),
                arguments: "{}".into(),
                kind: ToolCallKind::Function,
            })])
            .unwrap(),
            Message::tool_result(id, vec![MessageContent::Text { text }], true).unwrap(),
        ]
    }

    #[test]
    fn unchanged_projection_borrows_messages_and_only_pruned_turns_are_owned() {
        let id = TurnKey::new(
            &rsi_agent_session_protocol::SessionId::new("fixture").unwrap(),
            &rsi_agent_session_protocol::TurnId::new("first").unwrap(),
        );
        let tail = TurnKey::new(
            &rsi_agent_session_protocol::SessionId::new("fixture").unwrap(),
            &rsi_agent_session_protocol::TurnId::new("last").unwrap(),
        );
        let plain = vec![Message::user_text("plain").unwrap()];
        let long = batch("x".repeat(THRESHOLD + 1));
        let unchanged = project([(&id, plain.as_slice()), (&tail, long.as_slice())]).unwrap();
        assert!(
            unchanged
                .values()
                .all(|messages| matches!(messages, Cow::Borrowed(_)))
        );
        let changed = project([(&id, long.as_slice()), (&tail, plain.as_slice())]).unwrap();
        assert!(matches!(changed[&id], Cow::Owned(_)));
        assert!(matches!(changed[&tail], Cow::Borrowed(_)));

        // An unanswered call in a newer Turn leaves the previous complete unit protected.
        let pending = project([(&id, long.as_slice()), (&tail, &long[..1])]).unwrap();
        assert!(matches!(pending[&id], Cow::Borrowed(_)));
        assert_eq!(pending[&tail].as_ref(), &long[..1]);
    }

    #[test]
    fn separated_replacements_keep_gaps_and_the_last_complete_unit_in_place() {
        let id = TurnKey::new(
            &rsi_agent_session_protocol::SessionId::new("fixture").unwrap(),
            &rsi_agent_session_protocol::TurnId::new("turn").unwrap(),
        );
        let mut messages = vec![Message::user_text("first").unwrap()];
        messages.extend(named_batch("a", "x".repeat(THRESHOLD + 1)));
        messages.extend(named_batch("b", "middle".into()));
        messages.extend(named_batch("c", "🌑".repeat(THRESHOLD + 1)));
        messages.extend(named_batch("d", "z".repeat(THRESHOLD + 1)));

        let projected = project([(&id, messages.as_slice())]).unwrap();
        let mut expected = messages.clone();
        for (index, call, ch) in [(2, "a", "x"), (6, "c", "🌑")] {
            let text = format!("{}{MARKER}{}", ch.repeat(HEAD), ch.repeat(TAIL));
            expected[index] =
                Message::tool_result(call, vec![MessageContent::Text { text }], true).unwrap();
            assert_ne!(messages[index], expected[index]);
        }
        assert_eq!(projected[&id].as_ref(), expected);
    }

    #[test]
    fn latest_unit_moves_without_destroying_original_unicode_or_json_fallback() {
        let id = TurnKey::new(
            &rsi_agent_session_protocol::SessionId::new("fixture").unwrap(),
            &rsi_agent_session_protocol::TurnId::new("turn").unwrap(),
        );
        let original = batch(format!("{{\"data\":\"{}\"}}", "界🦀".repeat(6000)));
        assert_eq!(
            project([(&id, original.as_slice())]).unwrap()[&id],
            original
        );
        let mut advanced = original.clone();
        advanced.push(Message::user_text("continue").unwrap());
        let view = project([(&id, advanced.as_slice())]).unwrap();
        let [
            MessageContent::ToolResult {
                content,
                call_id,
                is_error,
            },
        ] = view[&id][1].content()
        else {
            panic!()
        };
        let [MessageContent::Text { text }] = &content[..] else {
            panic!()
        };
        assert_eq!(call_id, "call");
        assert!(*is_error);
        assert_eq!(text.chars().count(), HEAD + MARKER.chars().count() + TAIL);
        assert!(text.contains(MARKER));
        assert_eq!(&advanced[..2], &original);
        assert_eq!(project([(&id, advanced.as_slice())]).unwrap(), view);
    }

    #[test]
    fn threshold_is_codepoints_and_multiple_text_blocks_preserve_media_order() {
        use rsi_ai_protocol::{MediaDescriptor, MediaId, MediaKind};
        let image = MessageContent::Image(
            MediaDescriptor::new(
                MediaKind::Image,
                "image/png",
                4,
                MediaId::from_sha256([0xaa; 32]),
            )
            .unwrap(),
        );
        let blocks = vec![
            MessageContent::Text {
                text: "界".repeat(4096),
            },
            image.clone(),
            MessageContent::Text {
                text: "🦀".repeat(4096),
            },
        ];
        let exact = Message::tool_result("call", blocks.clone(), false).unwrap();
        assert!(prune_message(&exact).unwrap().is_none());
        let mut blocks = blocks;
        blocks.push(MessageContent::Text { text: "尾".into() });
        let above = Message::tool_result("call", blocks, false).unwrap();
        let pruned = prune_message(&above).unwrap().unwrap();
        let [MessageContent::ToolResult { content, .. }] = pruned.content() else {
            panic!()
        };
        assert_eq!(
            content[0],
            MessageContent::Text {
                text: "界".repeat(HEAD)
            }
        );
        assert_eq!(content[1], image);
        let texts: String = content
            .iter()
            .filter_map(|c| match c {
                MessageContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            format!("{}{}{}尾", "界".repeat(HEAD), MARKER, "🦀".repeat(TAIL - 1))
        );
    }

    #[test]
    fn head_and_tail_match_across_multibyte_block_boundaries() {
        let text = "a界🦀".repeat(4000);
        let characters: Vec<_> = text.chars().collect();
        let expected = format!(
            "{}{}{}",
            characters[..HEAD].iter().collect::<String>(),
            MARKER,
            characters[characters.len() - TAIL..]
                .iter()
                .collect::<String>()
        );
        for split in [
            0,
            1,
            HEAD - 1,
            HEAD,
            HEAD + 1,
            THRESHOLD,
            characters.len() - TAIL,
            characters.len(),
        ] {
            let blocks = [&characters[..split], &characters[split..]]
                .into_iter()
                .filter(|part| !part.is_empty())
                .map(|part| MessageContent::Text {
                    text: part.iter().collect(),
                })
                .collect();
            let message = Message::tool_result("call", blocks, false).unwrap();
            let pruned = prune_message(&message).unwrap().unwrap();
            let [MessageContent::ToolResult { content, .. }] = pruned.content() else {
                panic!()
            };
            let actual: String = content
                .iter()
                .filter_map(|block| match block {
                    MessageContent::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(actual, expected, "split at {split}");
        }
    }

    #[test]
    fn partial_units_stay_intact_and_misordered_results_are_rejected() {
        let id = TurnKey::new(
            &rsi_agent_session_protocol::SessionId::new("fixture").unwrap(),
            &rsi_agent_session_protocol::TurnId::new("turn").unwrap(),
        );
        let mut messages = batch("x".repeat(9000));
        let MessageContent::ToolCall(call) = &messages[0].content()[0] else {
            panic!()
        };
        let mut missing = call.clone();
        missing.id = "missing".into();
        messages[0] = Message::assistant(vec![
            MessageContent::ToolCall(call.clone()),
            MessageContent::ToolCall(missing),
        ])
        .unwrap();
        messages.push(Message::user_text("continue").unwrap());
        assert_eq!(
            project([(&id, messages.as_slice())]).unwrap()[&id],
            messages
        );
        assert!(units(&id, &messages, false).next().unwrap().is_err());
        messages.push(
            Message::tool_result(
                "call",
                vec![MessageContent::Text {
                    text: "orphan".into(),
                }],
                false,
            )
            .unwrap(),
        );
        assert!(project([(&id, messages.as_slice())]).is_err());
    }
}
