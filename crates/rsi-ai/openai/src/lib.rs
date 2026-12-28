//! Official `OpenAI` adapters for Responses and Images.

#![deny(unsafe_code)]
#![allow(clippy::missing_errors_doc)] // AiError carries the public failure taxonomy.

use rsi_ai_provider::{EffortValues, ModelCatalog};

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
    sync::{Arc, Mutex},
};

use async_stream::{stream, try_stream};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use bytes::Bytes;
use futures_util::StreamExt as _;
use http::{HeaderValue, Method};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use rsi_ai_protocol::{
    AiError, ContentDelta, ContentStart, DispatchStatus, ErrorKind, ErrorPhase, FinishReason,
    HostedTool, ImageEvent, ImageRequest, LanguageEvent, LanguageModelLimits, LanguageRequest,
    MAX_LANGUAGE_OUTPUT_BYTES, MessageContent, MessageRole, ProviderExtension, ResponseFormat,
    Source, TokenUsage, ToolCallKind, ToolChoice, ToolDefinition, validate_json_structure,
};
use rsi_ai_provider::{
    AbortSignal, AdapterFuture, DeferredLanguageAdapterHandle, DeferredLanguageAdapterStream,
    DeferredLanguageBatch, DeferredLanguageCheckpoint, DeferredLanguageOperation, DeferredStatus,
    ImageAdapter, ImageAdapterStream, ImageRegistrarContract, LanguageAdapter,
    LanguageAdapterStream, LanguageRegistrarContract, PrepareContext, Prepared,
    ProviderPublication, ProviderRegistration,
};
use rsi_ai_transport::{
    BoundedJsonExtractor, ByteStream, HttpRequest, HttpTransport, JsonBase64Replacement,
    JsonExtractEvent, JsonExtractionLimits, JsonProjectionLimits, JsonRequestBody,
    MAX_PROVIDER_REQUEST_BODY_BYTES, SseTermination, TransportError, decode_sse,
    invalid_request_error, json_base64_body, project_json_body, provider_error as ai_error,
    provider_http_error, reclassify_context_limit, transport_body_error, transport_connect_error,
    transport_json_response_error, transport_stream_error,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

// Ten maximum-size (32 MiB) decoded images require about 427 MiB of base64;
// the remaining headroom covers the bounded JSON envelope. This limits total
// streamed response bytes; the incremental extractor does not retain that sum.
const MAX_JSON_BODY_BYTES: usize = 448 * 1024 * 1024;
const MAX_IMAGE_ENVELOPE_BYTES: usize = 1024 * 1024;
const MAX_IMAGE_ITEM_JSON_BYTES: usize = 43 * 1024 * 1024;
// A full deferred Response may repeat the maximum decoded Language output.
// JSON can encode one UTF-8 byte as a six-byte `\u00XX` escape; the remaining
// MiB bounds identifiers, status, usage, and structural envelope data.
const MAX_DEFERRED_CONTROL_BODY_BYTES: usize = MAX_LANGUAGE_OUTPUT_BYTES * 6 + 1024 * 1024;
const OUTPUT_CHUNK_BYTES: usize = 256 * 1024;
const ENCODED_OUTPUT_CHUNK_BYTES: usize = (OUTPUT_CHUNK_BYTES / 3) * 4;
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Responses history and remote operation capabilities selected by the endpoint owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResponsesState {
    /// Response identities may retain reasoning and support deferred operations.
    Stored,
    /// Every request carries its own history, including plain reasoning.
    Stateless,
}

/// Shared exact error categories for Responses and compatible Chat stream failures.
#[must_use]
pub fn stream_error_kind(code: Option<&str>) -> ErrorKind {
    match code {
        Some("context_length_exceeded") => ErrorKind::ContextLimit,
        Some("invalid_api_key") => ErrorKind::Authentication,
        Some("insufficient_quota") => ErrorKind::Quota,
        Some("rate_limit_exceeded") => ErrorKind::RateLimited,
        Some("upstream_error") => ErrorKind::Transport,
        _ => ErrorKind::Server,
    }
}

/// Keeps the original API base allocation when removing trailing slashes.
pub fn normalize_endpoint(endpoint: impl Into<String>) -> String {
    let mut endpoint = endpoint.into();
    endpoint.truncate(endpoint.trim_end_matches('/').len());
    endpoint
}

/// Fixed endpoint policy shared by the Responses and Images adapters.
#[derive(Clone, Debug)]
pub struct OpenAiConfig {
    endpoint: String,
    catalog: ModelCatalog,
    disabled_reasoning_alias: Option<rsi_ai_protocol::ReasoningEffortId>,
    stream_idle_timeout: Option<std::time::Duration>,
    responses_path: String,
    responses_state: ResponsesState,
    responses_developer_role: MessageRole,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            endpoint: "https://api.openai.com".to_owned(),
            catalog: ModelCatalog::default(),
            disabled_reasoning_alias: None,
            stream_idle_timeout: None,
            responses_path: "/v1/responses".into(),
            responses_state: ResponsesState::Stored,
            responses_developer_role: MessageRole::Developer,
        }
    }
}

