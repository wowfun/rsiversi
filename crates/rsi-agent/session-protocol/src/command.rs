//! Bounded invocation identity shared by draft, durable command and UI adapters.

use crate::{
    ContributionId, DomainRequestId, MessageAttribution, Result, SessionError, compact_json_len,
};
use serde::{Deserialize, Serialize};
mod receipt;
pub use receipt::{CommandOutcome, SessionCommandReceipt};

/// Maximum canonical argument bytes accepted by one Session command.
pub const MAXIMUM_COMMAND_ARGUMENT_BYTES: usize = 64 * 1024;
/// Maximum discoverable commands in one Session generation.
pub const MAXIMUM_SESSION_COMMANDS: usize = 64;
/// Maximum messages produced by one command or retained in an unpublished draft.
pub const MAXIMUM_COMMAND_INPUTS: usize = 64;
/// Maximum complete encoded command input batch, including provenance.
pub const MAXIMUM_COMMAND_INPUT_BYTES: usize = 256 * 1024;

/// Exact mailbox input bound to a domain publication, before active-Turn routing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CommandMessage {
    /// Immutable command source, identity and typed content.
    #[serde(deserialize_with = "read_command_message")]
    pub message: std::sync::Arc<crate::AgentMessage>,
    /// Mailbox delivery intent, including the task that starts a fresh Session.
    pub delivery: crate::MessageDelivery,
}

// Serde's generic Arc decoder allocates a temporary Box for unsized support.
fn read_command_message<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<std::sync::Arc<crate::AgentMessage>, D::Error> {
    crate::AgentMessage::deserialize(deserializer).map(std::sync::Arc::new)
}

impl CommandMessage {
    /// Checks the aggregate encoded size with the actual scheduling intents.
    pub fn validate_size(inputs: &[Self]) -> Result<()> {
        rsi_counters::observe!(Verification);
        crate::bounded_compact_json_len(inputs, MAXIMUM_COMMAND_INPUT_BYTES)
            .map(|_| ())
            .map_err(|_| SessionError::Invalid("command input byte capacity".into()))
    }
    /// Checks an unpublished draft with only held next-Step inputs.
    pub fn validate_held(inputs: &[Self]) -> Result<()> {
        rsi_counters::observe!(Verification);
        Self::validate_batch(inputs, None, None)
    }

    pub(super) fn validate_batch(
        inputs: &[Self],
        invocation: Option<&SessionCommandInvocation>,
        starter: Option<&CommandMessageSource>,
    ) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if inputs.len() > MAXIMUM_COMMAND_INPUTS {
            return Err(SessionError::Invalid("command input capacity".into()));
        }
        if inputs.is_empty() {
            return Ok(());
        }
        let binding = invocation
            .map(|invocation| invocation.digest().map(|digest| (invocation, digest)))
            .transpose()?;
        let mut previous = std::collections::BTreeMap::new();
        for (index, input) in inputs.iter().enumerate() {
            let source = input.validated_source()?;
            if let Some((invocation, digest)) = &binding {
                if source.command != invocation.command
                    || source.request_id != invocation.request_id
                    || rsi_counters::observe!(Verification, source.invocation_sha256 != *digest)
                    || source.ordinal as usize != index
                {
                    return Err(SessionError::Invalid(
                        "command input changed invocation or output order".into(),
                    ));
                }
                continue;
            }

            let delivery = if starter.is_some() && index + 1 == inputs.len() {
                crate::MessageDelivery::NextTurn
            } else {
                crate::MessageDelivery::NextStep
            };
            if input.delivery != delivery {
                return Err(SessionError::Invalid(
                    "only the last initial command input can start the first turn".into(),
                ));
            }
            // Withdrawals leave holes in earlier batches. Only the starting
            // command still has every output from the callback.
            let prior = if inputs.len() == 1 {
                None
            } else {
                previous.insert(source.invocation_sha256.as_str(), source)
            };
            if let Some(last) = prior
                && (source.request_id != last.request_id
                    || source.command != last.command
                    || source.ordinal <= last.ordinal)
            {
                return Err(SessionError::Invalid(
                    "draft inputs changed invocation or output order".into(),
                ));
            }
            if starter.is_some_and(|task| task.invocation_sha256 == source.invocation_sha256)
                && source.ordinal != prior.map_or(0, |last| last.ordinal + 1)
            {
                return Err(SessionError::Invalid(
                    "first command task is missing an output".into(),
                ));
            }
        }
        Self::validate_size(inputs)
    }
    fn validated_source(&self) -> Result<&CommandMessageSource> {
        self.message.validate()?;
        let crate::AgentMessageSource::Command { source } = &self.message.source else {
            return Err(SessionError::Invalid(
                "command message changed source".into(),
            ));
        };
        Ok(source)
    }
}

