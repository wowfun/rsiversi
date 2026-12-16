//! Borrowed presentation of one final user message.
use crate::{FactField, SourceRef};
use rsi_agent_session_protocol::{
    AgentMessageContent, InputMessageSource, PreparedInput, PreparedInputRole, SessionFact,
    SessionFactBody, SettledToolContext,
};
use rsi_media_protocol::{ImagePresentation, MediaRef};

/// Contents of an entered input, still borrowing the owning Fact.
#[derive(Clone, Copy, Debug)]
pub enum EnteredContent<'a> {
    /// Direct Turn text.
    Direct(&'a str),
    /// Ordinary or authored message blocks.
    Blocks(&'a [AgentMessageContent]),
    /// A message within a Tool context batch.
    Tool(&'a [String]),
}

/// One displayed content span and its exact detail source.
#[derive(Clone, Copy, Debug)]
pub enum InputPart<'a> {
    /// User text or a recorded reference preview.
    Text(&'a str),
    /// An immutable image identity and the publisher's optional presentation for this occurrence.
    Image(&'a MediaRef, Option<&'a ImagePresentation>),
    /// An immutable verbatim file identity.
    File(&'a rsi_media_protocol::FileRef),
}

/// Origin of the message that actually entered the Step.
#[derive(Clone, Copy, Debug)]
pub enum EnteredSource<'a> {
    /// Direct Turn text.
    Direct,
    /// An unchanged native claim.
    Claim(&'a InputMessageSource),
    /// Original application source of an authored message or Tool context.
    Application(&'a serde_json::Value),
}

fn application_presentation<'a>(
    source: &'a serde_json::Value,
    context_role: &'static str,
) -> (&'static str, Option<std::borrow::Cow<'a, str>>) {
    match source.get("kind").and_then(serde_json::Value::as_str) {
        Some("user") => ("user", None),
        Some(kind) if !kind.is_empty() => (context_role, Some(kind.into())),
        _ => (context_role, Some("Context".into())),
    }
}

/// A row in final input order. The original source can be from an older Fact.
#[derive(Clone, Copy, Debug)]
pub struct EnteredInput<'a> {
    /// Index within the entire prepared list, including hidden guidance.
    pub index: usize,
    /// Presentation provenance of the final message.
    pub source: EnteredSource<'a>,
    /// Fact that owns the text or media.
    pub seq: u64,
    /// First content index within that Fact.
    pub offset: u32,
    /// Ordered borrowed message.
    pub content: EnteredContent<'a>,
}

impl<'a> EnteredInput<'a> {
    /// Whether the final message is attributed to the human composer.
    pub fn is_human(&self) -> bool {
        let source = match self.source {
            EnteredSource::Direct
            | EnteredSource::Claim(InputMessageSource::Human {
                attribution: None, ..
            }) => return true,
            EnteredSource::Application(source) => source,
            EnteredSource::Claim(InputMessageSource::PluginContext {
                tool: Some(tool), ..
            }) => &tool.source,
            EnteredSource::Claim(
                InputMessageSource::Human {
                    attribution: Some(attribution),
                    ..
                }
                | InputMessageSource::Application {
                    attribution: Some(attribution),
                    ..
                },
            ) => &attribution.source,
            EnteredSource::Claim(InputMessageSource::Command { source, .. }) => {
                return source
                    .attribution
                    .as_ref()
                    .is_some_and(|a| a.source["kind"] == "user");
            }
            EnteredSource::Claim(_) => return false,
        };
        source["kind"] == "user"
    }

    /// Display role and participant label derived from the recorded input source.
    pub fn presentation(&self) -> (&'static str, Option<std::borrow::Cow<'a, str>>) {
        use EnteredSource::{Application, Claim};
        let (role, title) = match self.source {
            Claim(InputMessageSource::Agent {
                source_session_id, ..
            }) => (
                "trigger-agent",
                format!("Message from {source_session_id}").into(),
            ),
            Claim(InputMessageSource::Completion {
                child_session_id, ..
            }) => (
                "trigger-completion",
                format!("Completion from {child_session_id}").into(),
            ),
            Claim(InputMessageSource::Continuation { source, .. }) => match source.domain.id() {
                "rsi.schedule" => ("trigger-schedule", "Automation task".into()),
                "rsi.goal" => ("trigger-goal", "Goal continuation".into()),
                _ => ("trigger-request", "Automatic continuation".into()),
            },
            Claim(InputMessageSource::RuntimeContext) => ("step-context", "Runtime context".into()),
            Claim(InputMessageSource::Command { source, .. })
                if source.command.as_str() == "rsi.schedule.run" =>
            {
                ("trigger-schedule", "Automation task".into())
            }
            Claim(InputMessageSource::Command { source, .. })
                if source.command.as_str() == "rsi.schedule.delete" =>
            {
                ("step-context", "Automation task".into())
            }
            Claim(InputMessageSource::PluginContext {
                tool: Some(rsi_agent_session_protocol::ToolContextOrigin { source, .. }),
                ..
            })
            | Application(source) => return application_presentation(source, "step-context"),
            Claim(InputMessageSource::Application {
                attribution: Some(rsi_agent_session_protocol::MessageAttribution { source, .. }),
                ..
            }) => return application_presentation(source, "context"),
            _ => return ("user", None),
        };
        (role, Some(title))
    }

    /// Iterates blocks once without re-reading or copying their payloads.
    pub fn parts(&self) -> impl Iterator<Item = (SourceRef, InputPart<'a>)> + '_ {
        let mut next = 0;
        std::iter::from_fn(move || {
            let index = self.offset + u32::try_from(next).ok()?;
            let (field, value) = match self.content {
                EnteredContent::Direct(text) if next == 0 => {
                    (FactField::TurnInput, InputPart::Text(text))
                }
                EnteredContent::Direct(_) => return None,
                EnteredContent::Tool(text) => (
                    FactField::InputText { index },
                    InputPart::Text(text.get(next)?),
                ),
                EnteredContent::Blocks(blocks) => {
                    let block = blocks.get(next)?;
                    let part = match block {
                        AgentMessageContent::Text { text } => InputPart::Text(text),
                        AgentMessageContent::Reference { reference } => {
                            InputPart::Text(&reference.preview)
                        }
                        AgentMessageContent::Image {
                            media,
                            presentation,
                        } => InputPart::Image(media, presentation.as_deref()),
                        AgentMessageContent::File { file } => InputPart::File(file),
                    };
                    (FactField::input(index, block), part)
                }
            };
            next += 1;
            Some((
                SourceRef {
                    seq: self.seq,
                    field,
                },
                value,
            ))
        })
    }
}

fn block_count<T>(blocks: &[T]) -> u32 {
    u32::try_from(blocks.len()).expect("block counts fit the Session Fact byte limit")
}

fn tool_offset(ends: &mut Vec<u32>, preceding: &[SettledToolContext]) -> u32 {
    if preceding.is_empty() {
        return 0;
    }
    let mut end = ends.last().copied().unwrap_or(0);
    for row in preceding.iter().skip(ends.len()) {
        end += block_count(&row.message.text);
        ends.push(end);
    }
    ends[preceding.len() - 1]
}

/// Visits the final user inputs in order. Missing unchanged claims are read on demand.
///
/// # Errors
/// Returns the read error for a missing source, or `invalid` when a claim does
/// not identify an input from the same Turn.
pub async fn visit_inputs<'a, E, F: Future<Output = Result<Option<SessionFact>, E>>>(
    fact: &SessionFact,
    lookup: impl Fn(u64) -> Option<&'a SessionFact>,
    mut read_missing: impl FnMut(u64) -> F,
    invalid: impl Fn() -> E,
    mut visit: impl FnMut(EnteredInput<'_>) -> std::ops::ControlFlow<()>,
) -> Result<(), E> {
    let SessionFactBody::StepInputsPrepared {
        decision, turn_id, ..
    } = fact.body()
    else {
        return Ok(());
    };
    let mut last: Option<SessionFact> = None;
    let mut authored = 0;
    // A Tool claim may contain thousands of messages in any requested order.
    let mut tool_seq = 0;
    let mut tool_ends = Vec::new();
    for (index, entry) in decision.messages().unwrap_or_default().iter().enumerate() {
        let row = match entry {
            PreparedInput::Added { message } | PreparedInput::Replacement { message, .. } => {
                let offset = authored;
                authored += block_count(message.content());
                if message.role() == PreparedInputRole::Developer {
                    continue;
                }
                EnteredInput {
                    index,
                    source: EnteredSource::Application(&message.attribution().source),
                    seq: fact.seq(),
                    offset,
                    content: EnteredContent::Blocks(message.content()),
                }
            }
            PreparedInput::Claimed { claim } => {
                let seq = claim.fact_seq(fact.seq());
                let original = if let Some(found) = lookup(seq) {
                    found
                } else {
                    if last.as_ref().is_none_or(|source| source.seq() != seq) {
                        last = read_missing(seq).await?;
                    }
                    last.as_ref()
                        .filter(|f| f.seq() == seq)
                        .ok_or_else(&invalid)?
                };
                if original.body().turn_id() != Some(turn_id) {
                    return Err(invalid());
                }
                let (source, offset, content) = match (original.body(), claim.ordinal()) {
                    (SessionFactBody::TurnAccepted { text, .. }, 0) => {
                        (EnteredSource::Direct, 0, EnteredContent::Direct(text))
                    }
                    (
                        SessionFactBody::InputMessageClaimed {
                            source, content, ..
                        },
                        0,
                    ) => {
                        if source.input_role() == PreparedInputRole::Developer {
                            continue;
                        }
                        (
                            EnteredSource::Claim(source),
                            0,
                            EnteredContent::Blocks(content),
                        )
                    }
                    (SessionFactBody::ToolContextsClaimed { messages, .. }, ordinal) => {
                        let pos = ordinal as usize;
                        let message = &messages.get(pos).ok_or_else(&invalid)?.message;
                        if tool_seq != seq {
                            tool_seq = seq;
                            tool_ends.clear();
                        }
                        (
                            EnteredSource::Application(&message.source),
                            tool_offset(&mut tool_ends, &messages[..pos]),
                            EnteredContent::Tool(&message.text),
                        )
                    }
                    _ => return Err(invalid()),
                };
                EnteredInput {
                    index,
                    source,
                    seq,
                    offset,
                    content,
                }
            }
        };
        if visit(row).is_break() {
            break;
        }
    }
    Ok(())
}
