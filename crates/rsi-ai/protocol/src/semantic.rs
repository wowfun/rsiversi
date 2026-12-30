use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use rsi_tools_protocol::ToolDefinition;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::{
    MAX_REQUEST_BYTES, MAX_TOOL_SCHEMA_BYTES, MAX_TOOLS, MediaDescriptor, MediaKind,
    ProviderExtension, ToolCall, validation,
};

pub const MAX_MESSAGES: usize = 16_384;
pub const MAX_BLOCKS_PER_MESSAGE: usize = 256;
const MAX_TOOL_RESULT_BLOCKS: usize = rsi_tools_protocol::MAXIMUM_TOOL_CONTENT_ITEMS + 1;
pub const MAX_DESCRIPTION_BYTES: usize = 4 * 1024;
pub const MAX_STOP_SEQUENCES: usize = 8;
pub const MAX_STOP_SEQUENCE_BYTES: usize = 1_024;
/// Maximum media descriptor occurrences retained by one language request.
pub const MAX_LANGUAGE_MEDIA_OCCURRENCES: usize = 256;
/// Maximum declared raw bytes across all media occurrences in one language request.
pub const MAX_LANGUAGE_MEDIA_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum provider-extension formats one language profile may accept.
pub const MAX_ACCEPTED_PROVIDER_EXTENSIONS: usize = 64;
/// Maximum exact model-capacity profiles retained by one adapter configuration.
pub const MAX_LANGUAGE_MODEL_PROFILES: usize = 4_096;

/// Provider wire family used to project caller-owned tools and rich results.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ToolDialect {
    /// `OpenAI` Responses function and custom-tool items.
    Responses,
    /// OpenAI-compatible Chat Completions function calls.
    ChatCompletions,
    /// Anthropic Messages tool use.
    Anthropic,
    /// Gemini function declarations and responses.
    Gemini,
}

/// Provider wire projection for an image-bearing tool result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ImageToolResultMode {
    /// Text and image blocks remain in one Responses function-call output.
    FunctionOutput,
    /// Tool text is followed by an adjacent user multimodal image message.
    AdjacentUserMessage,
}

/// Whether a generation-pinned language route accepts image tool results.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(
    tag = "support",
    content = "mode",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ImageToolResultCapability {
    /// The route has an explicit, tested image-result projection.
    Yes(ImageToolResultMode),
    /// The route is explicitly text-only.
    No,
    /// The adapter cannot prove support and callers must omit image-result tools.
    Unknown,
}

/// Exact token capacities configured for one language-model identifier.
#[allow(clippy::struct_field_names)] // The repeated suffix is part of the explicit wire unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LanguageModelLimits {
    context_window_tokens: u32,
    default_output_reserve_tokens: u32,
    max_output_reserve_tokens: u32,
}

impl<'de> Deserialize<'de> for LanguageModelLimits {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[allow(clippy::struct_field_names)]
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireLimits {
            context_window_tokens: u32,
            default_output_reserve_tokens: u32,
            max_output_reserve_tokens: u32,
        }

        let limits = WireLimits::deserialize(deserializer)?;
        Self::new(
            limits.context_window_tokens,
            limits.default_output_reserve_tokens,
            limits.max_output_reserve_tokens,
        )
        .map_err(serde::de::Error::custom)
    }
}

impl LanguageModelLimits {
    /// Creates one internally consistent model-capacity description.
    pub fn new(
        context_window_tokens: u32,
        default_output_reserve_tokens: u32,
        max_output_reserve_tokens: u32,
    ) -> Result<Self, SemanticError> {
        validate_language_model_limits(
            "language_model_limits",
            context_window_tokens,
            default_output_reserve_tokens,
            max_output_reserve_tokens,
        )?;
        Ok(Self {
            context_window_tokens,
            default_output_reserve_tokens,
            max_output_reserve_tokens,
        })
    }

    /// Complete input and output context capacity.
    #[must_use]
    pub const fn context_window_tokens(self) -> u32 {
        self.context_window_tokens
    }

    /// Default output capacity reserved by an orchestrator.
    #[must_use]
    pub const fn default_output_reserve_tokens(self) -> u32 {
        self.default_output_reserve_tokens
    }

    /// Largest output reserve accepted for this model.
    #[must_use]
    pub const fn max_output_reserve_tokens(self) -> u32 {
        self.max_output_reserve_tokens
    }
}

/// Bounded exact model-to-capacity facts shared by language adapters.
///
/// Missing identifiers intentionally have no inferred fallback.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LanguageModelProfiles {
    profiles: BTreeMap<String, LanguageModelLimits>,
}

impl TryFrom<BTreeMap<String, LanguageModelLimits>> for LanguageModelProfiles {
    type Error = SemanticError;

    fn try_from(profiles: BTreeMap<String, LanguageModelLimits>) -> Result<Self, Self::Error> {
        if profiles.len() > MAX_LANGUAGE_MODEL_PROFILES {
            return Err(Self::too_many());
        }
        for model in profiles.keys() {
            Self::check_id(model)?;
        }
        Ok(Self { profiles })
    }
}

impl LanguageModelProfiles {
    fn check_id(model: &str) -> Result<(), SemanticError> {
        validation::identifier("language_model_profiles.id", model).map_err(|reason| {
            SemanticError::new(
                "language_model_profiles.invalid_id",
                "language_model_profiles.id",
                reason,
            )
        })
    }

    fn too_many() -> SemanticError {
        SemanticError::new(
            "language_model_profiles.too_many",
            "language_model_profiles",
            format!("must contain at most {MAX_LANGUAGE_MODEL_PROFILES} entries"),
        )
    }

    /// Iterates exact configured models in strict lexical order without allocating.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, LanguageModelLimits)> {
        self.profiles
            .iter()
            .map(|(model, limits)| (model.as_str(), *limits))
    }

    /// Seeks an exclusive model cursor without visiting or allocating earlier entries.
    pub fn iter_after(
        &self,
        after: Option<&str>,
    ) -> impl Iterator<Item = (&str, LanguageModelLimits)> {
        use std::ops::Bound::{Excluded, Unbounded};
        self.profiles
            .range::<str, _>((after.map_or(Unbounded, Excluded), Unbounded))
            .map(|(model, limits)| (model.as_str(), *limits))
    }

    /// Adds one unique, bounded printable-ASCII model identifier.
    pub fn with_profile(
        mut self,
        model: impl Into<String>,
        limits: LanguageModelLimits,
    ) -> Result<Self, SemanticError> {
        self.insert(model, limits)?;
        Ok(self)
    }

    /// Inserts one exact model profile without replacing an existing fact.
    pub fn insert(
        &mut self,
        model: impl Into<String>,
        limits: LanguageModelLimits,
    ) -> Result<(), SemanticError> {
        let model = model.into();
        Self::check_id(&model)?;
        if self.profiles.contains_key(&model) {
            return Err(SemanticError::new(
                "language_model_profiles.duplicate",
                "language_model_profiles.id",
                "must be unique",
            ));
        }
        if self.profiles.len() >= MAX_LANGUAGE_MODEL_PROFILES {
            return Err(Self::too_many());
        }
        self.profiles.insert(model, limits);
        Ok(())
    }

    /// Returns the exact configured limits, or `None` when no fact is known.
    #[must_use]
    pub fn get(&self, model: &str) -> Option<LanguageModelLimits> {
        self.profiles.get(model).copied()
    }
}

/// Exact namespace and version of provider-private state accepted on replay.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProviderExtensionFormat {
    namespace: String,
    version: u32,
}

impl<'de> Deserialize<'de> for ProviderExtensionFormat {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireFormat {
            namespace: String,
            version: u32,
        }