/// Immutable provenance assigned by a command owner, never a dispatch credential.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CommandMessageSource {
    /// Registered producer identity.
    pub command: ContributionId,
    /// Exact command request.
    pub request_id: DomainRequestId,
    /// Digest of the complete immutable invocation.
    pub invocation_sha256: String,
    /// Zero-based position in that command's returned input batch.
    pub ordinal: u32,
    /// Original presentation metadata; native identity remains invocation-derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<MessageAttribution>,
}
const COMMAND_MESSAGE_PREFIX: &str = "command-";

impl CommandMessageSource {
    /// Checks digest and ordinal at the durable boundary.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if let Some(attribution) = &self.attribution {
            attribution.validate()?;
        }
        crate::validate_sha256("command invocation", &self.invocation_sha256)?;
        rsi_counters::observe!(Budgets);
        if self.ordinal as usize >= MAXIMUM_COMMAND_INPUTS {
            return Err(SessionError::Invalid(
                "command input ordinal exceeds its bound".into(),
            ));
        }
        Ok(())
    }
    /// Deterministic message identity scoped to the owning Session.
    pub fn message_id(&self) -> Result<crate::MessageId> {
        self.validate()?;
        let ordinal = smol_str::format_smolstr!("{}", self.ordinal);
        // The checked digest and ordinal give a 74 or 75 byte ASCII identifier.
        let id = [
            COMMAND_MESSAGE_PREFIX,
            &self.invocation_sha256,
            "-",
            ordinal.as_str(),
        ]
        .concat();
        Ok(crate::MessageId(id.into()))
    }

    fn ordinal_text<'a>(&self, message_id: &'a str) -> Option<&'a str> {
        let (digest, ordinal) = message_id
            .strip_prefix(COMMAND_MESSAGE_PREFIX)?
            .rsplit_once('-')?;
        rsi_counters::observe!(Verification);
        (digest == self.invocation_sha256).then_some(ordinal)
    }

    pub(super) fn matches_message_id(&self, id: &crate::MessageId) -> Result<bool> {
        rsi_counters::observe!(Verification);
        self.validate()?;
        Ok(self
            .ordinal_text(id.as_str())
            .is_some_and(|text| text == smol_str::format_smolstr!("{}", self.ordinal)))
    }

    /// Groups already validated command inputs, independent of their output ordinals.
    pub fn includes_input(&self, request: &DomainRequestId, message_id: &str) -> bool {
        request == &self.request_id && self.ordinal_text(message_id).is_some()
    }
}

/// Exact predecessor in either the process-local draft or durable control stream.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandRevision {
    /// Draft-local revision; zero is the newly created payload.
    Draft {
        /// Monotonic mutation counter scoped to one draft lease.
        revision: u64,
    },
    /// Durable Session control cursor, independent of the Fact cursor.
    Durable {
        /// Exact committed control predecessor.
        control_seq: u64,
    },
}

/// Closed command arguments, bounded before callback dispatch or durable retention.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct CommandArguments(std::sync::Arc<serde_json::Value>);

