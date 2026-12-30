use std::{collections::BTreeMap, fmt, pin::Pin, sync::Arc};

use async_trait::async_trait;
use futures_util::Stream;
use rsi_credentials_protocol::CredentialSource;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::{
    AiError, ErrorKind, ImageEvent, ImageRequest, LanguageEvent, LanguageRequest,
    MAX_CONTENT_BLOCKS, MAX_EXTENSION_BYTES, ProviderExtension, validate_identifier,
};

/// Exact live deployment and model selection.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    deployment: String,
    model: String,
}

impl<'de> Deserialize<'de> for ModelRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireModelRef {
            deployment: String,
            model: String,
        }

        let wire = WireModelRef::deserialize(deserializer)?;
        Self::new(wire.deployment, wire.model).map_err(serde::de::Error::custom)
    }
}

impl ModelRef {
    /// Creates one exact route reference without provider guessing or aliases.
    pub fn new(
        deployment: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<Self, AiContractError> {
        let reference = Self {
            deployment: deployment.into(),
            model: model.into(),
        };
        reference.validate()?;
        Ok(reference)
    }

    /// Revalidates a decoded route reference.
    pub fn validate(&self) -> Result<(), AiContractError> {
        validate_identifier("deployment", &self.deployment).map_err(AiContractError::invalid)?;
        validate_identifier("model", &self.model).map_err(AiContractError::invalid)
    }

    /// Returns the exact deployment route key.
    pub fn deployment(&self) -> &str {
        &self.deployment
    }

    /// Returns the exact provider model identifier.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Transfers both identifiers to the selected call's snapshot.
    #[must_use]
    pub fn into_parts(self) -> (String, String) {
        (self.deployment, self.model)
    }
}

/// Public AI capability attached to a prepared snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AiCapability {
    /// Text, multimodal understanding, reasoning, and tool calls.
    Language,
    /// Image generation or editing.
    Image,
}

/// Finite retry facts interpreted only by a durable orchestrator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    max_retries: u8,
    retryable_kinds: Vec<ErrorKind>,
    initial_delay_ms: u64,
    max_delay_ms: u64,
    jitter_per_mille: u16,
    allow_language_regeneration: bool,
}

impl<'de> Deserialize<'de> for RetryPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireRetryPolicy {
            max_retries: u8,
            retryable_kinds: Vec<ErrorKind>,
            initial_delay_ms: u64,
            max_delay_ms: u64,
            jitter_per_mille: u16,
            #[serde(default)]
            allow_language_regeneration: bool,
        }

        let wire = WireRetryPolicy::deserialize(deserializer)?;
        Self::new(
            wire.max_retries,
            wire.retryable_kinds,
            wire.initial_delay_ms,
            wire.max_delay_ms,
            wire.jitter_per_mille,
        )
        .map(|mut policy| {
            policy.allow_language_regeneration = wire.allow_language_regeneration;
            policy
        })
        .map_err(serde::de::Error::custom)
    }
}

impl RetryPolicy {
    /// Eligibility of the next retry after this many retries of the same call.
    pub fn should_retry(
        &self,
        capability: AiCapability,
        error: &AiError,
        attempt: u8,
        codes: &[String],
    ) -> bool {
        attempt < self.max_retries()
            && error.kind() != ErrorKind::Cancelled
            && (self.retryable_kinds().contains(&error.kind())
                || error
                    .provider_code()
                    .is_some_and(|code| codes.iter().any(|item| item == code)))
            && self.permits_dispatch(capability, error.dispatch_status())
            && error
                .retry_after_ms()
                .is_none_or(|delay| delay <= self.max_delay_ms())
    }

    /// Delay for an eligible retry, including the provider hint or caller-sampled jitter.
    pub fn delay_ms(&self, error: &AiError, attempt: u8, sample: u32) -> u64 {
        if let Some(delay) = error.retry_after_ms() {
            return delay;
        }
        let base =
            (self.initial_delay_ms() << attempt.min(self.max_retries())).min(self.max_delay_ms());
        let spread = base * u64::from(self.jitter_per_mille()) / 1_000;
        if spread == 0 {
            return base;
        }
        (base - spread + u64::from(sample) % (2 * spread + 1)).min(self.max_delay_ms())
    }

