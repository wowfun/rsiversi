use rsi_agent_session_protocol::{AgentMessageContent, InputMessageSource, SessionFactBody};

/// Maximum UTF-8 bytes in the first-prompt navigation label.
pub const MAXIMUM_PROMPT_TITLE_BYTES: usize = 40;

/// Extracts the navigation label from a human text Fact without materializing the full prompt.
pub fn prompt_title(body: &SessionFactBody) -> Option<String> {
    match body {
        SessionFactBody::ImportedExchange {
            title, question, ..
        } => title.clone().or_else(|| summarize([question.as_str()])),
        SessionFactBody::TurnAccepted { text, .. } => summarize([text.as_str()]),
        SessionFactBody::InputMessageClaimed {
            source: InputMessageSource::Human { .. },
            content,
            ..
        } => summarize(content.iter().filter_map(|part| match part {
            AgentMessageContent::Text { text } => Some(text.as_str()),
            _ => None,
        })),
        _ => None,
    }
}

fn summarize<'a>(parts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut label = String::with_capacity(MAXIMUM_PROMPT_TITLE_BYTES);
    let mut words = 0;
    'parts: for part in parts {
        let mut new_word = true;
        let mut chars = part.chars().peekable();
        while let Some(ch) = chars.next() {
            let escape = match ch {
                '\u{1b}' => match chars.next_if(|c| ('@'..='_').contains(c)) {
                    Some(sequence @ (']' | '[')) => Some(sequence),
                    _ => continue,
                },
                '\u{9d}' => Some(']'),
                '\u{9b}' => Some('['),
                _ => None,
            };
            if let Some(sequence) = escape {
                while let Some(c) = chars.next() {
                    if sequence == '[' && ('@'..='~').contains(&c)
                        || sequence == ']'
                            && (c == '\u{7}'
                                || c == '\u{9c}'
                                || c == '\u{1b}' && chars.next_if_eq(&'\\').is_some())
                    {
                        break;
                    }
                }
                continue;
            }
            if ch.is_whitespace() {
                if words == 5 {
                    break 'parts;
                }
                new_word = true;
                continue;
            }
            if ch.is_control()
                || matches!(ch, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}')
            {
                continue;
            }
            let space = new_word && words > 0;
            if label.len() + usize::from(space) + ch.len_utf8() > MAXIMUM_PROMPT_TITLE_BYTES {
                break 'parts;
            }
            if new_word {
                words += 1;
                new_word = false;
            }
            if space {
                label.push(' ');
            }
            label.push(ch);
            if label.len() == MAXIMUM_PROMPT_TITLE_BYTES {
                break 'parts;
            }
        }
        if words == 5 {
            break;
        }
    }
    (!label.is_empty()).then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{MessageId, StepId, TurnId};

    #[test]
    fn only_direct_human_claims_supply_a_label() {
        let claim = |source| SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            source,
            content: vec![
                AgentMessageContent::Text {
                    text: "Review".into(),
                },
                AgentMessageContent::Text {
                    text: "project costs".into(),
                },
            ],
        };
        let message_id = MessageId::new("message").unwrap();
        assert!(
            prompt_title(&claim(InputMessageSource::Application {
                message_id: message_id.clone(),
                attribution: None
            }))
            .is_none()
        );
        assert_eq!(
            prompt_title(&claim(InputMessageSource::Human {
                message_id,
                attribution: None
            }))
            .as_deref(),
            Some("Review project costs")
        );
    }

    #[test]
    fn first_words_across_text_blocks_ignore_terminal_markup() {
        assert_eq!(
            summarize([
                " \u{1b}[31mReview\u{9b}0m \t",
                "\u{1b}]0;hidden\u{7}费用\n\u{202e}with",
                "the team tonight"
            ])
            .as_deref(),
            Some("Review 费用 with the team")
        );
        assert_eq!(summarize(["\u{9d}hidden\u{1b}\\ \u{200f}", " \t"]), None);
        assert_eq!(
            summarize(["before\u{1b}]unterminated"]).as_deref(),
            Some("before")
        );
    }

    #[test]
    fn caps_utf8_without_splitting_a_character_or_retaining_trailing_space() {
        let input = "账".repeat(20);
        assert_eq!(summarize([input.as_str()]), Some("账".repeat(13)));
        let word = "a".repeat(39);
        assert_eq!(summarize([word.as_str(), "入"]), Some(word));
    }
}