        let format = WireFormat::deserialize(deserializer)?;
        Self::new(format.namespace, format.version).map_err(serde::de::Error::custom)
    }
}

impl ProviderExtensionFormat {
    /// Creates one bounded provider-extension identity.
    pub fn new(namespace: impl Into<String>, version: u32) -> Result<Self, SemanticError> {
        let format = Self {
            namespace: namespace.into(),
            version,
        };
        format.validate()?;
        Ok(format)
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub const fn version(&self) -> u32 {
        self.version
    }

    fn validate(&self) -> Result<(), SemanticError> {
        validation::identifier(
            "language_profile.accepted_provider_extensions.namespace",
            &self.namespace,
        )
        .map_err(|reason| {
            SemanticError::new(
                "language_profile.invalid_extension",
                "language_profile.accepted_provider_extensions.namespace",
                reason,
            )
        })
    }
}

/// How a response reviewer should assess authorization and risk.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReviewCalibration {
    /// Evaluate likely impact.
    #[default]
    Standard,
    /// Evaluate the worst plausible outcome and require explicit authorization.
    Strict,
}

impl ReviewCalibration {
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde borrows the field for skip_serializing_if"
    )]
    fn standard(&self) -> bool {
        *self == Self::Standard
    }
}

/// Provider-I/O-free capabilities captured before one language request is built.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LanguageProfile {
    #[serde(skip_serializing_if = "ReviewCalibration::standard")]
    review_calibration: ReviewCalibration,
    context_window_tokens: u32,
    default_output_reserve_tokens: u32,
    max_output_reserve_tokens: u32,
    tool_dialect: ToolDialect,
    supports_freeform_tools: bool,
    image_tool_result: ImageToolResultCapability,
    accepted_provider_extensions: Vec<ProviderExtensionFormat>,
    reasoning_efforts: crate::ReasoningEffortProfile,
    default_output_tokens: Option<u32>,
}

impl<'de> Deserialize<'de> for LanguageProfile {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[allow(clippy::struct_field_names)]
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireProfile {
            #[serde(default)]
            review_calibration: ReviewCalibration,
            context_window_tokens: u32,
            default_output_reserve_tokens: u32,
            max_output_reserve_tokens: u32,
            tool_dialect: ToolDialect,
            supports_freeform_tools: bool,
            image_tool_result: ImageToolResultCapability,
            accepted_provider_extensions: Vec<ProviderExtensionFormat>,
            reasoning_efforts: crate::ReasoningEffortProfile,
            #[serde(default)]
            default_output_tokens: Option<u32>,
        }

        let profile = WireProfile::deserialize(deserializer)?;
        Self::new(
            profile.context_window_tokens,
            profile.default_output_reserve_tokens,
            profile.max_output_reserve_tokens,
            profile.tool_dialect,
            profile.supports_freeform_tools,
            profile.image_tool_result,
            profile.accepted_provider_extensions,
        )
        .map(|profile_value| {
            profile_value
                .with_review_calibration(profile.review_calibration)
                .with_reasoning_efforts(profile.reasoning_efforts)
        })
        .and_then(|profile_value| {
            profile_value.with_default_output_tokens(profile.default_output_tokens)
        })
        .map_err(serde::de::Error::custom)
    }
}

impl LanguageProfile {
    /// Creates a complete generation-pinned language capability profile.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        context_window_tokens: u32,
        default_output_reserve_tokens: u32,
        max_output_reserve_tokens: u32,
        tool_dialect: ToolDialect,
        supports_freeform_tools: bool,
        image_tool_result: ImageToolResultCapability,
        accepted_provider_extensions: Vec<ProviderExtensionFormat>,
    ) -> Result<Self, SemanticError> {
        validate_language_model_limits(
            "language_profile",
            context_window_tokens,
            default_output_reserve_tokens,
            max_output_reserve_tokens,
        )?;
        if accepted_provider_extensions.len() > MAX_ACCEPTED_PROVIDER_EXTENSIONS {
            return Err(SemanticError::new(
                "language_profile.too_many_extensions",
                "language_profile.accepted_provider_extensions",
                format!("must contain at most {MAX_ACCEPTED_PROVIDER_EXTENSIONS} entries"),
            ));
        }
        let mut seen = BTreeSet::new();
        if accepted_provider_extensions.len() > 1
            && accepted_provider_extensions
                .iter()
                .any(|format| !seen.insert(format))
        {
            return Err(SemanticError::new(
                "language_profile.duplicate_extension",
                "language_profile.accepted_provider_extensions",
                "namespace/version pairs must be unique",
            ));
        }
        Ok(Self {
            context_window_tokens,
            default_output_reserve_tokens,
            max_output_reserve_tokens,
            tool_dialect,
            supports_freeform_tools,
            image_tool_result,
            accepted_provider_extensions,
            reasoning_efforts: crate::ReasoningEffortProfile::default(),
            review_calibration: ReviewCalibration::default(),
            default_output_tokens: None,
        })
    }

    /// Captures the provider's review calibration.
    #[must_use]
    pub const fn with_review_calibration(mut self, value: ReviewCalibration) -> Self {
        self.review_calibration = value;
        self
    }

    pub const fn review_calibration(&self) -> ReviewCalibration {
        self.review_calibration
    }

    /// Installs the adapter's validated reasoning choices into this profile.
    #[must_use]
    pub fn with_reasoning_efforts(mut self, efforts: crate::ReasoningEffortProfile) -> Self {
        self.reasoning_efforts = efforts;
        self
    }

    pub fn reasoning_efforts(&self) -> &crate::ReasoningEffortProfile {
        &self.reasoning_efforts
    }

    pub const fn context_window_tokens(&self) -> u32 {
        self.context_window_tokens
    }

    pub const fn default_output_reserve_tokens(&self) -> u32 {
        self.default_output_reserve_tokens
    }

    pub const fn max_output_reserve_tokens(&self) -> u32 {
        self.max_output_reserve_tokens
    }

    /// Default request output cap, distinct from capacity reservation.
    pub const fn default_output_tokens(&self) -> Option<u32> {
        self.default_output_tokens
    }

    /// Installs a model default after checking its declared capacity.
    pub fn with_default_output_tokens(mut self, cap: Option<u32>) -> Result<Self, SemanticError> {
        self.input_capacity_tokens(cap)?;
        self.default_output_tokens = cap;
        Ok(self)
    }

    /// Fits an explicit cap to estimated room, reserving up to one quarter for error.
    #[must_use]
    pub fn fitted_output_cap(&self, cap: u32, estimated_input: u64) -> u32 {
        let input = u32::try_from(estimated_input).unwrap_or(u32::MAX);
        let room = self.context_window_tokens.saturating_sub(input);
        let available = room - room.div_ceil(4).min(32_768);
        cap.min(available.max(1024))
    }

    /// Validates explicit request output policy against this exact model capacity.
    pub fn validate_output_cap(&self, settings: &LanguageSettings) -> Result<(), SemanticError> {
        self.input_capacity_tokens(settings.max_output_tokens())
            .map(|_| ())
    }

    /// Input tokens available after the effective request output reserve.
    pub fn input_capacity_tokens(&self, output_cap: Option<u32>) -> Result<u32, SemanticError> {
        let output_cap = output_cap.or(self.default_output_tokens);
        if !valid_output_cap(output_cap)
            || output_cap.is_some_and(|cap| cap > self.max_output_reserve_tokens)
        {
            return Err(SemanticError::new(
                "request.invalid_settings",
                "max_output_tokens",
                "exceeds the selected model output capacity",
            ));
        }
        // Validated profiles require max reserve < window; the cap check above
        // proves subtraction is safe at this public boundary.
        Ok(self.context_window_tokens
            - self
                .default_output_reserve_tokens
                .max(output_cap.unwrap_or(0)))
    }

    pub const fn tool_dialect(&self) -> ToolDialect {
        self.tool_dialect
    }

    pub const fn supports_freeform_tools(&self) -> bool {
        self.supports_freeform_tools
    }

    pub const fn image_tool_result(&self) -> ImageToolResultCapability {
        self.image_tool_result
    }

    /// Applies the selected model's capability to a protocol's result projection.
    #[must_use]
    pub const fn with_image_tool_result(mut self, capability: ImageToolResultCapability) -> Self {
        self.image_tool_result = capability;
        self
    }

    pub fn accepted_provider_extensions(&self) -> &[ProviderExtensionFormat] {
        &self.accepted_provider_extensions
    }

    /// Returns whether private state may be forwarded to this exact profile.
    pub fn accepts_extension(&self, extension: &ProviderExtension) -> bool {
        self.accepted_provider_extensions.iter().any(|accepted| {
            accepted.namespace == extension.namespace() && accepted.version == extension.version()
        })
    }
}