    /// Creates bounded retry facts; a provider attempt itself never retries.
    pub fn new(
        max_retries: u8,
        retryable_kinds: Vec<ErrorKind>,
        initial_delay_ms: u64,
        max_delay_ms: u64,
        jitter_per_mille: u16,
    ) -> Result<Self, AiContractError> {
        if max_retries > 16
            || retryable_kinds.len() > 16
            || retryable_kinds
                .iter()
                .enumerate()
                .any(|(index, kind)| retryable_kinds[..index].contains(kind))
            || initial_delay_ms == 0
            || initial_delay_ms > max_delay_ms
            || max_delay_ms > 60_000
            || jitter_per_mille > 1_000
        {
            return Err(AiContractError::invalid(
                "retry policy exceeds its attempt, kind, delay, or jitter bounds",
            ));
        }
        Ok(Self {
            max_retries,
            retryable_kinds,
            initial_delay_ms,
            max_delay_ms,
            jitter_per_mille,
            allow_language_regeneration: false,
        })
    }

    /// Permits pure language regeneration after an uncertain outcome, including
    /// known dispatch, potentially
    /// incurring duplicate generation charges. Never authorizes Tool or Image replay.
    #[must_use]
    pub fn with_language_regeneration(mut self) -> Self {
        self.allow_language_regeneration = true;
        self
    }

    /// Checks dispatch independently of the truthful provider dispatch evidence.
    pub fn permits_dispatch(
        &self,
        capability: AiCapability,
        dispatch: crate::DispatchStatus,
    ) -> bool {
        matches!(
            dispatch,
            crate::DispatchStatus::NotStarted | crate::DispatchStatus::NotDispatched
        ) || (self.allow_language_regeneration && capability == AiCapability::Language)
    }

    /// Returns the maximum retries after the initial attempt.
    pub const fn max_retries(&self) -> u8 {
        self.max_retries
    }

    /// The kind list may be empty when a deployment selects only specific provider codes.
    pub fn retryable_kinds(&self) -> &[ErrorKind] {
        &self.retryable_kinds
    }

    /// Returns the initial backoff in milliseconds.
    pub const fn initial_delay_ms(&self) -> u64 {
        self.initial_delay_ms
    }

    /// Returns the maximum backoff in milliseconds.
    pub const fn max_delay_ms(&self) -> u64 {
        self.max_delay_ms
    }

    /// Returns the bounded jitter fraction in per-mille units.
    pub const fn jitter_per_mille(&self) -> u16 {
        self.jitter_per_mille
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            retryable_kinds: vec![
                ErrorKind::RateLimited,
                ErrorKind::Server,
                ErrorKind::Timeout,
                ErrorKind::Transport,
                ErrorKind::OutputValidation,
            ],
            initial_delay_ms: 500,
            max_delay_ms: 10_000,
            jitter_per_mille: 100,
            allow_language_regeneration: false,
        }
    }
}

/// Redacted, persistable facts frozen before external provider I/O.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PreparedCallSnapshot {
    /// Caller-visible call identity unique within the router generation.
    pub call_id: String,
    /// Exact configured provider deployment.
    pub deployment_id: String,
    /// Provider family that owns translation semantics.
    pub provider_family: String,
    /// Typed capability prepared for the call.
    pub capability: AiCapability,
    /// Exact model identifier supplied by the caller.
    pub model: String,
    /// Provider protocol family frozen during preparation.
    pub protocol: String,
    /// Transport kind frozen during preparation.
    pub transport: String,
    /// Redacted endpoint identity suitable for replay diagnostics.
    pub endpoint_fingerprint: String,
    /// Provider Fiber generation pinned by the call.
    pub config_generation: u64,
    /// Redacted source of the resolved credential, when required.
    pub credential_source: Option<CredentialSource>,
    /// Finite retry facts for a durable orchestration layer.
    pub retry_policy: RetryPolicy,
    /// Actual generation-pinned settings for Language; absent for Images.
    pub language_settings: Option<crate::PreparedLanguageSettings>,
}

