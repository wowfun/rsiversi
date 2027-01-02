//! Claimed input is retained separately from the model's entered messages.

use crate::{ContextError, ContextFold, Result, TurnKey};
use rsi_agent_session_protocol::{
    AgentMessageContent, ContributionId, InputClaimRef, InputMessageSource, PreparedInput,
    PreparedInputMessage, PreparedInputRole, SessionFact, SessionFactBody, StepInputDecision,
    TurnId,
};
use rsi_ai_protocol::{Message, MessageContent};

impl ContextFold {
    /// Last retained, entered native runtime snapshot, borrowed without copying text.
    pub fn runtime_context(&self) -> Option<&str> {
        self.turns.iter().rev().find_map(|turn| {
            let index = turn.runtime_context?;
            match turn.messages[index].content() {
                [MessageContent::Text { text }] => Some(text.as_str()),
                _ => Some(""),
            }
        })
    }
    /// Current canonical Step guidance, cleared at Step boundaries.
    pub fn step_prompt(&self) -> &rsi_agent_session_protocol::StepPrompt {
        &self.step_prompt
    }

    /// Last entered non-Tool context input from this producer in retained Turns.
    /// Claims or omitted inputs do not advance it. Replay and checkpoints retain
    /// the original Fact timestamp; removing its Turn forgets this derived value.
    pub fn previous_context_input_at_ms(&self, producer: &ContributionId) -> Option<u64> {
        self.turns.iter().rev().find_map(|turn| {
            turn.context_input_times
                .get(producer)
                .map(|time| time.get())
        })
    }

    pub(super) fn claim_input(&mut self, turn: &TurnId, fact: &SessionFact) -> Result<()> {
        let turn = self.turn_mut(turn)?;
        // Admission already covers the complete Fact alongside all outstanding claims.
        let bytes = fact.encoded_len();
        turn.claimed.push(fact.clone());
        turn.claimed_bytes += bytes;
        turn.metadata_bytes += bytes;
        self.metadata_bytes += bytes;
        Ok(())
    }
    /// Borrows this Session's exact unprepared input Facts for a Turn.
    pub fn claimed_inputs(&self, turn: &TurnId) -> Result<&[SessionFact]> {
        let index = self
            .turn_index
            .get(&self.turn_key(turn))
            .copied()
            .ok_or_else(|| {
                ContextError::Invalid("input capture references an unknown Turn".into())
            })?;
        Ok(&self.turns[index].claimed)
    }

    pub(super) fn enter_prepared_inputs(
        &mut self,
        key: &TurnKey,
        decision: &StepInputDecision,
        seq: u64,
    ) -> Result<()> {
        let local_execution = matches!(
            self.header.coordinates().location(),
            rsi_agent_session_protocol::ExecutionLocation::Local
        );
        let position = self.turn_position(key)?;
        let pending = &mut self.turns[position];
        pending.claimed_bytes = 0;
        let claimed = std::mem::take(&mut pending.claimed);
        let mut offset = 0;
        for input in decision.messages().unwrap_or_default() {
            let (message, origin) = match input {
                PreparedInput::Claimed { claim } => {
                    let fact = claimed_fact(&claimed, *claim, seq)?;
                    (Some(original(fact, *claim, local_execution)?), Some(fact))
                }
                PreparedInput::Replacement { claim, message } => {
                    let fact = claimed_fact(&claimed, *claim, seq)?;
                    (
                        prepared(message, seq, &mut offset, local_execution)?,
                        Some(fact),
                    )
                }
                PreparedInput::Added { message } => {
                    (prepared(message, seq, &mut offset, local_execution)?, None)
                }
            };
            let Some(message) = message else { continue };
            let turn = self.append_message(position, message)?;
            let Some(fact) = origin else { continue };
            let index = turn.messages.len() - 1;
            if let SessionFactBody::InputMessageClaimed { source, .. } = fact.body() {
                match source {
                    InputMessageSource::RuntimeContext => turn.runtime_context = Some(index),
                    InputMessageSource::PluginContext {
                        contribution_id,
                        tool: None,
                    } => {
                        turn.context_input_times.insert(
                            contribution_id.clone(),
                            std::num::NonZeroU64::new(fact.timestamp_ms())
                                .expect("validated Fact timestamp"),
                        );
                    }
                    _ => {}
                }
            }
            for affected in self.semantic_mut().record_input(key, fact.body(), index) {
                self.reaccount_turn(&affected)?;
            }
        }
        self.reaccount_at(position)
    }
}