impl OpenAiConfig {
    /// Selects the streaming language idle timeout; Images are unchanged.
    pub fn with_stream_idle_timeout(
        mut self,
        timeout: std::time::Duration,
    ) -> Result<Self, AiError> {
        if timeout.is_zero() {
            return Err(invalid_request_error("stream idle timeout must be nonzero"));
        }
        self.stream_idle_timeout = Some(timeout);
        Ok(self)
    }

    /// Maps one endpoint-owned disabled-reasoning ID to Responses `none`.
    /// The semantic profile and original request identity are preserved.
    #[must_use]
    pub fn with_disabled_reasoning_alias(
        mut self,
        alias: rsi_ai_protocol::ReasoningEffortId,
    ) -> Self {
        self.disabled_reasoning_alias = Some(alias);
        self
    }

    /// Creates endpoint policy after validating every capability URL.
    pub fn new(endpoint: impl Into<String>) -> Result<Self, AiError> {
        let config = Self {
            endpoint: normalize_endpoint(endpoint),
            ..Self::default()
        };
        for path in ["/v1/responses", "/v1/images/generations"] {
            HttpRequest::new(Method::POST, config.url(path)).map_err(invalid_request_error)?;
        }
        Ok(config)
    }

    /// Selects bounded Responses wire policy without changing Images URLs.
    pub fn with_responses_options(
        mut self,
        path: impl Into<String>,
        state: ResponsesState,
        developer_role: MessageRole,
    ) -> Result<Self, AiError> {
        let path = path.into();
        if !path.starts_with('/')
            || path.len() > 1024
            || !path.is_ascii()
            || path.contains(['?', '#'])
            || !matches!(developer_role, MessageRole::System | MessageRole::Developer)
        {
            return Err(invalid_language_profile(
                "invalid Responses path or instruction role",
            ));
        }
        HttpRequest::new(Method::POST, self.url(&path)).map_err(invalid_request_error)?;
        self.responses_path = path;
        self.responses_state = state;
        self.responses_developer_role = developer_role;
        Ok(self)
    }

    /// Adds one exact model-capacity profile; duplicates and oversized maps fail.
    pub fn with_model_profile(
        mut self,
        model: impl Into<String>,
        limits: LanguageModelLimits,
    ) -> Result<Self, AiError> {
        self.catalog.insert(model, limits)?;
        Ok(self)
    }