impl PreparedCallSnapshot {
    /// Revalidates redacted facts decoded from durable state.
    pub fn validate(&self) -> Result<(), AiContractError> {
        for (field, value) in [
            ("call_id", self.call_id.as_str()),
            ("deployment_id", self.deployment_id.as_str()),
            ("provider_family", self.provider_family.as_str()),
            ("model", self.model.as_str()),
            ("protocol", self.protocol.as_str()),
            ("transport", self.transport.as_str()),
            ("endpoint_fingerprint", self.endpoint_fingerprint.as_str()),
        ] {
            validate_identifier(field, value).map_err(AiContractError::invalid)?;
        }
        if self.config_generation == 0 {
            return Err(AiContractError::invalid(
                "prepared snapshot has a zero provider generation",
            ));
        }
        if let Some(source) = &self.credential_source {
            source.validate().map_err(|error| {
                AiContractError::invalid(format!("invalid credential source: {error}"))
            })?;
        }
        if let Some(settings) = &self.language_settings {
            if self.capability != AiCapability::Language {
                return Err(AiContractError::invalid(
                    "Image snapshot contains Language settings",
                ));
            }
            settings
                .validate()
                .map_err(|error| AiContractError::invalid(error.to_string()))?;
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for PreparedCallSnapshot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WirePreparedCallSnapshot {
            call_id: String,
            deployment_id: String,
            provider_family: String,
            capability: AiCapability,
            model: String,
            protocol: String,
            transport: String,
            endpoint_fingerprint: String,
            config_generation: u64,
            credential_source: Option<CredentialSource>,
            retry_policy: RetryPolicy,
            language_settings: Option<crate::PreparedLanguageSettings>,
        }

        let wire = WirePreparedCallSnapshot::deserialize(deserializer)?;
        let snapshot = Self {
            call_id: wire.call_id,
            deployment_id: wire.deployment_id,
            provider_family: wire.provider_family,
            capability: wire.capability,
            model: wire.model,
            protocol: wire.protocol,
            transport: wire.transport,
            endpoint_fingerprint: wire.endpoint_fingerprint,
            config_generation: wire.config_generation,
            credential_source: wire.credential_source,
            retry_policy: wire.retry_policy,
            language_settings: wire.language_settings,
        };
        snapshot
            .validate()
            .map(|()| snapshot)
            .map_err(serde::de::Error::custom)
    }
}

/// Invalid route or durable prepared-call contract.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("invalid AI contract: {message}")]
pub struct AiContractError {
    message: String,
}

impl AiContractError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Pull-based normalized language event stream.
pub type LanguageStream =
    Pin<Box<dyn Stream<Item = Result<LanguageEvent, AiError>> + Send + 'static>>;
/// Pull-based normalized image event stream.
pub type ImageStream = Pin<Box<dyn Stream<Item = Result<ImageEvent, AiError>> + Send + 'static>>;

/// Current provider-side state of one explicitly deferred language response.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DeferredStatus {
    /// Accepted remotely but not yet executing.
    Queued,
    /// Executing or producing resumable output remotely.
    InProgress,
    /// Completed successfully.
    Completed,
    /// Reached a terminal provider failure.
    Failed,
    /// Reached a terminal cancelled state.
    Cancelled,
}

impl DeferredStatus {
    /// Returns whether no later distinct status is valid.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Persistable cursor for a provider-managed background language response.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[cfg_attr(
    any(test, feature = "schema"),
    schemars(with = "DeferredCheckpointWire<'static>")
)]
pub struct DeferredLanguageCheckpoint {
    identity: Arc<DeferredLanguageIdentity>,
    status: DeferredStatus,
    event_stream_terminal: bool,
    sequence_number: Option<u64>,
    provider_state: Option<ProviderExtension>,
}

#[derive(Debug, PartialEq)]
struct DeferredLanguageIdentity {
    call: PreparedCallSnapshot,
    operation_id: String,
}

#[derive(Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
struct DeferredCheckpointWire<'a> {
    call: &'a PreparedCallSnapshot,
    operation_id: &'a str,
    status: DeferredStatus,
    event_stream_terminal: bool,
    sequence_number: Option<u64>,
    provider_state: Option<&'a ProviderExtension>,
}