fn claimed_fact(facts: &[SessionFact], claim: InputClaimRef, seq: u64) -> Result<&SessionFact> {
    let fact = facts
        .binary_search_by_key(&claim.fact_seq(seq), SessionFact::seq)
        .ok()
        .map(|index| &facts[index])
        .filter(|fact| (claim.ordinal() as usize) < fact.claimed_input_count())
        .ok_or_else(|| {
            ContextError::Invalid("prepared input is outside the current claimed set".into())
        })?;
    Ok(fact)
}

fn original(fact: &SessionFact, claim: InputClaimRef, local_execution: bool) -> Result<Message> {
    let message = match fact.body() {
        SessionFactBody::TurnAccepted { text, .. } => {
            Message::user_text(text).map_err(|error| ContextError::Invalid(error.to_string()))?
        }
        SessionFactBody::InputMessageClaimed {
            source, content, ..
        } => input_message(source.input_role(), content, fact.seq(), 0, local_execution)?,
        SessionFactBody::ToolContextsClaimed { messages, .. } => {
            let input = &messages[claim.ordinal() as usize];
            Message::user(
                input
                    .message
                    .text
                    .iter()
                    .map(|text| MessageContent::Text { text: text.clone() })
                    .collect(),
            )
            .map_err(|error| ContextError::Invalid(error.to_string()))?
        }
        _ => {
            return Err(ContextError::Invalid(
                "input coordinate is not a claimed Fact".into(),
            ));
        }
    };
    Ok(message)
}

fn prepared(
    message: &PreparedInputMessage,
    seq: u64,
    offset: &mut usize,
    local_execution: bool,
) -> Result<Option<Message>> {
    // Empty rewrites still occupy their original journal coordinates.
    let content = message.content();
    let start = *offset;
    *offset += content.len();
    if content
        .iter()
        .all(|part| matches!(part, AgentMessageContent::Text { text } if text.is_empty()))
    {
        return Ok(None);
    }
    input_message(message.role(), content, seq, start, local_execution).map(Some)
}

fn input_message(
    role: PreparedInputRole,
    content: &[AgentMessageContent],
    seq: u64,
    offset: usize,
    local_execution: bool,
) -> Result<Message> {
    match (role, content) {
        (PreparedInputRole::User, [AgentMessageContent::Text { text }]) => Message::user_text(text),
        (PreparedInputRole::Developer, [AgentMessageContent::Text { text }]) => {
            Message::developer_text(text)
        }
        (PreparedInputRole::Developer, _) => {
            let parts = content.iter().filter_map(|part| match part {
                AgentMessageContent::Text { text } if !text.is_empty() => Some(text.as_str()),
                _ => None,
            });
            rsi_counters::observe!(Counting);
            let mut joined = String::with_capacity(
                parts.clone().map(str::len).sum::<usize>() + content.len() - 1,
            );
            for part in parts {
                if !joined.is_empty() {
                    joined.push('\n');
                }
                joined.push_str(part);
            }
            Message::developer_text(joined)
        }
        (PreparedInputRole::User, _) => {
            let mut blocks = Vec::with_capacity(content.len());
            for (index, part) in content.iter().enumerate() {
                let block = match part {
                    AgentMessageContent::Text { text } if text.is_empty() => continue,
                    AgentMessageContent::Text { text } => {
                        MessageContent::Text { text: text.clone() }
                    }
                    AgentMessageContent::File { file } => MessageContent::File {
                        file: file.clone(),
                        local_execution,
                    },
                    AgentMessageContent::Image { media, .. } => {
                        let descriptor = media.descriptor();
                        blocks.push(super::image_handle(&descriptor));
                        blocks.push(MessageContent::Image(descriptor));
                        continue;
                    }
                    AgentMessageContent::Reference { reference } => MessageContent::Text {
                        text: reference.prompt_text(seq, offset + index),
                    },
                };
                blocks.push(block);
            }
            Message::user(blocks)
        }
    }
    .map_err(|error| ContextError::Invalid(error.to_string()))
}
