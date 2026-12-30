//! Block-level attribution uses the original claimed inputs, before extensions
//! can transform the model-visible prompt.
use rsi_agent_session_protocol::{
    AgentMessageContent, ExecutionOwner, ImportedReply, InputMessageSource, ManualCompactionEvent,
    SessionFactBody, SessionHeader, SessionId,
};

/// One borrowed item of review evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Speaker {
    /// Direct instructions from the owner.
    User,
    /// The authenticated Session that delegated to this child.
    Parent,
    /// Imported text has no ambient authority.
    Imported,
    /// An embedded reference, file or image.
    Attachment,
    /// An agent other than the direct parent.
    Other,
    /// Host or extension-supplied context.
    Context,
}

impl Speaker {
    /// Whether the text itself can authorize a proposed action.
    pub const fn trusted(self) -> bool {
        matches!(self, Self::User | Self::Parent)
    }
}

/// Project original text and inert attachment placeholders, never file bytes.
pub fn visit_inputs<'a>(
    header: &SessionHeader,
    body: &'a SessionFactBody,
    mut visit: impl FnMut(Speaker, &'a str),
) {
    match body {
        SessionFactBody::TurnAccepted { text, .. } => visit(Speaker::User, text),
        SessionFactBody::ImportedExchange {
            question, reply, ..
        } => {
            visit(Speaker::Imported, question);
            if let ImportedReply::Answer { text, .. } = reply {
                visit(Speaker::Imported, text);
            }
        }
        SessionFactBody::InputMessageClaimed {
            source, content, ..
        } => {
            let speaker = speaker(
                header.execution_owner().map(ExecutionOwner::session_id),
                source,
            );
            for block in content {
                match block {
                    AgentMessageContent::Text { text } => visit(speaker, text),
                    AgentMessageContent::Reference { reference } => {
                        visit(Speaker::Attachment, &reference.preview);
                    }
                    AgentMessageContent::File { .. } => visit(Speaker::Attachment, "[file]"),
                    AgentMessageContent::Image { .. } => visit(Speaker::Attachment, "[image]"),
                }
            }
        }
        _ => {}
    }
}

fn speaker(parent: Option<&SessionId>, source: &InputMessageSource) -> Speaker {
    match source {
        InputMessageSource::Human { .. } | InputMessageSource::Application { .. } => Speaker::User,
        InputMessageSource::Agent {
            source_session_id, ..
        } if Some(source_session_id) == parent => Speaker::Parent,
        InputMessageSource::Agent { .. } | InputMessageSource::Completion { .. } => Speaker::Other,
        _ => Speaker::Context,
    }
}

/// Only installed summaries advance the review boundary.
pub const fn compaction_installed(body: &SessionFactBody) -> bool {
    matches!(
        body,
        SessionFactBody::ContextCompactionInstalled { .. }
            | SessionFactBody::PluginContextCompacted { .. }
            | SessionFactBody::ManualCompaction {
                event: ManualCompactionEvent::Installed,
                ..
            }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_claimed_agent_needs_the_exact_delegating_parent() {
        let parent = SessionId::new("parent").unwrap();
        let source = InputMessageSource::Agent {
            source_session_id: parent.clone(),
            message_id: rsi_agent_session_protocol::MessageId::new("msg").unwrap(),
        };
        assert!(speaker(Some(&parent), &source).trusted());
        assert!(!speaker(Some(&SessionId::new("sibling").unwrap()), &source).trusted());
        assert!(!speaker(None, &source).trusted());
    }
}