fn validate_language_model_limits(
    field: &str,
    context_window_tokens: u32,
    default_output_reserve_tokens: u32,
    max_output_reserve_tokens: u32,
) -> Result<(), SemanticError> {
    if context_window_tokens == 0
        || default_output_reserve_tokens == 0
        || default_output_reserve_tokens > max_output_reserve_tokens
        || max_output_reserve_tokens >= context_window_tokens
    {
        return Err(SemanticError::new(
            "language_profile.invalid_token_limits",
            field,
            "token limits must satisfy 0 < default reserve <= max reserve < context window",
        ));
    }
    Ok(())
}

/// Role attached to one provider-neutral message.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    /// Product-level instruction with highest request precedence.
    System,
    /// Application-developer instruction distinct from end-user input.
    Developer,
    /// End-user input.
    User,
    /// Prior model output.
    Assistant,
    /// Result of a model-requested tool call.
    Tool,
}

/// One rich message block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(
    tag = "type",
    content = "content",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum MessageContent {
    /// Verbatim file identity awaiting execution-environment handle projection.
    File {
        /// Immutable verbatim object identity.
        file: rsi_media_protocol::FileRef,
        /// Whether the caller's Tools execute locally; grants no access authority.
        local_execution: bool,
    },
    /// Plain UTF-8 message content.
    Text {
        /// Bounded nonempty text.
        text: String,
    },
    /// Locator-free image input or prior image output.
    Image(MediaDescriptor),
    /// Locator-free audio input or prior audio output.
    Audio(MediaDescriptor),
    /// Provider-exposed reasoning and optional replay evidence.
    Reasoning {
        /// Bounded reasoning text.
        text: String,
        /// Bounded provider-private evidence needed for a later request.
        evidence: Option<ProviderExtension>,
    },
    /// Tool call previously emitted by the assistant.
    ToolCall(ToolCall),
    /// Content returned for one earlier tool call.
    ToolResult {
        /// Identifier of the corresponding assistant tool call.
        call_id: String,
        /// Bounded text, image, or audio result blocks.
        content: Vec<MessageContent>,
        /// Whether the tool execution failed semantically.
        is_error: bool,
    },
}

/// A complete provider-neutral message.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Message {
    role: MessageRole,
    content: std::sync::Arc<[MessageContent]>,
    #[serde(skip)]
    measured: Option<std::num::NonZeroUsize>,
}

impl PartialEq for Message {
    fn eq(&self, other: &Self) -> bool {
        self.role == other.role && self.content == other.content
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireMessage {
            role: MessageRole,
            content: Vec<MessageContent>,
        }

        let wire = WireMessage::deserialize(deserializer)?;
        Self::new(wire.role, wire.content).map_err(serde::de::Error::custom)
    }
}

impl Message {
    /// Creates a validated system text message.
    pub fn system_text(text: impl Into<String>) -> Result<Self, SemanticError> {
        Self::new_text(MessageRole::System, text)
    }

    /// Creates a validated developer text message.
    pub fn developer_text(text: impl Into<String>) -> Result<Self, SemanticError> {
        Self::new_text(MessageRole::Developer, text)
    }

    /// Creates a validated user text message.
    pub fn user_text(text: impl Into<String>) -> Result<Self, SemanticError> {
        Self::new_text(MessageRole::User, text)
    }

    /// Creates a validated multimodal user message.
    pub fn user(content: Vec<MessageContent>) -> Result<Self, SemanticError> {
        Self::new(MessageRole::User, content)
    }

    /// Creates a validated assistant history message.
    pub fn assistant(content: Vec<MessageContent>) -> Result<Self, SemanticError> {
        Self::new(MessageRole::Assistant, content)
    }

    /// Creates the sole result block for one previous tool call.
    pub fn tool_result(
        call_id: impl Into<String>,
        content: Vec<MessageContent>,
        is_error: bool,
    ) -> Result<Self, SemanticError> {
        Self::new(
            MessageRole::Tool,
            [MessageContent::ToolResult {
                call_id: call_id.into(),
                content,
                is_error,
            }],
        )
    }

    /// Returns the role governing which content kinds are valid.
    pub fn role(&self) -> MessageRole {
        self.role
    }

    /// Returns ordered validated message content.
    pub fn content(&self) -> &[MessageContent] {
        &self.content
    }

    /// Exact JSON length, reusing a retained measurement when available.
    pub fn encoded_len(&self) -> Result<usize, SemanticError> {
        if let Some(bytes) = self.measured {
            return Ok(bytes.get());
        }
        validation::encoded_len(self)
            .map_err(|reason| SemanticError::new("request.encoding", "request", reason))
    }

    /// Measures a message at retention so later views can reuse its exact size.
    pub fn measure_retained(&mut self) -> Result<usize, SemanticError> {
        let bytes = self.encoded_len()?;
        self.measured = std::num::NonZeroUsize::new(bytes);
        Ok(bytes)
    }

    fn new_text(role: MessageRole, text: impl Into<String>) -> Result<Self, SemanticError> {
        Self::new(role, [MessageContent::Text { text: text.into() }])
    }

    fn new(
        role: MessageRole,
        content: impl AsRef<[MessageContent]> + Into<std::sync::Arc<[MessageContent]>>,
    ) -> Result<Self, SemanticError> {
        Self::validate_content(role, content.as_ref())?;
        Ok(Self {
            role,
            content: content.into(),
            measured: None,
        })
    }

    /// Revalidates message bounds and role-to-content relationships.
    pub fn validate(&self) -> Result<(), SemanticError> {
        Self::validate_content(self.role, &self.content)
    }

    fn validate_content(
        role: MessageRole,
        content: &[MessageContent],
    ) -> Result<(), SemanticError> {
        if content.is_empty() || content.len() > MAX_BLOCKS_PER_MESSAGE {
            return Err(SemanticError::new(
                "message.invalid_content",
                "message.content",
                format!("must contain 1..={MAX_BLOCKS_PER_MESSAGE} blocks"),
            ));
        }
        if role == MessageRole::Tool && content.len() != 1 {
            return Err(SemanticError::new(
                "message.invalid_content",
                "message.content",
                "a tool message must contain exactly one tool result",
            ));
        }
        for (index, block) in content.iter().enumerate() {
            validate_message_content(role, block, &format!("message.content[{index}]"))?;
        }
        Ok(())
    }
}

