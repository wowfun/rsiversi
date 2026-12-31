//! Provider-neutral, closed, and bounded semantic contracts for `rsi-ai`.

#![deny(unsafe_code)]
#![allow(clippy::missing_errors_doc)] // Closed error types carry the machine-readable conditions.

/// Bounded framing for explicit Portable provider business protocols.
pub mod portable;

/// A provider-reported amount, preserved exactly for display.
#[derive(serde::Serialize)]
pub struct AccountBalance {
    /// Denomination of this amount.
    pub unit: String,
    /// Decimal text, without conversion through a floating point value.
    pub remaining: String,
}

impl std::fmt::Debug for AccountBalance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountBalance").finish_non_exhaustive()
    }
}

/// One explicit observation of a provider account.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderQuota {
    /// The account returned balances.
    Available {
        /// Whether the provider considers the balance sufficient.
        sufficient: bool,
        /// Remaining amounts in their original units.
        balances: Vec<AccountBalance>,
    },
    /// No account API is supported.
    Unsupported,
    /// No usable reply was available.
    Unavailable,
    /// The provider rejected authentication.
    Expired,
}

mod discovery;
mod error;
pub use discovery::{
    DiscoveredModel, MAX_DISCOVERED_MODELS, MAX_DISCOVERY_BYTES, validate_discovered_models,
};
mod files;
mod language;
mod media;
mod runtime;
mod semantic;
pub use files::file_handle_text;
mod validation;

pub use error::{
    AiError, DispatchStatus, ErrorKind, ErrorPhase, WITHHELD_DIAGNOSTIC, sanitize_error_summary,
    scrub_diagnostic,
};
pub use language::{
    ContentBlock, ContentDelta, ContentDeltaKind, ContentStart, FinishReason, LanguageAssembler,
    LanguageAssemblyError, LanguageEvent, LanguageOutput, LanguagePartialOutput,
    LanguageStreamValidator, ProviderExtension, Source, StreamError, TokenUsage, ToolCall,
    ToolCallKind, Warning,
};
pub use media::{
    ImageAssembler, ImageEvent, ImageOutput, ImageRequest, MAX_IMAGE_OUTPUTS, MediaOutput,
};
pub use rsi_media_protocol::{
    MAXIMUM_IMAGE_DESCRIPTOR_BYTES as MAX_IMAGE_BYTES,
    MAXIMUM_IMAGE_DIMENSION as MAX_IMAGE_DIMENSION, MediaDescriptor, MediaId, MediaKind,
};
pub use rsi_tools_protocol::{
    FreeformFormat, FreeformToolDefinition,
    MAXIMUM_FREEFORM_GRAMMAR_BYTES as MAX_FREEFORM_GRAMMAR_BYTES, ToolDefinition,
};
mod description;
pub use description::LanguageModelDescription;
pub use runtime::{
    AiCapability, AiContractError, DeferredLanguageBatch, DeferredLanguageCall,
    DeferredLanguageCheckpoint, DeferredLanguageStream, DeferredStatus, ImageCall,
    ImageCallContract, ImageStream, LanguageCall, LanguageCallContract, LanguageCallOrigin,
    LanguageModelPage, LanguageModels, LanguageModelsContract, LanguageStream, LanguageToolReplay,
    MAX_LANGUAGE_MODEL_PAGE, ModelRef, ModelsError, PreparedCallSnapshot,
    PreparedDeferredLanguageCall, PreparedImageCall, PreparedLanguageCall, RetryPolicy,
    deferred_unsupported,
};
pub use semantic::{
    HostedTool, ImageToolResultCapability, ImageToolResultMode, LanguageModelLimits,
    LanguageModelProfiles, LanguageProfile, LanguageRequest, LanguageRequestOptions,
    LanguageSettings, MAX_ACCEPTED_PROVIDER_EXTENSIONS, MAX_BLOCKS_PER_MESSAGE,
    MAX_DESCRIPTION_BYTES, MAX_LANGUAGE_MEDIA_BYTES, MAX_LANGUAGE_MEDIA_OCCURRENCES,
    MAX_LANGUAGE_MODEL_PROFILES, MAX_MESSAGES, MAX_STOP_SEQUENCE_BYTES, MAX_STOP_SEQUENCES,
    MeasuredMessages, Message, MessageContent, MessageRole, ProviderExtensionFormat,
    ResponseFormat, ReviewCalibration, SemanticError, ToolChoice, ToolDialect,
};
pub use validation::{
    JsonStructureError, identifier as validate_identifier, json_escaped_char_len,
    json_escaped_str_len, model_display_name as validate_model_display_name,
    validate_json_structure, validated_compact_json_fits, validated_compact_json_len,
};

/// Maximum UTF-8 bytes retained while assembling one language response.
pub const MAX_LANGUAGE_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum normalized events in one complete language stream.
/// Maximum content blocks retained in one language response.
pub const MAX_CONTENT_BLOCKS: usize = 256;
/// Maximum citeable sources retained in one language response.
pub const MAX_SOURCES: usize = 256;
/// Maximum warnings retained in one language response.
pub const MAX_WARNINGS: usize = 256;
/// Maximum bytes in a provider-neutral identifier.
pub const MAX_ID_BYTES: usize = 255;
/// Maximum UTF-8 bytes in an optional operator-configured model display name.
pub const MAX_MODEL_DISPLAY_NAME_BYTES: usize = 256;
/// Maximum bytes in a provider extension or replay envelope.
pub const MAX_EXTENSION_BYTES: usize = 256 * 1024;
/// Maximum UTF-8 bytes retained in one safe error summary.
pub const MAX_ERROR_SUMMARY_BYTES: usize = 4 * 1024;
/// Maximum nesting accepted in arbitrary provider-neutral JSON.
pub const MAX_JSON_DEPTH: usize = 64;
/// Maximum scalar, array, and object nodes accepted in arbitrary JSON.
pub const MAX_JSON_NODES: usize = 65_536;
/// Maximum canonical bytes in one language request.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
/// Maximum tools in one language request.
pub const MAX_TOOLS: usize = 1_024;
/// Maximum aggregate canonical bytes in tool schemas.
pub const MAX_TOOL_SCHEMA_BYTES: usize = 2 * 1024 * 1024;
/// Maximum raw bytes in one normalized binary chunk.
pub const MAX_BINARY_CHUNK_BYTES: usize = 256 * 1024;

mod effort;
pub use effort::{
    MAX_REASONING_EFFORT_BYTES, PreparedLanguageSettings, ReasoningEffortId, ReasoningEffortProfile,
};