    /// Declares an optional UI display name for an already configured model.
    pub fn with_display_name(
        mut self,
        model: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<Self, AiError> {
        self.catalog
            .declare_display_name(model.into(), name.into())?;
        Ok(self)
    }

    /// Declares exact reasoning choices for an already configured model.
    pub fn with_reasoning_efforts(
        mut self,
        model: impl Into<String>,
        efforts: rsi_ai_protocol::ReasoningEffortProfile,
    ) -> Result<Self, AiError> {
        self.catalog.declare_efforts(model.into(), efforts)?;
        Ok(self)
    }

    /// Borrows the configured API base and language path for the owning deployment.
    pub fn language_route(&self) -> (&str, &str) {
        (&self.endpoint, &self.responses_path)
    }

    /// Installs the validated deployment catalog in place of any previous declarations.
    #[must_use]
    pub fn with_catalog(mut self, catalog: ModelCatalog) -> Self {
        self.catalog = catalog;
        self
    }

    fn url(&self, path: &str) -> String {
        endpoint_url(&self.endpoint, path)
    }
}

/// Preserves custom API prefixes and explicit non-versioned paths while accepting
/// both an `OpenAI` origin and the commonly supplied `/v1` API base.
#[must_use]
pub fn endpoint_url(endpoint: &str, path: &str) -> String {
    let endpoint = endpoint.trim_end_matches('/');
    let path = if endpoint.ends_with("/v1") && path.starts_with("/v1/") {
        &path[3..]
    } else {
        path
    };
    format!("{endpoint}{path}")
}

fn invalid_language_profile(message: impl AsRef<str>) -> AiError {
    ai_error(
        ErrorKind::InvalidRequest,
        ErrorPhase::Prepare,
        DispatchStatus::NotStarted,
        message,
    )
}

macro_rules! http_adapter {
    ($name:ident) => {
        #[derive(Clone)]
        pub struct $name {
            config: Arc<OpenAiConfig>,
            transport: Arc<dyn HttpTransport>,
        }

        impl $name {
            #[must_use]
            /// Binds the official endpoint policy to the no-retry HTTP transport.
            pub fn new(
                config: impl Into<Arc<OpenAiConfig>>,
                transport: Arc<dyn HttpTransport>,
            ) -> Self {
                Self {
                    config: config.into(),
                    transport,
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter
                    .debug_struct(stringify!($name))
                    .field("config", &self.config)
                    .field("transport", &self.transport)
                    .finish()
            }
        }
    };
}

http_adapter!(OpenAiResponsesAdapter);
http_adapter!(OpenAiImageAdapter);

pub mod discovery;
mod media;
mod responses;
mod shared;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenAiPluginConfig {
    deployment: String,
    credential: rsi_credentials_protocol::CredentialRef,
    endpoint: String,
    language: bool,
    image: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    language_models: BTreeMap<String, LanguageModelLimits>,
    #[serde(default)]
    model_names: BTreeMap<String, String>,
    #[serde(default)]
    reasoning_efforts: BTreeMap<String, rsi_ai_protocol::ReasoningEffortProfile>,
    #[serde(default)]
    image_input: BTreeMap<String, bool>,
    #[serde(default)]
    reasoning_values: EffortValues,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_policy: Option<rsi_ai_provider::DeploymentRetryPolicy>,
}

#[derive(Debug)]
struct PreparedOpenAiPlugin {
    deployment: String,
    credential: rsi_credentials_protocol::CredentialRef,
    retry_policy: rsi_ai_provider::DeploymentRetryPolicy,
    language: bool,
    image: bool,
    adapter: OpenAiConfig,
}

/// Ordinary plugin factory for one explicit `OpenAI` deployment.
#[derive(Clone, Default)]
pub struct OpenAiFactory {
    transport: Option<Arc<dyn HttpTransport>>,
}

impl OpenAiFactory {
    /// Uses an injected no-retry transport for deterministic embedders and tests.
    #[must_use]
    pub fn with_transport(transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            transport: Some(transport),
        }
    }
}

impl fmt::Debug for OpenAiFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenAiFactory")
            .field("injected_transport", &self.transport.is_some())
            .finish()
    }
}