fn validate_message_content(
    role: MessageRole,
    block: &MessageContent,
    field: &str,
) -> Result<(), SemanticError> {
    if !message_content_allowed(role, block) {
        return Err(SemanticError::new(
            "message.invalid_content",
            field,
            "block type is not valid for this message role",
        ));
    }

    match block {
        MessageContent::File { .. } => {}
        MessageContent::Text { text } => {
            validation::safe_text(field, text, MAX_REQUEST_BYTES, false)
                .map_err(|reason| SemanticError::new("message.invalid_content", field, reason))?;
        }
        MessageContent::Reasoning { text, .. } => {
            validate_reasoning_content(text, field)?;
        }
        MessageContent::Image(media) => {
            if media.kind() != MediaKind::Image {
                return Err(SemanticError::new(
                    "message.invalid_content",
                    field,
                    "image block must contain image media",
                ));
            }
            media.validate().map_err(|error| {
                SemanticError::new("message.invalid_content", field, error.to_string())
            })?;
        }
        MessageContent::Audio(media) => {
            if media.kind() != MediaKind::Audio {
                return Err(SemanticError::new(
                    "message.invalid_content",
                    field,
                    "audio block must contain audio media",
                ));
            }
            media.validate().map_err(|error| {
                SemanticError::new("message.invalid_content", field, error.to_string())
            })?;
        }
        MessageContent::ToolCall(call) => {
            validation::identifier(&format!("{field}.id"), &call.id)
                .map_err(|reason| SemanticError::new("message.invalid_content", field, reason))?;
            validation::tool_name(&format!("{field}.name"), &call.name)
                .map_err(|reason| SemanticError::new("message.invalid_content", field, reason))?;
            validation::safe_text(
                &format!("{field}.arguments"),
                &call.arguments,
                MAX_REQUEST_BYTES,
                true,
            )
            .map_err(|reason| SemanticError::new("message.invalid_content", field, reason))?;
        }
        MessageContent::ToolResult {
            call_id, content, ..
        } => {
            validation::identifier(&format!("{field}.call_id"), call_id)
                .map_err(|reason| SemanticError::new("message.invalid_content", field, reason))?;
            if content.is_empty() || content.len() > MAX_TOOL_RESULT_BLOCKS {
                return Err(SemanticError::new(
                    "message.invalid_content",
                    field,
                    "tool result content is empty or too large",
                ));
            }
            for (index, nested) in content.iter().enumerate() {
                match nested {
                    MessageContent::Text { .. }
                    | MessageContent::Image(_)
                    | MessageContent::Audio(_) => validate_message_content(
                        MessageRole::User,
                        nested,
                        &format!("{field}.content[{index}]"),
                    )?,
                    _ => {
                        return Err(SemanticError::new(
                            "message.invalid_content",
                            field,
                            "tool results may contain only text, image, or audio blocks",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn message_content_allowed(role: MessageRole, block: &MessageContent) -> bool {
    matches!(
        (role, block),
        (
            MessageRole::System | MessageRole::Developer,
            MessageContent::Text { .. }
        ) | (
            MessageRole::User,
            MessageContent::Text { .. }
                | MessageContent::Image(_)
                | MessageContent::Audio(_)
                | MessageContent::File { .. },
        ) | (
            MessageRole::Assistant,
            MessageContent::Text { .. }
                | MessageContent::Image(_)
                | MessageContent::Audio(_)
                | MessageContent::Reasoning { .. }
                | MessageContent::ToolCall(_),
        ) | (MessageRole::Tool, MessageContent::ToolResult { .. })
    )
}

fn validate_reasoning_content(text: &str, field: &str) -> Result<(), SemanticError> {
    validation::safe_text(field, text, MAX_REQUEST_BYTES, false)
        .map_err(|reason| SemanticError::new("message.invalid_content", field, reason))
}

/// Function-tool selection policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(
    tag = "type",
    content = "name",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ToolChoice {
    /// Lets the model decide whether and which tool to call.
    Auto,
    /// Forbids function-tool calls.
    None,
    /// Requires at least one function-tool call.
    Required,
    /// Requires the named declared function tool.
    Specific(String),
}

/// A provider-executed tool with shared cross-provider semantics.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostedTool {
    /// Requests provider-hosted web search.
    WebSearch {
        /// Optional provider-neutral maximum searches for the operation.
        max_uses: Option<u8>,
    },
}

/// Requested language output representation.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResponseFormat {
    /// Ordinary text or tool-call output.
    Text,
    /// Strict output constrained by a caller-provided JSON Schema.
    JsonSchema {
        name: String,
        description: Option<String>,
        schema: Value,
        /// Must remain true at every untrusted boundary.
        strict: bool,
    },
}

impl<'de> Deserialize<'de> for ResponseFormat {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
        enum WireFormat {
            Text,
            JsonSchema {
                name: String,
                description: Option<String>,
                schema: Value,
                strict: bool,
            },
        }

        let format = match WireFormat::deserialize(deserializer)? {
            WireFormat::Text => Self::Text,
            WireFormat::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => Self::JsonSchema {
                name,
                description,
                schema,
                strict,
            },
        };
        format
            .validate()
            .map(|()| format)
            .map_err(serde::de::Error::custom)
    }
}

/// Optional generation controls. Unsupported controls must be rejected by the
/// selected adapter during Prepare, never silently omitted.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LanguageSettings {
    max_output_tokens: Option<u32>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    seed: Option<i64>,
    stop: Vec<String>,
    reasoning_effort: Option<crate::ReasoningEffortId>,
}

impl<'de> Deserialize<'de> for LanguageSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct WireSettings {
            max_output_tokens: Option<u32>,
            temperature: Option<f64>,
            top_p: Option<f64>,
            seed: Option<i64>,
            stop: Vec<String>,
            reasoning_effort: Option<crate::ReasoningEffortId>,
        }

        let wire = WireSettings::deserialize(deserializer)?;
        let settings = Self {
            max_output_tokens: wire.max_output_tokens,
            temperature: wire.temperature,
            top_p: wire.top_p,
            seed: wire.seed,
            stop: wire.stop,
            reasoning_effort: wire.reasoning_effort,
        };
        settings
            .validate()
            .map(|()| settings)
            .map_err(serde::de::Error::custom)
    }
}

impl LanguageSettings {
    /// Sets a positive bounded output-token limit.
    pub fn with_max_output_tokens(mut self, value: u32) -> Result<Self, SemanticError> {
        self.max_output_tokens = Some(value);
        self.validate()?;
        Ok(self)
    }

    /// Sets finite temperature and nucleus-sampling controls.
    pub fn with_sampling(
        mut self,
        temperature: Option<f64>,
        top_p: Option<f64>,
    ) -> Result<Self, SemanticError> {
        self.temperature = temperature;
        self.top_p = top_p;
        self.validate()?;
        Ok(self)
    }

    #[must_use]
    /// Sets the deterministic sampling seed when supported by the adapter.
    pub const fn with_seed(mut self, seed: i64) -> Self {
        self.seed = Some(seed);
        self
    }

    /// Sets bounded nonempty stop sequences.
    pub fn with_stop(mut self, stop: Vec<String>) -> Result<Self, SemanticError> {
        self.stop = stop;
        self.validate()?;
        Ok(self)
    }

    #[must_use]
    /// Sets requested reasoning effort when supported by the adapter.
    pub fn with_reasoning_effort(mut self, effort: crate::ReasoningEffortId) -> Self {
        self.reasoning_effort = Some(effort);
        self
    }
    /// Replaces the complete reasoning choice, including a return to the adapter default.
    #[must_use]
    pub fn with_optional_reasoning_effort(
        mut self,
        effort: Option<crate::ReasoningEffortId>,
    ) -> Self {
        self.reasoning_effort = effort;
        self
    }

    pub const fn max_output_tokens(&self) -> Option<u32> {
        self.max_output_tokens
    }

    pub const fn temperature(&self) -> Option<f64> {
        self.temperature
    }

    pub const fn top_p(&self) -> Option<f64> {
        self.top_p
    }

    pub const fn seed(&self) -> Option<i64> {
        self.seed
    }

    pub fn stop(&self) -> &[String] {
        &self.stop
    }

    pub fn reasoning_effort(&self) -> Option<&crate::ReasoningEffortId> {
        self.reasoning_effort.as_ref()
    }

    /// Revalidates all optional generation controls and aggregate stop bounds.
    pub fn validate(&self) -> Result<(), SemanticError> {
        if !valid_output_cap(self.max_output_tokens)
            || self
                .temperature
                .is_some_and(|value| !value.is_finite() || !(0.0..=2.0).contains(&value))
            || self
                .top_p
                .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
            || self.stop.len() > MAX_STOP_SEQUENCES
            || self.stop.iter().any(|value| {
                value.is_empty()
                    || value.len() > MAX_STOP_SEQUENCE_BYTES
                    || value.contains(['\0', '\u{7f}'])
            })
        {
            return Err(SemanticError::new(
                "request.invalid_settings",
                "settings",
                "generation settings exceed their finite token, sampling, or stop bounds",
            ));
        }
        Ok(())
    }
}

fn valid_output_cap(cap: Option<u32>) -> bool {
    cap.is_none_or(|cap| (1..=1_000_000).contains(&cap))
}

impl ResponseFormat {
    /// Creates a strict bounded JSON Schema response format.
    pub fn json_schema(
        name: impl Into<String>,
        description: Option<String>,
        schema: Value,
    ) -> Result<Self, SemanticError> {
        let name = name.into();
        validation::tool_name("response_format.name", &name).map_err(|reason| {
            SemanticError::new(
                "response_format.invalid_name",
                "response_format.name",
                reason,
            )
        })?;
        if let Some(description) = &description {
            validation::safe_text(
                "response_format.description",
                description,
                MAX_DESCRIPTION_BYTES,
                true,
            )
            .map_err(|reason| {
                SemanticError::new(
                    "response_format.invalid_description",
                    "response_format.description",
                    reason,
                )
            })?;
        }
        if !matches!(schema, Value::Object(_) | Value::Bool(_)) {
            return Err(SemanticError::new(
                "response_format.invalid_schema",
                "response_format.schema",
                "must be an object or boolean JSON Schema",
            ));
        }
        validate_json("response_format.schema", &schema)?;
        Ok(Self::JsonSchema {
            name,
            description,
            schema,
            strict: true,
        })
    }

    fn validate(&self) -> Result<(), SemanticError> {
        match self {
            Self::Text => Ok(()),
            Self::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => {
                if !strict {
                    return Err(SemanticError::new(
                        "response_format.invalid_strict",
                        "response_format.strict",
                        "JSON Schema response format must be strict",
                    ));
                }
                validation::tool_name("response_format.name", name).map_err(|reason| {
                    SemanticError::new(
                        "response_format.invalid_name",
                        "response_format.name",
                        reason,
                    )
                })?;
                if let Some(description) = description {
                    validation::safe_text(
                        "response_format.description",
                        description,
                        MAX_DESCRIPTION_BYTES,
                        true,
                    )
                    .map_err(|reason| {
                        SemanticError::new(
                            "response_format.invalid_description",
                            "response_format.description",
                            reason,
                        )
                    })?;
                }
                if !matches!(schema, Value::Object(_) | Value::Bool(_)) {
                    return Err(SemanticError::new(
                        "response_format.invalid_schema",
                        "response_format.schema",
                        "must be an object or boolean JSON Schema",
                    ));
                }
                validate_json("response_format.schema", schema)
            }
        }
    }
}

/// An immutable message projection and its exact canonical array length.
/// A projection may still exceed the limit of the eventual request.
pub struct MeasuredMessages<'a> {
    messages: Vec<Cow<'a, Message>>,
    encoded_len: usize,
}

impl std::fmt::Debug for MeasuredMessages<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeasuredMessages")
            .field("count", &self.messages.len())
            .field("encoded_len", &self.encoded_len)
            .finish_non_exhaustive()
    }
}