impl Serialize for DeferredLanguageCheckpoint {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        DeferredCheckpointWire {
            call: &self.identity.call,
            operation_id: &self.identity.operation_id,
            status: self.status,
            event_stream_terminal: self.event_stream_terminal,
            sequence_number: self.sequence_number,
            provider_state: self.provider_state.as_ref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DeferredLanguageCheckpoint {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireCheckpoint {
            call: PreparedCallSnapshot,
            operation_id: String,
            status: DeferredStatus,
            event_stream_terminal: bool,
            sequence_number: Option<u64>,
            provider_state: Option<ProviderExtension>,
        }

        let wire = WireCheckpoint::deserialize(deserializer)?;
        let checkpoint = Self {
            identity: Arc::new(DeferredLanguageIdentity {
                call: wire.call,
                operation_id: wire.operation_id,
            }),
            status: wire.status,
            event_stream_terminal: wire.event_stream_terminal,
            sequence_number: wire.sequence_number,
            provider_state: wire.provider_state,
        };
        checkpoint
            .validate()
            .map(|()| checkpoint)
            .map_err(serde::de::Error::custom)
    }
}

impl DeferredLanguageCheckpoint {
    /// Creates an initial cursor before a resumable stream has been opened.
    pub fn new(
        call: PreparedCallSnapshot,
        operation_id: impl Into<String>,
        status: DeferredStatus,
        provider_state: Option<ProviderExtension>,
    ) -> Result<Self, AiContractError> {
        let checkpoint = Self {
            identity: Arc::new(DeferredLanguageIdentity {
                call,
                operation_id: operation_id.into(),
            }),
            status,
            event_stream_terminal: false,
            sequence_number: None,
            provider_state,
        };
        checkpoint.validate()?;
        Ok(checkpoint)
    }

    /// Revalidates a decoded durable cursor.
    pub fn validate(&self) -> Result<(), AiContractError> {
        self.identity.call.validate()?;
        validate_identifier("operation_id", &self.identity.operation_id)
            .map_err(AiContractError::invalid)?;
        if self.event_stream_terminal
            && (self.sequence_number.is_none() || !self.status.is_terminal())
        {
            return Err(AiContractError::invalid(
                "terminal deferred output requires terminal status and a sequence number",
            ));
        }
        Ok(())
    }

    /// Returns the original frozen call facts.
    pub fn call(&self) -> &PreparedCallSnapshot {
        &self.identity.call
    }

    /// Returns the remote operation identity.
    pub fn operation_id(&self) -> &str {
        &self.identity.operation_id
    }

    /// Returns the latest status.
    pub const fn status(&self) -> DeferredStatus {
        self.status
    }

    /// Returns whether a terminal output event was consumed durably.
    pub const fn event_stream_terminal(&self) -> bool {
        self.event_stream_terminal
    }

    /// Returns the durable provider cursor.
    pub const fn sequence_number(&self) -> Option<u64> {
        self.sequence_number
    }

    /// Returns bounded provider parser state.
    pub const fn provider_state(&self) -> Option<&ProviderExtension> {
        self.provider_state.as_ref()
    }

    /// Applies one status observation without permitting regression.
    pub fn observe_status(&mut self, status: DeferredStatus) -> Result<(), AiContractError> {
        validate_deferred_status_transition(self.status, status)?;
        self.status = status;
        Ok(())
    }

    /// Advances this caller checkpoint after atomically committing one batch.
    pub fn advance(
        &mut self,
        status: DeferredStatus,
        event_stream_terminal: bool,
        sequence_number: u64,
        provider_state: Option<ProviderExtension>,
    ) -> Result<(), AiContractError> {
        validate_deferred_status_transition(self.status, status)?;
        if self.event_stream_terminal && !event_stream_terminal
            || event_stream_terminal && !status.is_terminal()
            || self
                .sequence_number
                .is_some_and(|previous| sequence_number <= previous)
        {
            return Err(AiContractError::invalid(
                "deferred checkpoint status or sequence regressed",
            ));
        }
        self.status = status;
        self.event_stream_terminal = event_stream_terminal;
        self.sequence_number = Some(sequence_number);
        self.provider_state = provider_state;
        Ok(())
    }
}

fn validate_deferred_status_transition(
    current: DeferredStatus,
    next: DeferredStatus,
) -> Result<(), AiContractError> {
    if current.is_terminal() && current != next
        || matches!(
            (current, next),
            (DeferredStatus::InProgress, DeferredStatus::Queued)
        )
    {
        return Err(AiContractError::invalid(
            "deferred checkpoint status regressed or changed after terminal",
        ));
    }
    Ok(())
}

/// One atomic normalized event batch and the checkpoint immediately after it.
#[derive(Clone, Debug, PartialEq)]
pub struct DeferredLanguageBatch {
    events: Vec<LanguageEvent>,
    checkpoint: DeferredLanguageCheckpoint,
}

impl DeferredLanguageBatch {
    /// Couples one bounded event batch with its post-event durable cursor.
    pub fn new(
        events: Vec<LanguageEvent>,
        checkpoint: DeferredLanguageCheckpoint,
    ) -> Result<Self, AiContractError> {
        if events.len() > MAX_CONTENT_BLOCKS + 2 {
            return Err(AiContractError::invalid(
                "deferred Language batch contains too many events",
            ));
        }
        for event in &events {
            event
                .validate()
                .map_err(|error| AiContractError::invalid(error.to_string()))?;
        }
        Ok(Self { events, checkpoint })
    }