impl PartialEq for CommandArguments {
    fn eq(&self, other: &Self) -> bool {
        // Value compares maps without regard to the order bound by invocation digests.
        fn ordered(a: &serde_json::Value, b: &serde_json::Value) -> bool {
            use serde_json::Value::{Array, Object};
            match (a, b) {
                (Object(a), Object(b)) => {
                    a.len() == b.len()
                        && a.iter()
                            .zip(b)
                            .all(|((ka, va), (kb, vb))| ka == kb && ordered(va, vb))
                }
                (Array(a), Array(b)) => {
                    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| ordered(a, b))
                }
                _ => a == b,
            }
        }
        std::sync::Arc::ptr_eq(&self.0, &other.0) || ordered(&self.0, &other.0)
    }
}
impl Eq for CommandArguments {}

impl CommandArguments {
    /// Validates JSON structure and canonical bytes; null is an explicit value.
    pub fn new(value: serde_json::Value) -> Result<Self> {
        rsi_ai_protocol::validate_json_structure(&value)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let actual = compact_json_len(&value)?;
        rsi_counters::observe!(Budgets);
        if actual > MAXIMUM_COMMAND_ARGUMENT_BYTES {
            return Err(SessionError::TooLarge {
                kind: "command arguments",
                maximum: MAXIMUM_COMMAND_ARGUMENT_BYTES,
                actual,
            });
        }
        Ok(Self(std::sync::Arc::new(value)))
    }

    /// Borrows bounded arguments for the registered command's semantic validation.
    pub fn value(&self) -> &serde_json::Value {
        &self.0
    }
}

impl<'de> Deserialize<'de> for CommandArguments {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::new(serde_json::Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Immutable logical invocation retained across retries, including its expected revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionCommandInvocation {
    /// Exact registered contribution identity; presentation names do not select execution.
    pub command: ContributionId,
    /// Caller-allocated idempotency identity, scoped to the Session or draft lease.
    pub request_id: DomainRequestId,
    /// Exact predecessor observed by the caller.
    pub expected_revision: CommandRevision,
    /// Arguments validated by the selected command before it returns proposals.
    pub arguments: CommandArguments,
}

impl SessionCommandInvocation {
    /// Returns the exact bounded canonical invocation digest, including JSON order and CAS.
    pub fn digest(&self) -> Result<String> {
        rsi_counters::observe!(Fingerprinting);
        use sha2::{Digest as _, Sha256};
        rsi_counters::observe!(Hashing);
        let mut hash = Sha256::new();
        hash.update(b"rsi-session-command-v1\0");
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(&mut hash, self)
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        Ok(format!("{:x}", hash.finalize()))
    }
}

/// Arguments emitted when a text command accepts attached objects.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AttachedCommandArguments<'a> {
    /// Text following the command token.
    pub text: &'a str,
    /// Ordered external objects accompanying the text.
    pub attachments: Vec<CommandAttachment>,
}

/// A command can receive a file or image, with the same object identity as direct input.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandAttachment {
    /// Imported raster image.
    Image {
        /// Canonical Media object.
        media: rsi_media_protocol::MediaRef,
    },
    /// Verbatim file.
    File {
        /// Canonical file object.
        file: rsi_media_protocol::FileRef,
    },
}
impl From<CommandAttachment> for crate::AgentMessageContent {
    fn from(attachment: CommandAttachment) -> Self {
        match attachment {
            CommandAttachment::Image { media } => Self::Image {
                media,
                presentation: None,
            },
            CommandAttachment::File { file } => Self::File { file },
        }
    }
}

/// Composer input declaration, independent of structured execution arguments.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ComposerCommandInput {
    /// Execute without changing unrelated editor content.
    None,
    /// Enter visible argument editing and wait for submission.
    Text {
        /// Bounded presentation hint; the command still validates its arguments.
        hint: String,
        /// Accept ordered file and image blocks alongside the argument text.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        attachments: bool,
    },
}