impl<'a> MeasuredMessages<'a> {
    /// Measures borrowed and owned messages without copying their contents.
    pub fn new(messages: Vec<Cow<'a, Message>>) -> Result<Self, SemanticError> {
        let encoded_len = Self::measure(&messages)?;
        Ok(Self {
            messages,
            encoded_len,
        })
    }

    /// Returns the exact JSON array size for a planning view.
    pub fn measure(messages: &[Cow<'_, Message>]) -> Result<usize, SemanticError> {
        let punctuation = 2 + messages.len().saturating_sub(1);
        messages.iter().try_fold(punctuation, |bytes, message| {
            bytes.checked_add(message.encoded_len()?).ok_or_else(|| {
                SemanticError::new(
                    "request.encoding",
                    "request",
                    "encoded JSON length overflowed",
                )
            })
        })
    }

    /// Returns the messages available for planning.
    #[must_use]
    pub fn messages(&self) -> &[Cow<'a, Message>] {
        &self.messages
    }

    /// Returns the message array size including delimiters and escaping.
    #[must_use]
    pub const fn encoded_len(&self) -> usize {
        self.encoded_len
    }

    /// Replaces selected messages and remeasures only a changed projection.
    pub fn try_replace(
        mut self,
        mut replace: impl FnMut(&Message) -> Result<Option<Message>, SemanticError>,
    ) -> Result<Self, SemanticError> {
        let mut changed = false;
        for message in &mut self.messages {
            if let Some(replacement) = replace(message)? {
                *message = Cow::Owned(replacement);
                changed = true;
            }
        }
        if changed {
            self.encoded_len = Self::measure(&self.messages)?;
        }
        Ok(self)
    }

    /// Checks request relationships and the complete envelope against frozen controls.
    pub fn into_request(
        self,
        options: LanguageRequestOptions,
    ) -> Result<LanguageRequest, SemanticError> {
        let messages = self.messages.into_iter().map(Cow::into_owned).collect();
        LanguageRequest::admit(messages, options, Some(self.encoded_len))
    }
}

/// Validated non-message controls frozen before context planning.
#[derive(Clone, Debug, PartialEq)]
pub struct LanguageRequestOptions {
    tools: std::sync::Arc<[ToolDefinition]>,
    tool_choice: ToolChoice,
    hosted_tools: Vec<HostedTool>,
    response_format: ResponseFormat,
    settings: LanguageSettings,
    extensions: Vec<ProviderExtension>,
    message_byte_budget: usize,
}

impl Default for LanguageRequestOptions {
    fn default() -> Self {
        Self::new(
            Vec::new(),
            ToolChoice::Auto,
            Vec::new(),
            ResponseFormat::Text,
            LanguageSettings::default(),
            Vec::new(),
        )
        .expect("default controls fit the request envelope")
    }
}

impl LanguageRequestOptions {
    /// Validates controls independently of the eventual message projection.
    pub fn new(
        tools: Vec<ToolDefinition>,
        tool_choice: ToolChoice,
        hosted_tools: Vec<HostedTool>,
        response_format: ResponseFormat,
        settings: LanguageSettings,
        extensions: Vec<ProviderExtension>,
    ) -> Result<Self, SemanticError> {
        settings.validate()?;
        validate_tools(&tools, &tool_choice)?;
        validate_hosted_tools(&hosted_tools)?;
        response_format.validate()?;
        validate_extensions(&extensions)?;
        let mut options = Self {
            tools: tools.into(),
            tool_choice,
            hosted_tools,
            response_format,
            settings,
            extensions,
            message_byte_budget: 0,
        };
        options.message_byte_budget = options.compute_message_byte_budget()?;
        Ok(options)
    }