    /// Returns events to commit atomically with the checkpoint.
    pub fn events(&self) -> &[LanguageEvent] {
        &self.events
    }

    /// Returns the post-event checkpoint.
    pub const fn checkpoint(&self) -> &DeferredLanguageCheckpoint {
        &self.checkpoint
    }
}

/// Pull-based atomic batches from one deferred resume request.
pub type DeferredLanguageStream =
    Pin<Box<dyn Stream<Item = Result<DeferredLanguageBatch, AiError>> + Send + 'static>>;

/// Provider-I/O-free deferred submission pinned to one provider generation.
#[async_trait]
pub trait PreparedDeferredLanguageCall: fmt::Debug + Send + 'static {
    /// Returns redacted facts that may be committed before Start.
    fn snapshot(&self) -> &PreparedCallSnapshot;
    /// Starts exactly one deferred submission and returns its owned controller.
    async fn start(
        self: Box<Self>,
        cancellation: CancellationToken,
    ) -> Result<Box<dyn DeferredLanguageCall>, AiError>;
}

/// Caller-owned controller for one explicitly deferred language response.
#[async_trait]
pub trait DeferredLanguageCall: fmt::Debug + Send + 'static {
    /// Returns the latest cursor for atomic persistence or rejects an invalid
    /// provider projection.
    fn checkpoint(&self) -> Result<DeferredLanguageCheckpoint, AiError>;
    /// Performs exactly one status request.
    async fn poll(&mut self, cancellation: CancellationToken) -> Result<DeferredStatus, AiError>;
    /// Opens exactly one stream request after the durable cursor.
    async fn resume(
        &mut self,
        cancellation: CancellationToken,
    ) -> Result<DeferredLanguageStream, AiError>;
    /// Performs exactly one explicit cancellation request.
    async fn cancel(&mut self, cancellation: CancellationToken) -> Result<DeferredStatus, AiError>;
}

/// Provider-I/O-free one-shot language call pinned to one provider generation.
#[async_trait]
pub trait PreparedLanguageCall: fmt::Debug + Send + 'static {
    /// Returns redacted facts that may be committed before Start.
    fn snapshot(&self) -> &PreparedCallSnapshot;
    /// Exact codes from this pinned deployment, shared only while the call is live.
    fn retryable_codes(&self) -> Option<Arc<[String]>> {
        None
    }
    /// Consumes this operation and starts exactly one provider attempt.
    async fn start(
        self: Box<Self>,
        cancellation: CancellationToken,
    ) -> Result<LanguageStream, AiError>;
}

/// Provider-I/O-free one-shot image call pinned to one provider generation.
#[async_trait]
pub trait PreparedImageCall: fmt::Debug + Send + 'static {
    /// Returns redacted facts that may be committed before Start.
    fn snapshot(&self) -> &PreparedCallSnapshot;
    /// Consumes this operation and starts exactly one provider attempt.
    async fn start(
        self: Box<Self>,
        cancellation: CancellationToken,
    ) -> Result<ImageStream, AiError>;
}

/// Exact-route Language router service.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LanguageModelPage {
    /// Exact models in strict ascending order, after the requested exclusive cursor.
    pub models: Vec<ModelRef>,
    /// Whether another model existed at enumeration time.
    pub has_more: bool,
    /// Optional operator-configured UI display names keyed by deployment and model ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub display_names: BTreeMap<String, BTreeMap<String, String>>,
}

/// Maximum model references returned by one Language enumeration call.
pub const MAX_LANGUAGE_MODEL_PAGE: usize = 256;