#[async_trait]
impl rsi_meta::PluginFactory for OpenAiFactory {
    fn prepare(
        &self,
        desired: &rsi_meta::ConfigValue,
    ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
        let config: OpenAiPluginConfig = OpenAiPluginConfig::deserialize(desired)
            .map_err(|error| rsi_meta::MetaError::InvalidInput(error.to_string()))?;
        rsi_ai_protocol::validate_identifier("deployment", &config.deployment)
            .map_err(rsi_meta::MetaError::InvalidInput)?;
        if !config.language && !config.image {
            return Err(rsi_meta::MetaError::InvalidInput(
                "OpenAI deployment must enable Language, Image, or both".into(),
            ));
        }
        if config.language == config.language_models.is_empty() {
            return Err(rsi_meta::MetaError::InvalidInput(
                "OpenAI Language requires a nonempty exact model map, and disabled Language requires an empty map"
                    .into(),
            ));
        }
        let mut adapter = OpenAiConfig::new(config.endpoint)
            .map_err(|error| rsi_meta::MetaError::InvalidInput(error.to_string()))?;
        if let Some(path) = config.path {
            adapter = adapter
                .with_responses_options(path, ResponsesState::Stored, MessageRole::Developer)
                .map_err(|error| rsi_meta::MetaError::InvalidInput(error.to_string()))?;
        }
        adapter.catalog = ModelCatalog::new(
            config.language_models,
            config.model_names,
            config.reasoning_efforts,
            config.image_input,
            config.reasoning_values,
        )
        .map_err(|error| rsi_meta::MetaError::InvalidInput(error.to_string()))?;
        let retained = size_of::<PreparedOpenAiPlugin>()
            + adapter.endpoint.len()
            + adapter.responses_path.len()
            + adapter.catalog.retained_bytes(
                &config.deployment,
                &config.credential,
                config.retry_policy.as_ref(),
            );
        let language = config.language;
        let image = config.image;
        let mut prepared = rsi_meta::PreparedActivation::unchanged_with_state(
            PreparedOpenAiPlugin {
                deployment: config.deployment,
                credential: config.credential,
                retry_policy: config.retry_policy.unwrap_or_default(),
                language,
                image,
                adapter,
            },
            retained,
        );
        if language {
            prepared = prepared.requiring_local::<LanguageRegistrarContract>();
        }
        if image {
            prepared = prepared.requiring_local::<ImageRegistrarContract>();
        }
        Ok(prepared)
    }

    async fn activate(&self, mut plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
        let prepared = plan.take_state::<PreparedOpenAiPlugin>()?;
        let generation = plan
            .context()
            .owner()
            .ok_or_else(|| rsi_meta::MetaError::Activation("provider has no Fiber owner".into()))?
            .1
            .0;
        let transport: Arc<dyn HttpTransport> = match &self.transport {
            Some(transport) => Arc::clone(transport),
            None => Arc::new(
                rsi_ai_transport::ReqwestTransport::new()
                    .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?,
            ),
        };
        let endpoint_fingerprint = format!(
            "sha256-{}",
            hex::encode(Sha256::digest(prepared.adapter.endpoint.as_bytes()))
        );
        let mut registration = ProviderRegistration::builder(&prepared.deployment, "openai")
            .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?
            .with_retry_policy(prepared.retry_policy)
            .with_credential(prepared.credential)
            .with_protocol("openai-responses", "http", endpoint_fingerprint)
            .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?
            .with_image_protocol("openai-images")
            .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?
            .with_config_generation(generation);
        let adapter = Arc::new(prepared.adapter);
        if prepared.language {
            registration = registration.with_language(OpenAiResponsesAdapter::new(
                Arc::clone(&adapter),
                Arc::clone(&transport),
            ));
        }
        if prepared.image {
            registration = registration.with_image(OpenAiImageAdapter::new(adapter, transport));
        }
        let registration = Arc::new(
            registration
                .build()
                .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?,
        );
        let language = if prepared.language {
            Some(plan.local::<LanguageRegistrarContract>()?)
        } else {
            None
        };
        let image = if prepared.image {
            Some(plan.local::<ImageRegistrarContract>()?)
        } else {
            None
        };
        let publication = ProviderPublication::publish(registration, language, image)
            .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?;
        plan.defer(
            "withdraw OpenAI provider facets",
            Box::new(move || {
                Box::pin(async move {
                    drop(publication);
                    Ok(())
                })
            }),
        )
    }
}