/// Bounded discovery metadata; selecting a command still uses its contribution identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionCommandDescriptor {
    id: ContributionId,
    name: String,
    description: String,
    draft_safe: bool,
    composer_input: Option<ComposerCommandInput>,
}

impl SessionCommandDescriptor {
    /// Creates discoverable command metadata; the name omits the presentation slash.
    pub fn new(
        id: ContributionId,
        name: impl Into<String>,
        description: impl Into<String>,
        draft_safe: bool,
        composer_input: Option<ComposerCommandInput>,
    ) -> Result<Self> {
        let name = name.into();
        let description = description.into();
        if name.is_empty()
            || rsi_counters::observe!(Budgets, name.len() > 64)
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(SessionError::Invalid(
                "command name must be bounded lowercase ASCII".into(),
            ));
        }
        crate::validate_safe_diagnostic("command description", &description)?;
        if let Some(ComposerCommandInput::Text { hint, .. }) = &composer_input {
            crate::validate_safe_diagnostic("command input hint", hint)?;
            rsi_counters::observe!(Budgets);
            if hint.len() > 256 {
                return Err(SessionError::Invalid(
                    "command input hint exceeds 256 bytes".into(),
                ));
            }
        }
        Ok(Self {
            id,
            name,
            description,
            draft_safe,
            composer_input,
        })
    }
    /// Returns exact dispatch identity from the frozen generation.
    pub const fn id(&self) -> &ContributionId {
        &self.id
    }
    /// Returns the discoverable command name without a slash.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Returns safe bounded help text.
    pub fn description(&self) -> &str {
        &self.description
    }
    /// Reports whether this callback may propose initial state for an unpublished draft.
    pub const fn draft_safe(&self) -> bool {
        self.draft_safe
    }
    /// Returns composer input semantics, or none for structured-only commands.
    pub const fn composer_input(&self) -> Option<&ComposerCommandInput> {
        self.composer_input.as_ref()
    }
}

impl<'de> Deserialize<'de> for SessionCommandDescriptor {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            id: ContributionId,
            name: String,
            description: String,
            draft_safe: bool,
            #[serde(deserialize_with = "Option::deserialize")]
            composer_input: Option<ComposerCommandInput>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(
            wire.id,
            wire.name,
            wire.description,
            wire.draft_safe,
            wire.composer_input,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// One bounded discovery snapshot tied to the caller-visible predecessor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionCommandsView {
    revision: CommandRevision,
    commands: Vec<SessionCommandDescriptor>,
}

impl SessionCommandsView {
    /// Validates finite, distinct command metadata at the discovery boundary.
    pub fn new(revision: CommandRevision, commands: Vec<SessionCommandDescriptor>) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        if commands.len() > MAXIMUM_SESSION_COMMANDS {
            return Err(SessionError::TooLarge {
                kind: "Session commands",
                maximum: MAXIMUM_SESSION_COMMANDS,
                actual: commands.len(),
            });
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut names = std::collections::BTreeSet::new();
        for command in &commands {
            if !ids.insert(command.id()) || !names.insert(command.name()) {
                return Err(SessionError::Invalid(
                    "duplicate Session command identity or name".into(),
                ));
            }
        }
        Ok(Self { revision, commands })
    }
    /// Returns the captured draft or durable control predecessor.
    pub const fn revision(&self) -> CommandRevision {
        self.revision
    }
    /// Returns the frozen, ordered, bounded command metadata.
    pub fn commands(&self) -> &[SessionCommandDescriptor] {
        &self.commands
    }
}

impl<'de> Deserialize<'de> for SessionCommandsView {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            revision: CommandRevision,
            commands: Vec<SessionCommandDescriptor>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.revision, wire.commands).map_err(serde::de::Error::custom)
    }
}