impl LanguageModelPage {
    /// Returns the optional configured UI display name for a model in this page.
    #[must_use]
    pub fn display_name(&self, model: &ModelRef) -> Option<&str> {
        self.display_names
            .get(model.deployment())?
            .get(model.model())
            .map(String::as_str)
    }

    /// Revalidates a page at a transport boundary against its original request.
    pub fn validate(&self, after: Option<&ModelRef>, limit: usize) -> Result<(), AiContractError> {
        if !(1..=MAX_LANGUAGE_MODEL_PAGE).contains(&limit)
            || self.models.len() > limit
            || self.has_more && self.models.len() != limit
            || self.models.windows(2).any(|pair| pair[0] >= pair[1])
            || after.is_some_and(|after| self.models.first().is_some_and(|first| first <= after))
        {
            return Err(AiContractError::invalid("invalid Language model page"));
        }
        for (deployment, entries) in &self.display_names {
            if entries.is_empty() {
                return Err(AiContractError::invalid("invalid Language model page"));
            }
            for (model, name) in entries {
                crate::validate_model_display_name("display_name", name)
                    .map_err(AiContractError::invalid)?;
                if self
                    .models
                    .binary_search_by(|entry| {
                        (entry.deployment(), entry.model())
                            .cmp(&(deployment.as_str(), model.as_str()))
                    })
                    .is_err()
                {
                    return Err(AiContractError::invalid("invalid Language model page"));
                }
            }
        }
        Ok(())
    }
}

/// Failure to read a live model catalog, independent of provider invocation.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ModelsError {
    /// API connection failure retained by a remote model catalog.
    #[error(transparent)]
    Api(rsi_api_protocol::ApiError),
    /// Malformed cursor or page limit.
    #[error("invalid model catalog request: {0}")]
    Invalid(String),
    /// Catalog transport or response admission is exhausted.
    #[error("model catalog capacity is exhausted")]
    Capacity,
    /// The service owner has stopped admission.
    #[error("model catalog is shutting down")]
    ShuttingDown,
    /// The catalog or its transport failed.
    #[error("model catalog failed: {0}")]
    Backend(String),
}

/// Read-only committed Language model catalog; confers no invocation authority.
#[async_trait]
pub trait LanguageModels: fmt::Debug + Send + Sync + 'static {
    /// Describes one exact committed route without credentials or provider I/O.
    async fn describe_model(
        &self,
        model: &ModelRef,
    ) -> Result<crate::LanguageModelDescription, ModelsError>;

    /// Lists committed configured routes without credentials or provider I/O.
    async fn list_models(
        &self,
        after: Option<&ModelRef>,
        limit: usize,
    ) -> Result<LanguageModelPage, ModelsError>;
}

/// Nominal Local contract for the read-only Language model catalog.
#[derive(Debug)]
pub struct LanguageModelsContract;
impl LocalContract for LanguageModelsContract {
    const KEY: &'static str = "rsi.ai.language.models";
    type Service = dyn LanguageModels;
}

/// Model-hidden origin of a live invocation. This stays outside request hashes and snapshots.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanguageCallOrigin {
    /// The caller is executing this Session, including when no browser is attached.
    pub active_session: bool,
    /// Omitted by callers working independently of a Session.
    pub session_id: Option<String>,
    /// Auxiliary operation such as compaction. Ordinary conversation leaves this empty.
    pub purpose: Option<String>,
    /// Opaque same-route continuation of this live Tool sequence.
    pub tool_replay: Option<Arc<LanguageToolReplay>>,
}

/// Tool continuation data is private to the matched provider. It has no wire format.
#[derive(Clone, PartialEq)]
pub struct LanguageToolReplay {
    session: String,
    route: PreparedCallSnapshot,
    records: Vec<ProviderExtension>,
    bytes: usize,
}

impl fmt::Debug for LanguageToolReplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanguageToolReplay")
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

impl LanguageToolReplay {
    fn matches(&self, session: &str, current: &PreparedCallSnapshot) -> bool {
        let prior = &self.route;
        self.session == session
            && prior.deployment_id == current.deployment_id
            && prior.model == current.model
            && prior.config_generation == current.config_generation
            && prior.endpoint_fingerprint == current.endpoint_fingerprint
            && prior.provider_family == current.provider_family
            && prior.protocol == current.protocol
            && prior.transport == current.transport
            && prior.credential_source == current.credential_source
    }