    /// Borrow the admitted tools in the exact order shown to the model.
    pub fn tools(&self) -> &[ToolDefinition] {
        &self.tools
    }

    /// Frozen generation controls, including the selected reasoning effort.
    pub const fn settings(&self) -> &LanguageSettings {
        &self.settings
    }

    /// Exact space for the encoded messages array in the complete request envelope.
    pub const fn message_byte_budget(&self) -> usize {
        self.message_byte_budget
    }

    /// Canonical weight of frozen request controls, measured at construction.
    pub fn encoded_weight(&self) -> usize {
        MAX_REQUEST_BYTES - self.message_byte_budget + 2
    }

    fn compute_message_byte_budget(&self) -> Result<usize, SemanticError> {
        let view = LanguageRequestWire {
            messages: &[],
            tools: &self.tools,
            tool_choice: &self.tool_choice,
            hosted_tools: &self.hosted_tools,
            response_format: &self.response_format,
            settings: &self.settings,
            extensions: &self.extensions,
        };
        let bytes = validation::encoded_len(&view)
            .map_err(|reason| SemanticError::new("request.encoding", "request", reason))?;
        MAX_REQUEST_BYTES
            // The empty messages array contributed exactly the two ASCII bytes [].
            // Remove it to obtain envelope overhead, then budget the replacement array.
            .checked_sub(bytes - 2)
            .filter(|budget| *budget >= 2)
            .ok_or_else(|| {
                SemanticError::new(
                    "request.too_large",
                    "request",
                    "controls exceed the request envelope",
                )
            })
    }
}

// The budget and request use this same wire view; field additions cannot silently
// omit overhead from one serialization path.
#[derive(Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
struct LanguageRequestWire<'a> {
    messages: &'a [Message],
    tools: &'a [ToolDefinition],
    tool_choice: &'a ToolChoice,
    hosted_tools: &'a [HostedTool],
    response_format: &'a ResponseFormat,
    settings: &'a LanguageSettings,
    extensions: &'a [ProviderExtension],
}

/// One validated language request; cloned requests share immutable backing storage.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(
    any(test, feature = "schema"),
    schemars(with = "LanguageRequestWire<'static>")
)]
pub struct LanguageRequest {
    data: std::sync::Arc<LanguageRequestData>,
    retention: Option<std::sync::Arc<Vec<std::sync::Arc<dyn Send + Sync>>>>,
}
#[derive(Clone, Debug, PartialEq)]
struct LanguageRequestData {
    encoded_weight: usize,
    unique_media_bytes: u64,
    messages: Vec<Message>,
    tools: std::sync::Arc<[ToolDefinition]>,
    tool_choice: ToolChoice,
    hosted_tools: Vec<HostedTool>,
    response_format: ResponseFormat,
    settings: LanguageSettings,
    extensions: Vec<ProviderExtension>,
}
impl std::fmt::Debug for LanguageRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.data.fmt(f)
    }
}
impl PartialEq for LanguageRequest {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl Serialize for LanguageRequest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        LanguageRequestWire {
            messages: &self.data.messages,
            tools: &self.data.tools,
            tool_choice: &self.data.tool_choice,
            hosted_tools: &self.data.hosted_tools,
            response_format: &self.data.response_format,
            settings: &self.data.settings,
            extensions: &self.data.extensions,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LanguageRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireRequest {
            messages: Vec<Message>,
            tools: Vec<ToolDefinition>,
            tool_choice: ToolChoice,
            hosted_tools: Vec<HostedTool>,
            response_format: ResponseFormat,
            settings: LanguageSettings,
            extensions: Vec<ProviderExtension>,
        }

        let wire = WireRequest::deserialize(deserializer)?;
        let unique_media_bytes =
            Self::validate_messages(&wire.messages).map_err(serde::de::Error::custom)?;
        let mut request = Self {
            data: std::sync::Arc::new(LanguageRequestData {
                encoded_weight: 0,
                unique_media_bytes,
                messages: wire.messages,
                tools: wire.tools.into(),
                tool_choice: wire.tool_choice,
                hosted_tools: wire.hosted_tools,
                response_format: wire.response_format,
                settings: wire.settings,
                extensions: wire.extensions,
            }),
            retention: None,
        };
        request
            .refresh_weight()
            .map(|()| request)
            .map_err(serde::de::Error::custom)
    }
}