    /// Borrows the provider envelopes for the current sequence.
    pub fn records(&self) -> &[ProviderExtension] {
        &self.records
    }
}

impl LanguageCallOrigin {
    /// Removes this invocation's private data before exposing origin metadata.
    pub fn take_tool_replay(
        &mut self,
        snapshot: &PreparedCallSnapshot,
    ) -> Option<Arc<LanguageToolReplay>> {
        let replay = self.tool_replay.take()?;
        (self.active_session
            && self.purpose.is_none()
            && replay.matches(self.session_id.as_deref()?, snapshot))
        .then_some(replay)
    }

    /// Detaches undeclared, live-only Tool state before the terminal event is observed or journaled.
    pub fn capture_tool_replay(
        &mut self,
        snapshot: &PreparedCallSnapshot,
        profile: &crate::LanguageProfile,
        replay: &mut Option<ProviderExtension>,
    ) {
        let Some(value) = replay.take_if(|state| !profile.accepts_extension(state)) else {
            return;
        };
        let mut previous = self.take_tool_replay(snapshot);
        if !self.active_session || self.purpose.is_some() {
            return;
        }
        let Some(session) = self.session_id.as_ref() else {
            return;
        };
        let entry = Arc::make_mut(previous.get_or_insert_with(|| {
            Arc::new(LanguageToolReplay {
                session: session.clone(),
                route: snapshot.clone(),
                records: Vec::new(),
                bytes: 0,
            })
        }));
        entry.bytes += value.encoded_len();
        if entry.bytes <= MAX_EXTENSION_BYTES {
            entry.records.push(value);
            self.tool_replay = previous;
        }
    }
}

/// Exact-route Language router invocation service.
#[async_trait]
pub trait LanguageCall: fmt::Debug + Send + Sync + 'static {
    /// Describes one route without credentials, media reads, or provider I/O.
    fn describe(&self, model: &ModelRef) -> Result<crate::LanguageModelDescription, AiError>;
    /// Validates and freezes one call without provider I/O.
    async fn prepare(
        &self,
        model: ModelRef,
        request: LanguageRequest,
    ) -> Result<Box<dyn PreparedLanguageCall>, AiError>;
    /// Binds live caller metadata for adapters with request-time contributions.
    async fn prepare_for(
        &self,
        model: ModelRef,
        request: LanguageRequest,
        _origin: LanguageCallOrigin,
    ) -> Result<Box<dyn PreparedLanguageCall>, AiError> {
        self.prepare(model, request).await
    }
    /// Validates and freezes one explicitly deferred call without provider I/O.
    async fn prepare_deferred(
        &self,
        _model: ModelRef,
        _request: LanguageRequest,
    ) -> Result<Box<dyn PreparedDeferredLanguageCall>, AiError> {
        Err(deferred_unsupported())
    }
    /// Restores an exact durable deferred cursor without provider I/O.
    async fn restore_deferred(
        &self,
        _checkpoint: DeferredLanguageCheckpoint,
    ) -> Result<Box<dyn DeferredLanguageCall>, AiError> {
        Err(deferred_unsupported())
    }
}

/// Stable unsupported error for caller implementations without deferred support.
pub fn deferred_unsupported() -> AiError {
    AiError::deferred_unsupported()
}

/// Exact-route Image router service.
#[async_trait]
pub trait ImageCall: fmt::Debug + Send + Sync + 'static {
    /// Validates one exact Image route without credentials, media reads, or provider I/O.
    fn describe(&self, model: &ModelRef) -> Result<(), AiError>;
    /// Validates and freezes one call without provider I/O.
    async fn prepare(
        &self,
        model: ModelRef,
        request: ImageRequest,
    ) -> Result<Box<dyn PreparedImageCall>, AiError>;
}

/// Nominal Local contract for [`LanguageCall`].
#[derive(Debug)]
pub struct LanguageCallContract;

impl LocalContract for LanguageCallContract {
    const KEY: &'static str = "rsi.ai.language";
    type Service = dyn LanguageCall;
}

/// Nominal Local contract for [`ImageCall`].
#[derive(Debug)]
pub struct ImageCallContract;

impl LocalContract for ImageCallContract {
    const KEY: &'static str = "rsi.ai.image";
    type Service = dyn ImageCall;
}