impl LanguageRequest {
    /// Attaches opaque resource ownership, excluded from wire bytes and equality.
    #[must_use]
    pub fn with_retention<T: Send + Sync + 'static>(mut self, guard: T) -> Self {
        let owners = self.retention.get_or_insert_with(Default::default);
        std::sync::Arc::make_mut(owners).push(std::sync::Arc::new(guard));
        self
    }
    /// Returns the cached exact canonical weight established at validation.
    pub fn encoded_weight(&self) -> usize {
        self.data.encoded_weight
    }
    /// Declared resident bytes counting each complete media descriptor once.
    /// Every occurrence still counts toward the request's aggregate input limits.
    pub fn unique_media_bytes(&self) -> u64 {
        self.data.unique_media_bytes
    }
    /// Tightens a unique request before dispatch. All retained owners remain valid
    /// since the only changed field is a decimal integer that cannot grow.
    #[must_use]
    pub fn fit_output_cap(&mut self, profile: &LanguageProfile) -> bool {
        let Some(cap) = self.settings().max_output_tokens() else {
            return false;
        };
        let fitted = profile.fitted_output_cap(cap, (self.encoded_weight() as u64).div_ceil(4));
        if fitted == cap {
            return false;
        }
        let Some(data) = std::sync::Arc::get_mut(&mut self.data) else {
            return false;
        };
        data.encoded_weight -= (cap.ilog10() - fitted.ilog10()) as usize;
        data.settings.max_output_tokens = Some(fitted);
        true
    }

    fn mutable(&mut self) -> Result<&mut LanguageRequestData, SemanticError> {
        if self.retention.is_some() {
            return Err(SemanticError::new(
                "request.retained",
                "request",
                "retained request is immutable",
            ));
        }
        Ok(std::sync::Arc::make_mut(&mut self.data))
    }

    /// Creates a request from one or more validated messages with default controls.
    pub fn new(messages: Vec<Message>) -> Result<Self, SemanticError> {
        Self::new_with_options(messages, LanguageRequestOptions::default())
    }

    /// Validates messages and their aggregate allowance using already-validated controls.
    pub fn new_with_options(
        messages: Vec<Message>,
        options: LanguageRequestOptions,
    ) -> Result<Self, SemanticError> {
        Self::admit(messages, options, None)
    }

    fn admit(
        messages: Vec<Message>,
        options: LanguageRequestOptions,
        measured: Option<usize>,
    ) -> Result<Self, SemanticError> {
        let unique_media_bytes = Self::validate_messages(&messages)?;
        let bytes = match measured {
            Some(bytes) => bytes,
            None => validation::encoded_len(&messages)
                .map_err(|reason| SemanticError::new("request.encoding", "request", reason))?,
        };
        if bytes > options.message_byte_budget {
            return Err(SemanticError::new(
                "request.too_large",
                "request",
                format!("canonical encoding exceeds {MAX_REQUEST_BYTES} bytes"),
            ));
        }
        Ok(Self {
            data: std::sync::Arc::new(LanguageRequestData {
                encoded_weight: MAX_REQUEST_BYTES - options.message_byte_budget + bytes,
                unique_media_bytes,
                messages,
                tools: options.tools,
                tool_choice: options.tool_choice,
                hosted_tools: options.hosted_tools,
                response_format: options.response_format,
                settings: options.settings,
                extensions: options.extensions,
            }),
            retention: None,
        })
    }

    /// Adds function tools and a selection policy that must reference them consistently.
    pub fn with_tools(
        mut self,
        tools: Vec<ToolDefinition>,
        tool_choice: ToolChoice,
    ) -> Result<Self, SemanticError> {
        let request = self.mutable()?;
        request.tools = tools.into();
        request.tool_choice = tool_choice;
        self.refresh_weight()?;
        Ok(self)
    }

    /// Adds bounded provider-hosted tools with shared semantics.
    pub fn with_hosted_tools(
        mut self,
        hosted_tools: Vec<HostedTool>,
    ) -> Result<Self, SemanticError> {
        self.mutable()?.hosted_tools = hosted_tools;
        self.refresh_weight()?;
        Ok(self)
    }

    /// Selects text or strict structured output.
    pub fn with_response_format(
        mut self,
        response_format: ResponseFormat,
    ) -> Result<Self, SemanticError> {
        self.mutable()?.response_format = response_format;
        self.refresh_weight()?;
        Ok(self)
    }

    /// Adds bounded provider-private request extensions.
    pub fn with_extensions(
        mut self,
        extensions: Vec<ProviderExtension>,
    ) -> Result<Self, SemanticError> {
        self.mutable()?.extensions = extensions;
        self.refresh_weight()?;
        Ok(self)
    }

    /// Replaces the optional generation controls.
    pub fn with_settings(mut self, settings: LanguageSettings) -> Result<Self, SemanticError> {
        self.mutable()?.settings = settings;
        self.refresh_weight()?;
        Ok(self)
    }

    pub fn messages(&self) -> &[Message] {
        &self.data.messages
    }

    /// Consumes this request, transferring its messages without cloning them.
    pub fn into_messages(self) -> Result<Vec<Message>, SemanticError> {
        if self.retention.is_some() {
            return Err(SemanticError::new(
                "request.retained",
                "request",
                "retained messages require a separately admitted copy",
            ));
        }
        Ok(std::sync::Arc::unwrap_or_clone(self.data).messages)
    }

    /// Returns caller-executed function tools exposed to the model.
    pub fn tools(&self) -> &[ToolDefinition] {
        &self.data.tools
    }

    pub fn tool_choice(&self) -> &ToolChoice {
        &self.data.tool_choice
    }

    /// Returns provider-executed tools requested for the operation.
    pub fn hosted_tools(&self) -> &[HostedTool] {
        &self.data.hosted_tools
    }

    pub fn response_format(&self) -> &ResponseFormat {
        &self.data.response_format
    }

    pub fn settings(&self) -> &LanguageSettings {
        &self.data.settings
    }

    pub fn extensions(&self) -> &[ProviderExtension] {
        &self.data.extensions
    }

    /// Returns deterministic canonical JSON bytes for identity and persistence.
    ///
    /// Construction and deserialization establish this closed type's invariant;
    /// callers may invoke [`Self::validate`] explicitly when they need a separate check.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        let mut bytes = Vec::with_capacity(self.encoded_weight());
        self.write_canonical(&mut bytes)?;
        Ok(bytes)
    }

    /// Revalidates deserialized request structure, relationships, and aggregate bounds.
    pub fn validate(&self) -> Result<(), SemanticError> {
        for message in self.messages() {
            message.validate()?;
        }
        Self::validate_messages(self.messages())?;
        self.validate_controls_and_weight().map(|_| ())
    }

    fn refresh_weight(&mut self) -> Result<(), SemanticError> {
        let weight = self.validate_controls_and_weight()?;
        std::sync::Arc::make_mut(&mut self.data).encoded_weight = weight;
        Ok(())
    }

    fn validate_controls_and_weight(&self) -> Result<usize, SemanticError> {
        self.data.settings.validate()?;
        validate_tools(&self.data.tools, &self.data.tool_choice)?;
        validate_hosted_tools(&self.data.hosted_tools)?;
        self.data.response_format.validate()?;
        validate_extensions(&self.data.extensions)?;
        self.validate_aggregate_size()
    }

    fn validate_messages(messages: &[Message]) -> Result<u64, SemanticError> {
        if messages.is_empty() || messages.len() > MAX_MESSAGES {
            return Err(SemanticError::new(
                "request.invalid_messages",
                "messages",
                format!("must contain 1..={MAX_MESSAGES} messages"),
            ));
        }
        let mut calls = BTreeMap::new();
        let mut media = HashSet::new();
        let mut occurrences = 0;
        let mut remaining = MAX_LANGUAGE_MEDIA_BYTES;
        for block in messages.iter().flat_map(Message::content) {
            let parts = match block {
                MessageContent::ToolCall(call) => {
                    if calls.insert(call.id.as_str(), false).is_some() {
                        return Err(SemanticError::new(
                            "request.duplicate_tool_call",
                            "messages",
                            format!("tool call id {} is not conversation-wide unique", call.id),
                        ));
                    }
                    continue;
                }
                MessageContent::ToolResult {
                    call_id, content, ..
                } => {
                    let Some(answered) = calls.get_mut(call_id.as_str()) else {
                        return Err(SemanticError::new(
                            "request.orphan_tool_result",
                            "messages",
                            format!("tool result {call_id} has no earlier retained assistant call"),
                        ));
                    };
                    if *answered {
                        return Err(SemanticError::new(
                            "request.duplicate_tool_result",
                            "messages",
                            format!("tool call id {call_id} has more than one result"),
                        ));
                    }
                    *answered = true;
                    content.as_slice()
                }
                MessageContent::Image(_) | MessageContent::Audio(_) => std::slice::from_ref(block),
                MessageContent::Text { .. }
                | MessageContent::Reasoning { .. }
                | MessageContent::File { .. } => continue,
            };
            // A typed Tool result contains only text, image and audio parts.
            for part in parts {
                let (MessageContent::Image(descriptor) | MessageContent::Audio(descriptor)) = part
                else {
                    continue;
                };
                occurrences += 1;
                if occurrences > MAX_LANGUAGE_MEDIA_OCCURRENCES {
                    return Err(SemanticError::new(
                        "request.too_many_media",
                        "messages",
                        format!(
                            "must contain at most {MAX_LANGUAGE_MEDIA_OCCURRENCES} media occurrences"
                        ),
                    ));
                }
                remaining = remaining
                    .checked_sub(descriptor.byte_len())
                    .ok_or_else(|| {
                        SemanticError::new(
                            "request.media_bytes_exceeded",
                            "messages",
                            format!(
                                "declared media exceeds {MAX_LANGUAGE_MEDIA_BYTES} aggregate bytes"
                            ),
                        )
                    })?;
                media.insert(descriptor);
            }
        }
        // The unique set is a subset of the aggregate charged above.
        Ok(media.into_iter().map(MediaDescriptor::byte_len).sum())
    }

    fn validate_aggregate_size(&self) -> Result<usize, SemanticError> {
        let encoded = validation::encoded_len(self)
            .map_err(|reason| SemanticError::new("request.encoding", "request", reason))?;
        if encoded > MAX_REQUEST_BYTES {
            return Err(SemanticError::new(
                "request.too_large",
                "request",
                format!("canonical encoding exceeds {MAX_REQUEST_BYTES} bytes"),
            ));
        }
        Ok(encoded)
    }

    /// Streams the validated request with sorted object keys, returning its exact byte count.
    pub fn write_canonical(
        &self,
        writer: &mut impl std::io::Write,
    ) -> Result<usize, SemanticError> {
        self.write_sorted_request(writer).map_err(|error| {
            SemanticError::new("request.encoding", "request", error.to_string())
        })?;
        Ok(self.encoded_weight())
    }

    fn write_sorted_request(&self, w: &mut impl std::io::Write) -> std::io::Result<()> {
        use std::io::{Result, Write};

        fn sorted<T: Serialize>(item: &T, w: &mut impl Write) -> Result<()> {
            let mut value = serde_json::to_value(item)?;
            value.sort_all_objects();
            serde_json::to_writer(w, &value)?;
            Ok(())
        }

        fn array<T, W: Write>(
            items: &[T],
            w: &mut W,
            write: fn(&T, &mut W) -> Result<()>,
        ) -> Result<()> {
            w.write_all(b"[")?;
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    w.write_all(b",")?;
                }
                write(item, w)?;
            }
            w.write_all(b"]")
        }

        fn block(item: &MessageContent, w: &mut impl Write) -> Result<()> {
            match item {
                MessageContent::Text { text } => {
                    w.write_all(br#"{"content":{"text":"#)?;
                    serde_json::to_writer(&mut *w, text)?;
                    w.write_all(br#"},"type":"text"}"#)
                }
                MessageContent::Reasoning { text, evidence } => {
                    w.write_all(br#"{"content":{"evidence":"#)?;
                    sorted(evidence, w)?;
                    w.write_all(br#","text":"#)?;
                    serde_json::to_writer(&mut *w, text)?;
                    w.write_all(br#"},"type":"reasoning"}"#)
                }
                MessageContent::ToolResult {
                    call_id,
                    content,
                    is_error,
                } => {
                    w.write_all(br#"{"content":{"call_id":"#)?;
                    serde_json::to_writer(&mut *w, call_id)?;
                    w.write_all(br#","content":"#)?;
                    array(content, w, block)?;
                    w.write_all(br#","is_error":"#)?;
                    w.write_all(if *is_error { b"true" } else { b"false" })?;
                    w.write_all(br#"},"type":"tool_result"}"#)
                }
                other => sorted(other, w),
            }
        }

        fn message(msg: &Message, w: &mut impl Write) -> Result<()> {
            w.write_all(br#"{"content":"#)?;
            array(&msg.content, w, block)?;
            w.write_all(br#","role":"#)?;
            serde_json::to_writer(&mut *w, &msg.role)?;
            w.write_all(b"}")
        }

        w.write_all(br#"{"extensions":"#)?;
        array(&self.data.extensions, w, sorted)?;
        w.write_all(br#","hosted_tools":"#)?;
        array(&self.data.hosted_tools, w, sorted)?;
        w.write_all(br#","messages":"#)?;
        array(&self.data.messages, w, message)?;
        w.write_all(br#","response_format":"#)?;
        sorted(&self.data.response_format, w)?;
        w.write_all(br#","settings":"#)?;
        sorted(&self.data.settings, w)?;
        w.write_all(br#","tool_choice":"#)?;
        sorted(&self.data.tool_choice, w)?;
        w.write_all(br#","tools":"#)?;
        array(&self.data.tools, w, sorted)?;
        w.write_all(b"}")
    }
}

fn validate_tools(tools: &[ToolDefinition], tool_choice: &ToolChoice) -> Result<(), SemanticError> {
    if tools.len() > MAX_TOOLS {
        return Err(SemanticError::new(
            "request.too_many_tools",
            "tools",
            format!("contains more than {MAX_TOOLS} tools"),
        ));
    }
    let mut names = BTreeSet::new();
    let mut schema_bytes = 0usize;
    for tool in tools {
        validation::tool_name("tools.name", tool.name())
            .map_err(|reason| SemanticError::new("tool.invalid_name", "tools", reason))?;
        const { assert!(rsi_tools_protocol::MAXIMUM_TOOL_JSON_DEPTH <= crate::MAX_JSON_DEPTH) };
        if tool.input_schema_nodes() > crate::MAX_JSON_NODES {
            return Err(json_error(
                "tools.input_schema",
                validation::JsonStructureError::TooManyNodes,
            ));
        }
        if !names.insert(tool.name()) {
            return Err(SemanticError::new(
                "request.duplicate_tool",
                "tools",
                "contains duplicate tool names",
            ));
        }
        schema_bytes = schema_bytes.saturating_add(tool.encoded_schema_bytes());
    }
    if schema_bytes > MAX_TOOL_SCHEMA_BYTES {
        return Err(SemanticError::new(
            "request.tool_schemas_too_large",
            "tools",
            format!("schemas exceed {MAX_TOOL_SCHEMA_BYTES} encoded bytes"),
        ));
    }
    match tool_choice {
        ToolChoice::Specific(name) => {
            validation::tool_name("tool_choice.name", name).map_err(|reason| {
                SemanticError::new("request.invalid_tool_choice", "tool_choice", reason)
            })?;
            if !names.contains(name.as_str()) {
                return Err(SemanticError::new(
                    "request.invalid_tool_choice",
                    "tool_choice",
                    "specific tool is not declared",
                ));
            }
        }
        ToolChoice::Required if tools.is_empty() => {
            return Err(SemanticError::new(
                "request.invalid_tool_choice",
                "tool_choice",
                "required tool choice needs at least one declared tool",
            ));
        }
        ToolChoice::Auto | ToolChoice::None | ToolChoice::Required => {}
    }
    Ok(())
}

fn validate_hosted_tools(hosted_tools: &[HostedTool]) -> Result<(), SemanticError> {
    for hosted in hosted_tools {
        match hosted {
            HostedTool::WebSearch {
                max_uses: Some(0 | 17..=u8::MAX),
            } => {
                return Err(SemanticError::new(
                    "request.invalid_hosted_tool",
                    "hosted_tools",
                    "web search max_uses must be 1..=16",
                ));
            }
            HostedTool::WebSearch { .. } => {}
        }
    }
    Ok(())
}

fn validate_extensions(extensions: &[ProviderExtension]) -> Result<(), SemanticError> {
    let mut namespaces = BTreeSet::new();
    for extension in extensions {
        if !namespaces.insert(extension.namespace()) {
            return Err(SemanticError::new(
                "request.duplicate_extension",
                "extensions",
                "contains duplicate extension namespaces",
            ));
        }
    }
    Ok(())
}

fn validate_json(field: &str, value: &Value) -> Result<(), SemanticError> {
    validation::validate_json_structure(value).map_err(|reason| json_error(field, reason))
}

fn json_error(field: &str, reason: validation::JsonStructureError) -> SemanticError {
    let code = match reason {
        validation::JsonStructureError::TooDeep => "json.too_deep",
        validation::JsonStructureError::TooManyNodes => "json.too_many_nodes",
    };
    SemanticError::new(code, field, reason.to_string())
}

/// Rejection at a provider-neutral semantic constructor.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("field `{field}` {reason}")]
pub struct SemanticError {
    code: &'static str,
    field: String,
    reason: String,
}

impl SemanticError {
    pub(crate) fn new(
        code: &'static str,
        field: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            code,
            field: field.into(),
            reason: reason.into(),
        }
    }

    /// Returns the stable machine-readable semantic failure code.
    pub const fn code(&self) -> &'static str {
        self.code
    }

    /// Returns the request field path responsible for rejection.
    pub fn field(&self) -> &str {
        &self.field
    }

    /// Returns the stable human-readable constraint that was violated.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}
