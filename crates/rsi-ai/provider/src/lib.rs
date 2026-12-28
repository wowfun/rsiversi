//! Capability-specific provider-author interfaces for `rsi-ai`.

#![deny(unsafe_code)]
#![allow(clippy::missing_errors_doc)] // Provider SDK errors expose stable codes.
#![allow(clippy::missing_panics_doc)] // Private construction invariants back static-error expects.

mod models;
pub use models::{EffortValues, ModelCatalog};

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    pin::Pin,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use async_trait::async_trait;
use futures_util::{
    FutureExt as _, Stream,
    future::{Shared, WeakShared},
};
use rsi_ai_protocol::{
    AiError, DispatchStatus, ErrorKind, ErrorPhase, ImageEvent, ImageRequest, LanguageEvent,
    LanguageProfile, LanguageRequest, PreparedCallSnapshot, RetryPolicy, sanitize_error_summary,
};
pub use rsi_ai_protocol::{DeferredLanguageBatch, DeferredLanguageCheckpoint, DeferredStatus};
use rsi_credentials_protocol::{CredentialRef, ResolvedCredential};
use rsi_media_protocol::{FileRead, FileRef, MediaDescriptor, MediaRead};
use rsi_meta_contract::LocalContract;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Heap-owned future returned by a provider-author interface.
pub type AdapterFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
/// Pull-based event stream returned by a provider-author interface.
pub type AdapterStream<E> = Pin<Box<dyn Stream<Item = Result<E, AiError>> + Send + 'static>>;

/// Normalized language stream returned after a prepared call starts.
pub type LanguageAdapterStream = AdapterStream<LanguageEvent>;
/// Normalized image stream returned after a prepared call starts.
pub type ImageAdapterStream = AdapterStream<ImageEvent>;

/// Atomic event/checkpoint batches returned by one deferred resume request.
pub type DeferredLanguageAdapterStream = AdapterStream<DeferredLanguageBatch>;

/// Provider-private context whose secret half is intentionally not serializable.
/// Media reads use [`Self::resolve_media`]; the raw resolver is not exposed.
///
/// ```compile_fail,E0599
/// fn raw_media(context: &rsi_ai_provider::PrepareContext) {
///     let _ = context.media();
/// }
/// ```
#[derive(Clone)]
pub struct PrepareContext {
    snapshot: PreparedCallSnapshot,
    origin: rsi_ai_protocol::LanguageCallOrigin,
    tool_replay: Option<Arc<rsi_ai_protocol::LanguageToolReplay>>,
    credential: Option<ResolvedCredential>,
    media: Option<Arc<MediaResolutions>>,
    files: Option<Arc<dyn FileRead>>,
}

const MEDIA_ADMISSION_UNIT_BYTES: u64 = 1024 * 1024;
const MAXIMUM_RESIDENT_MEDIA_MIB: usize = 256;
/// Maximum unique declared media bytes retained by one process across prepared calls.
pub const MAXIMUM_RESIDENT_MEDIA_BYTES: u64 =
    MAXIMUM_RESIDENT_MEDIA_MIB as u64 * MEDIA_ADMISSION_UNIT_BYTES;
static MEDIA_RESIDENT_ADMISSION: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(MAXIMUM_RESIDENT_MEDIA_MIB)));

#[derive(Clone)]
struct ValidatedMedia {
    bytes: bytes::Bytes,
    // An unpolled handle keeps the completed shared permit available to other descriptors.
    _admission: Shared<MediaAdmissionFuture>,
}

type MediaResolutionFuture = Shared<AdapterFuture<Result<ValidatedMedia, AiError>>>;
type MediaAdmissionFuture = AdapterFuture<Arc<tokio::sync::OwnedSemaphorePermit>>;

enum MediaResolutionEntry {
    Pending {
        flight: MediaResolutionFuture,
        waiters: usize,
    },
    Ready(ValidatedMedia),
}

struct MediaResolutionWaiter<'a> {
    resolutions: &'a MediaResolutions,
    descriptor: &'a MediaDescriptor,
    flight: MediaResolutionFuture,
}

impl Drop for MediaResolutionWaiter<'_> {
    fn drop(&mut self) {
        self.resolutions
            .release_waiter(self.descriptor, &self.flight);
    }
}

enum MediaResolution<'a> {
    Pending(MediaResolutionWaiter<'a>),
    Ready(bytes::Bytes),
}

#[derive(Default)]
struct MediaResolutionState {
    entries: HashMap<MediaDescriptor, MediaResolutionEntry>,
    admission: Option<WeakShared<MediaAdmissionFuture>>,
}

impl MediaResolutionState {
    fn admission(
        &mut self,
        semaphore: &Arc<tokio::sync::Semaphore>,
        units: u32,
    ) -> Shared<MediaAdmissionFuture> {
        if let Some(admission) = self.admission.as_ref().and_then(WeakShared::upgrade) {
            return admission;
        }
        let semaphore = Arc::clone(semaphore);
        let future: MediaAdmissionFuture = Box::pin(async move {
            Arc::new(
                semaphore
                    .acquire_many_owned(units)
                    .await
                    .expect("static media admission remains open"),
            )
        });
        let admission = future.shared();
        self.admission = admission.downgrade();
        admission
    }
}

struct MediaResolutions {
    reader: Arc<dyn MediaResolver>,
    state: Mutex<MediaResolutionState>,
    admission_units: u32,
    semaphore: Arc<tokio::sync::Semaphore>,
}

impl MediaResolutions {
    fn new(
        reader: Arc<dyn MediaResolver>,
        media_admission_bytes: u64,
    ) -> Result<Self, ProviderSdkError> {
        Self::new_with_semaphore(
            reader,
            media_admission_bytes,
            Arc::clone(&MEDIA_RESIDENT_ADMISSION),
        )
    }

    fn new_with_semaphore(
        reader: Arc<dyn MediaResolver>,
        media_admission_bytes: u64,
        semaphore: Arc<tokio::sync::Semaphore>,
    ) -> Result<Self, ProviderSdkError> {
        validate_media_admission_bytes(media_admission_bytes)?;
        let units = media_admission_bytes.saturating_add(MEDIA_ADMISSION_UNIT_BYTES - 1)
            / MEDIA_ADMISSION_UNIT_BYTES;
        let admission_units = u32::try_from(units).map_err(|_| {
            ProviderSdkError::new(
                "provider.media_admission_exceeded",
                "media admission weight exceeds its representation",
            )
        })?;
        Ok(Self {
            reader,
            state: Mutex::default(),
            admission_units,
            semaphore,
        })
    }

    fn for_descriptor<'a>(&'a self, descriptor: &'a MediaDescriptor) -> MediaResolution<'a> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let flight = match state.entries.get_mut(descriptor) {
            Some(MediaResolutionEntry::Ready(media)) => {
                return MediaResolution::Ready(media.bytes.clone());
            }
            Some(MediaResolutionEntry::Pending { flight, waiters }) => {
                *waiters += 1;
                flight.clone()
            }
            None => {
                let admission = state.admission(&self.semaphore, self.admission_units);
                let key = descriptor.clone();
                let media = Arc::clone(&self.reader);
                let future: AdapterFuture<Result<ValidatedMedia, AiError>> = Box::pin(async move {
                    let permit = admission.clone().await;
                    let bytes = media.read(key.clone(), AbortSignal::new()).await?;
                    let bytes = validate_resolved_media_blocking(key, bytes, permit).await?;
                    Ok(ValidatedMedia {
                        bytes,
                        _admission: admission,
                    })
                });
                let flight = future.shared();
                state.entries.insert(
                    descriptor.clone(),
                    MediaResolutionEntry::Pending {
                        flight: flight.clone(),
                        waiters: 1,
                    },
                );
                flight
            }
        };
        MediaResolution::Pending(MediaResolutionWaiter {
            resolutions: self,
            descriptor,
            flight,
        })
    }

    fn release_waiter(&self, descriptor: &MediaDescriptor, flight: &MediaResolutionFuture) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = state.entries.get_mut(descriptor) else {
            return;
        };
        let MediaResolutionEntry::Pending {
            flight: current,
            waiters,
        } = entry
        else {
            return;
        };
        if !current.ptr_eq(flight) {
            return;
        }
        match flight.peek() {
            Some(Ok(media)) => *entry = MediaResolutionEntry::Ready(media.clone()),
            None if *waiters > 1 => *waiters -= 1,
            _ => {
                state.entries.remove(descriptor);
            }
        }
    }
}

/// Validates one prepared call's unique declared media bytes against process admission.
pub fn validate_media_admission_bytes(media_admission_bytes: u64) -> Result<(), ProviderSdkError> {
    if media_admission_bytes > MAXIMUM_RESIDENT_MEDIA_BYTES {
        return Err(ProviderSdkError::new(
            "provider.media_admission_exceeded",
            format!(
                "prepared call declares {media_admission_bytes} unique media bytes, exceeding the {MAXIMUM_RESIDENT_MEDIA_BYTES}-byte process resident bound"
            ),
        ));
    }
    Ok(())
}

fn validate_resolved_media(descriptor: &MediaDescriptor, bytes: &[u8]) -> Result<(), AiError> {
    if u64::try_from(bytes.len()).ok() != Some(descriptor.byte_len()) {
        return Err(AiError::new(
            ErrorKind::Artifact,
            ErrorPhase::Send,
            DispatchStatus::NotDispatched,
            "resolved media length does not match its descriptor",
        )
        .expect("static media error is valid"));
    }
    let digest = hex::encode(Sha256::digest(bytes));
    if digest != descriptor.sha256() {
        return Err(AiError::new(
            ErrorKind::Artifact,
            ErrorPhase::Send,
            DispatchStatus::NotDispatched,
            "resolved media digest does not match its descriptor",
        )
        .expect("static media error is valid"));
    }
    Ok(())
}

async fn validate_resolved_media_blocking(
    descriptor: MediaDescriptor,
    bytes: bytes::Bytes,
    admission: Arc<tokio::sync::OwnedSemaphorePermit>,
) -> Result<bytes::Bytes, AiError> {
    tokio::task::spawn_blocking(move || {
        let _permit = admission;
        validate_resolved_media(&descriptor, &bytes)?;
        Ok(bytes)
    })
    .await
    .map_err(|_| {
        AiError::new(
            ErrorKind::Artifact,
            ErrorPhase::Send,
            DispatchStatus::NotDispatched,
            "media validation worker failed",
        )
        .expect("static media worker error is valid")
    })?
}

fn media_waiter_cancelled() -> AiError {
    AiError::new(
        ErrorKind::Cancelled,
        ErrorPhase::Send,
        DispatchStatus::NotDispatched,
        "media resolution waiter was cancelled",
    )
    .expect("static media cancellation is valid")
}

impl PrepareContext {
    /// Resolves the caller's cap against the exact frozen profile without rewriting
    /// the request or changing its retained allocation weight.
    pub fn language_output_tokens(&self, request: &LanguageRequest) -> Option<u32> {
        request.settings().max_output_tokens().or_else(|| {
            self.snapshot
                .language_settings
                .as_ref()
                .and_then(|settings| settings.profile.default_output_tokens())
        })
    }

    /// Couples redacted snapshot facts with nonserializable secret and media access.
    pub fn new(
        snapshot: PreparedCallSnapshot,
        credential: Option<ResolvedCredential>,
        media: Option<(Arc<dyn MediaResolver>, u64)>,
    ) -> Result<Self, ProviderSdkError> {
        snapshot.validate().map_err(|error| {
            ProviderSdkError::new("provider.invalid_prepare_context", error.to_string())
        })?;
        Ok(Self {
            snapshot,
            origin: rsi_ai_protocol::LanguageCallOrigin::default(),
            tool_replay: None,
            credential,
            media: media
                .map(|(reader, bytes)| MediaResolutions::new(reader, bytes).map(Arc::new))
                .transpose()?,
            files: None,
        })
    }

    /// Binds the live invocation origin independently of durable preparation evidence.
    #[must_use]
    pub fn with_origin(mut self, mut origin: rsi_ai_protocol::LanguageCallOrigin) -> Self {
        self.tool_replay = origin.take_tool_replay(&self.snapshot);
        self.origin = origin;
        self
    }

    /// Borrows only the live sequence bound to this exact prepared route.
    pub fn tool_replay(&self) -> &[rsi_ai_protocol::ProviderExtension] {
        self.tool_replay
            .as_deref()
            .map_or(&[], rsi_ai_protocol::LanguageToolReplay::records)
    }

    /// Returns the live Session and auxiliary purpose for request contributions.
    pub fn origin(&self) -> &rsi_ai_protocol::LanguageCallOrigin {
        &self.origin
    }

    /// Freezes optional file location access without reading or copying objects.
    #[must_use]
    pub fn with_files(mut self, files: Option<Arc<dyn FileRead>>) -> Self {
        self.files = files;
        self
    }

    /// Formats a Tool-readable handle without loading file bytes.
    pub fn file_handle(&self, file: &FileRef, local_execution: bool) -> String {
        let path = local_execution
            .then(|| self.files.as_ref()?.local_path(file))
            .flatten();
        rsi_ai_protocol::file_handle_text(file, path.as_deref().and_then(std::path::Path::to_str))
    }

    /// Returns persistable redacted call facts.
    pub const fn snapshot(&self) -> &PreparedCallSnapshot {
        &self.snapshot
    }

    /// Returns the resolved secret and source facts when the provider requires one.
    pub const fn credential(&self) -> Option<&ResolvedCredential> {
        self.credential.as_ref()
    }

    /// Releases successful media bodies after the adapter's final resolution.
    pub fn release_resolved_media(&self) {
        let Some(media) = &self.media else { return };
        let retired = std::mem::take(
            &mut *media
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        drop(retired);
    }

    /// Reads and verifies one media body at Start-time.
    pub async fn resolve_media(
        &self,
        descriptor: &MediaDescriptor,
        abort: AbortSignal,
    ) -> Result<bytes::Bytes, AiError> {
        let Some(media) = &self.media else {
            return Err(if abort.is_aborted() {
                media_waiter_cancelled()
            } else {
                AiError::new(
                    ErrorKind::Artifact,
                    ErrorPhase::Send,
                    DispatchStatus::NotDispatched,
                    "no media resolver is configured",
                )
                .expect("static media resolver failure is valid")
            });
        };
        let resolution = media.for_descriptor(descriptor);
        let waiter = match resolution {
            MediaResolution::Pending(waiter) => waiter,
            MediaResolution::Ready(bytes) => return Ok(bytes),
        };
        tokio::select! {
            biased;
            () = abort.cancelled() => Err(media_waiter_cancelled()),
            result = waiter.flight.clone() => result.map(|media| media.bytes),
        }
    }
}

impl fmt::Debug for PrepareContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PrepareContext")
            .field("snapshot", &self.snapshot)
            .field(
                "credential",
                &self
                    .credential
                    .as_ref()
                    .map(|credential| &credential.source),
            )
            .field("media", &self.media.as_ref().map(|media| &media.reader))
            .finish_non_exhaustive()
    }
}

/// Resolves locator-free media only after a prepared call crosses its Start barrier.
pub trait MediaResolver: fmt::Debug + Send + Sync {
    /// Reads one body cooperatively, leaving descriptor verification to the caller context.
    fn read(
        &self,
        descriptor: MediaDescriptor,
        abort: AbortSignal,
    ) -> AdapterFuture<Result<bytes::Bytes, AiError>>;
}

/// Adapter from the durable Base Media read contract to provider-author media resolution.
#[derive(Clone, Debug)]
pub struct DurableMediaResolver {
    reader: Arc<dyn MediaRead>,
}

impl DurableMediaResolver {
    /// Pins one exact Media service generation for a prepared operation.
    #[must_use]
    pub fn new(reader: Arc<dyn MediaRead>) -> Self {
        Self { reader }
    }
}

impl MediaResolver for DurableMediaResolver {
    fn read(
        &self,
        descriptor: MediaDescriptor,
        abort: AbortSignal,
    ) -> AdapterFuture<Result<bytes::Bytes, AiError>> {
        let reader = Arc::clone(&self.reader);
        Box::pin(async move {
            tokio::select! {
                biased;
                () = abort.cancelled() => Err(media_waiter_cancelled()),
                result = reader.read_descriptor(&descriptor) => result
                    .map(|body| body.bytes)
                    .map_err(|error| {
                        let summary = sanitize_error_summary(&error.to_string());
                        AiError::new(
                            ErrorKind::Artifact,
                            ErrorPhase::Send,
                            DispatchStatus::NotDispatched,
                            summary,
                        )
                        .expect("sanitized Media error is valid")
                    }),
            }
        })
    }
}

/// Cooperative cancellation shared by direct calls, plugins, and tests.
#[derive(Clone, Debug, Default)]
pub struct AbortSignal(CancellationToken);

impl AbortSignal {
    /// Creates an independent cancellation signal.
    #[must_use]
    pub fn new() -> Self {
        Self(CancellationToken::new())
    }

    /// Wraps an operation-owned cancellation token without a second watcher task.
    #[must_use]
    pub fn from_cancellation_token(token: CancellationToken) -> Self {
        Self(token)
    }

    /// Signals cancellation to all clones.
    pub fn abort(&self) {
        self.0.cancel();
    }

    pub fn is_aborted(&self) -> bool {
        self.0.is_cancelled()
    }

    /// Waits until this signal is cancelled.
    pub async fn cancelled(&self) {
        self.0.cancelled().await;
    }

    /// Returns a clone of the underlying Tokio cancellation token for adapters.
    pub fn cancellation_token(&self) -> CancellationToken {
        self.0.clone()
    }
}

type StartExecutor<T> =
    Box<dyn FnOnce(AbortSignal) -> AdapterFuture<Result<T, AiError>> + Send + 'static>;

/// One-shot prepared adapter call. Construction performs no provider I/O.
pub struct Prepared<T> {
    snapshot: PreparedCallSnapshot,
    executor: StartExecutor<T>,
}

impl<T> Prepared<T> {
    /// Creates a provider-I/O-free one-shot call around its Start executor.
    pub fn new<F>(snapshot: PreparedCallSnapshot, executor: F) -> Self
    where
        F: FnOnce(AbortSignal) -> AdapterFuture<Result<T, AiError>> + Send + 'static,
    {
        Self {
            snapshot,
            executor: Box::new(executor),
        }
    }

    /// Returns redacted facts that may be committed before Start.
    pub const fn snapshot(&self) -> &PreparedCallSnapshot {
        &self.snapshot
    }

    /// Consumes the prepared call and permits exactly one external provider attempt.
    pub async fn start(self, abort: AbortSignal) -> Result<T, AiError> {
        (self.executor)(abort).await
    }
}

impl<T> fmt::Debug for Prepared<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Prepared")
            .field("snapshot", &self.snapshot)
            .finish_non_exhaustive()
    }
}

/// An immutable model and request checked together by the selected adapter.
pub struct AdmittedLanguageRequest {
    model: String,
    request: LanguageRequest,
}

impl fmt::Debug for AdmittedLanguageRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdmittedLanguageRequest")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl AdmittedLanguageRequest {
    /// Checks compatibility before any effect dependencies are resolved.
    pub fn new(
        adapter: &(impl LanguageAdapter + ?Sized),
        model: String,
        request: LanguageRequest,
    ) -> Result<Self, AiError> {
        adapter.validate_request(&model, &request)?;
        Ok(Self { model, request })
    }

    /// Borrows the original request for media and snapshot preparation.
    #[must_use]
    pub const fn request(&self) -> &LanguageRequest {
        &self.request
    }

    /// Transfers both values to the adapter implementing the protocol.
    #[must_use]
    pub fn into_parts(self) -> (String, LanguageRequest) {
        (self.model, self.request)
    }
}

/// Language provider seam.
pub trait LanguageAdapter: fmt::Debug + Send + Sync {
    /// Returns bounded configured declarations without credentials or provider I/O.
    fn models(&self) -> &rsi_ai_protocol::LanguageModelProfiles;
    /// Describes one model without credentials, network, filesystem, or other provider I/O.
    fn describe(&self, model: &str) -> Result<LanguageProfile, AiError>;
    /// Optional operator-configured UI display name for one configured model.
    fn display_name(&self, _model: &str) -> Option<&str> {
        None
    }

    /// Checks model/request compatibility without resolving effect dependencies.
    fn validate_request(&self, model: &str, request: &LanguageRequest) -> Result<(), AiError>;

    /// Validates and freezes one language call without performing provider I/O.
    fn prepare(
        &self,
        context: PrepareContext,
        model: String,
        request: LanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, AiError>> {
        match AdmittedLanguageRequest::new(self, model, request) {
            Ok(input) => self.prepare_admitted(context, input),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    /// Freezes a call after this adapter's synchronous preflight.
    fn prepare_admitted(
        &self,
        context: PrepareContext,
        input: AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, AiError>>;

    /// Prepares one explicitly backgrounded response without provider I/O.
    fn prepare_deferred(
        &self,
        context: PrepareContext,
        model: String,
        request: LanguageRequest,
    ) -> AdapterFuture<Result<Prepared<DeferredLanguageAdapterHandle>, AiError>> {
        match AdmittedLanguageRequest::new(self, model, request) {
            Ok(input) => self.prepare_deferred_admitted(context, input),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }

    /// Freezes a deferred call after this adapter's synchronous preflight.
    fn prepare_deferred_admitted(
        &self,
        _context: PrepareContext,
        _input: AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<DeferredLanguageAdapterHandle>, AiError>> {
        Box::pin(async { Err(deferred_unsupported()) })
    }

    /// Restores a durable background-response cursor without provider I/O.
    fn restore_deferred(
        &self,
        _context: PrepareContext,
        _checkpoint: DeferredLanguageCheckpoint,
    ) -> AdapterFuture<Result<DeferredLanguageAdapterHandle, AiError>> {
        Box::pin(async { Err(deferred_unsupported()) })
    }
}

/// Provider-owned controller for one explicitly deferred language response.
#[async_trait]
pub trait DeferredLanguageOperation: fmt::Debug + Send {
    /// Returns the latest cursor for atomic persistence with observed events.
    fn checkpoint(&self) -> DeferredLanguageCheckpoint;

    /// Performs exactly one status request.
    async fn poll(&mut self, abort: AbortSignal) -> Result<DeferredStatus, AiError>;

    /// Opens exactly one stream request after the current durable cursor.
    async fn resume(
        &mut self,
        abort: AbortSignal,
    ) -> Result<DeferredLanguageAdapterStream, AiError>;

    /// Performs exactly one explicit cancellation request.
    async fn cancel(&mut self, abort: AbortSignal) -> Result<DeferredStatus, AiError>;
}

/// Owned provider controller for one deferred response.
pub type DeferredLanguageAdapterHandle = Box<dyn DeferredLanguageOperation>;

fn deferred_unsupported() -> AiError {
    AiError::new(
        ErrorKind::Unsupported,
        ErrorPhase::Prepare,
        DispatchStatus::NotStarted,
        "provider does not support deferred language responses",
    )
    .expect("static deferred error is valid")
}

/// Image provider seam.
pub trait ImageAdapter: fmt::Debug + Send + Sync {
    /// Checks model/request compatibility without resolving effect dependencies.
    fn validate_request(&self, model: &str, request: &ImageRequest) -> Result<(), AiError>;

    /// Validates and freezes one image call without performing provider I/O.
    fn prepare(
        &self,
        context: PrepareContext,
        model: String,
        request: ImageRequest,
    ) -> AdapterFuture<Result<Prepared<ImageAdapterStream>, AiError>>;
}

/// Settings for a deployment, including its live Language error classifier.
#[derive(Clone, Debug, Default)]
pub struct DeploymentRetryPolicy {
    policy: RetryPolicy,
    codes: Option<Arc<[String]>>,
}

impl From<RetryPolicy> for DeploymentRetryPolicy {
    fn from(policy: RetryPolicy) -> Self {
        Self {
            policy,
            codes: None,
        }
    }
}

impl<'de> serde::Deserialize<'de> for DeploymentRetryPolicy {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            #[serde(default)]
            retryable_codes: Vec<String>,
            #[serde(flatten)]
            policy: RetryPolicy,
        }
        let Wire {
            retryable_codes: codes,
            policy,
        } = Wire::deserialize(decoder)?;
        if codes.is_empty() && policy.retryable_kinds().is_empty() {
            return Err(D::Error::custom("select a failure kind or a provider code"));
        }
        if codes.len() > 16 {
            return Err(D::Error::custom("at most 16 retryable provider codes"));
        }
        for (i, code) in codes.iter().enumerate() {
            rsi_ai_protocol::validate_identifier("retryable_codes", code)
                .map_err(D::Error::custom)?;
            if codes[..i].contains(code) {
                return Err(D::Error::custom("duplicate retryable provider code"));
            }
        }
        Ok(Self {
            policy,
            codes: (!codes.is_empty()).then(|| codes.into()),
        })
    }
}

/// Immutable deployment registration consumed by capability routers.
#[derive(Clone)]
pub struct ProviderRegistration {
    deployment_id: String,
    provider_family: String,
    protocol: String,
    image_protocol: Option<String>,
    transport: String,
    endpoint_fingerprint: String,
    config_generation: u64,
    credential: Option<CredentialRef>,
    retry_policy: DeploymentRetryPolicy,
    language: Option<Arc<dyn LanguageAdapter>>,
    image: Option<Arc<dyn ImageAdapter>>,
}

impl ProviderRegistration {
    /// Starts a registration builder for one exact deployment and provider family.
    pub fn builder(
        deployment_id: impl Into<String>,
        provider_family: impl Into<String>,
    ) -> Result<ProviderRegistrationBuilder, ProviderSdkError> {
        ProviderRegistrationBuilder::new(deployment_id.into(), provider_family.into())
    }

    /// Returns the exact routing key for this deployment.
    pub fn deployment_id(&self) -> &str {
        &self.deployment_id
    }

    /// Returns the provider family that owns translation policy.
    pub fn provider_family(&self) -> &str {
        &self.provider_family
    }

    /// Returns the frozen provider protocol family.
    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    /// Returns the frozen Image protocol, falling back only for single-protocol providers.
    pub fn image_protocol(&self) -> &str {
        self.image_protocol.as_deref().unwrap_or(&self.protocol)
    }

    /// Returns the frozen transport kind.
    pub fn transport(&self) -> &str {
        &self.transport
    }

    /// Returns redacted endpoint identity used in prepared snapshots.
    pub fn endpoint_fingerprint(&self) -> &str {
        &self.endpoint_fingerprint
    }

    /// Returns the immutable provider configuration generation.
    pub const fn config_generation(&self) -> u64 {
        self.config_generation
    }

    /// Returns the provider credential requirement, when any.
    pub const fn credential(&self) -> Option<&CredentialRef> {
        self.credential.as_ref()
    }

    /// Returns the finite orchestration retry facts.
    pub const fn retry_policy(&self) -> &RetryPolicy {
        &self.retry_policy.policy
    }

    /// Shares the deployment's optional provider codes with a live Language call.
    pub fn retryable_codes(&self) -> Option<Arc<[String]>> {
        self.retry_policy.codes.clone()
    }

    pub fn language(&self) -> Option<&Arc<dyn LanguageAdapter>> {
        self.language.as_ref()
    }

    pub fn image(&self) -> Option<&Arc<dyn ImageAdapter>> {
        self.image.as_ref()
    }
}

impl fmt::Debug for ProviderRegistration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderRegistration")
            .field("deployment_id", &self.deployment_id)
            .field("provider_family", &self.provider_family)
            .field("protocol", &self.protocol)
            .field("image_protocol", &self.image_protocol)
            .field("transport", &self.transport)
            .field("endpoint_fingerprint", &self.endpoint_fingerprint)
            .field("config_generation", &self.config_generation)
            .field("credential", &self.credential)
            .field("retry_policy", &self.retry_policy)
            .field("language", &self.language.is_some())
            .field("image", &self.image.is_some())
            .finish()
    }
}

/// Builder that makes one deployment's capability claims explicit.
#[derive(Default)]
pub struct ProviderRegistrationBuilder {
    deployment_id: String,
    provider_family: String,
    protocol: String,
    image_protocol: Option<String>,
    transport: String,
    endpoint_fingerprint: String,
    config_generation: u64,
    credential: Option<CredentialRef>,
    retry_policy: Option<DeploymentRetryPolicy>,
    language: Option<Arc<dyn LanguageAdapter>>,
    image: Option<Arc<dyn ImageAdapter>>,
}

impl ProviderRegistrationBuilder {
    fn new(deployment_id: String, provider_family: String) -> Result<Self, ProviderSdkError> {
        validate_id("deployment_id", &deployment_id)?;
        validate_id("provider_family", &provider_family)?;
        Ok(Self {
            protocol: provider_family.clone(),
            transport: "adapter".to_owned(),
            endpoint_fingerprint: deployment_id.clone(),
            deployment_id,
            provider_family,
            ..Self::default()
        })
    }

    #[must_use]
    /// Sets the credential requirement resolved during preparation.
    pub fn with_credential(mut self, credential: CredentialRef) -> Self {
        self.credential = Some(credential);
        self
    }

    #[must_use]
    /// Replaces the deployment retry policy.
    pub fn with_retry_policy(mut self, policy: impl Into<DeploymentRetryPolicy>) -> Self {
        self.retry_policy = Some(policy.into());
        self
    }

    /// Sets protocol, transport, and redacted endpoint identity together.
    pub fn with_protocol(
        mut self,
        protocol: impl Into<String>,
        transport: impl Into<String>,
        endpoint_fingerprint: impl Into<String>,
    ) -> Result<Self, ProviderSdkError> {
        let protocol = protocol.into();
        let transport = transport.into();
        let endpoint_fingerprint = endpoint_fingerprint.into();
        validate_id("protocol", &protocol)?;
        validate_id("transport", &transport)?;
        validate_id("endpoint_fingerprint", &endpoint_fingerprint)?;
        self.protocol = protocol;
        self.transport = transport;
        self.endpoint_fingerprint = endpoint_fingerprint;
        Ok(self)
    }

    /// Replaces the protocol identity used only by the Image facet.
    pub fn with_image_protocol(
        mut self,
        protocol: impl Into<String>,
    ) -> Result<Self, ProviderSdkError> {
        let protocol = protocol.into();
        validate_id("image_protocol", &protocol)?;
        self.image_protocol = Some(protocol);
        Ok(self)
    }

    #[must_use]
    /// Sets the provider configuration generation frozen by later calls.
    pub const fn with_config_generation(mut self, generation: u64) -> Self {
        self.config_generation = generation;
        self
    }

    #[must_use]
    pub fn with_language<A>(mut self, adapter: A) -> Self
    where
        A: LanguageAdapter + 'static,
    {
        self.language = Some(Arc::new(adapter));
        self
    }

    #[must_use]
    pub fn with_image<A>(mut self, adapter: A) -> Self
    where
        A: ImageAdapter + 'static,
    {
        self.image = Some(Arc::new(adapter));
        self
    }

    /// Freezes a deployment that exposes at least one capability adapter.
    pub fn build(self) -> Result<ProviderRegistration, ProviderSdkError> {
        if self.language.is_none() && self.image.is_none() {
            return Err(ProviderSdkError::new(
                "provider.no_capabilities",
                "provider registration exposes no capability adapter",
            ));
        }
        if self.config_generation == 0 {
            return Err(ProviderSdkError::new(
                "provider.invalid_generation",
                "provider registration requires a nonzero Fiber generation",
            ));
        }
        Ok(ProviderRegistration {
            deployment_id: self.deployment_id,
            provider_family: self.provider_family,
            protocol: self.protocol,
            image_protocol: self.image_protocol,
            transport: self.transport,
            endpoint_fingerprint: self.endpoint_fingerprint,
            config_generation: self.config_generation,
            credential: self.credential,
            retry_policy: self.retry_policy.unwrap_or_default(),
            language: self.language,
            image: self.image,
        })
    }
}

impl fmt::Debug for ProviderRegistrationBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderRegistrationBuilder")
            .field("deployment_id", &self.deployment_id)
            .field("provider_family", &self.provider_family)
            .finish_non_exhaustive()
    }
}

/// Shared publication fence for all facets contributed by one provider generation.
#[derive(Clone, Debug)]
pub struct RegistrationGate(Arc<AtomicBool>);

impl RegistrationGate {
    /// Creates a hidden multi-facet registration transaction.
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// Makes every route carrying this gate visible in one release operation.
    pub fn commit(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Returns whether the provider completed all facet registrations.
    pub fn is_committed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl Default for RegistrationGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Generation-owned route lease returned by one router registrar.
pub struct ProviderLease {
    cleanup: Option<Box<dyn FnOnce() + Send + Sync + 'static>>,
}

/// Generation-owned set of provider facet leases published behind one gate.
#[derive(Debug)]
pub struct ProviderPublication {
    leases: Vec<ProviderLease>,
}

impl ProviderPublication {
    /// Atomically publishes every facet carried by one immutable registration.
    ///
    /// Registrars reserve hidden exact routes first. Any failure drops the
    /// already acquired leases while they are still invisible; only the final
    /// gate commit makes all facets observable.
    pub fn publish(
        registration: Arc<ProviderRegistration>,
        language: Option<Arc<dyn LanguageRegistrar>>,
        image: Option<Arc<dyn ImageRegistrar>>,
    ) -> Result<Self, ProviderSdkError> {
        let gate = RegistrationGate::new();
        let mut leases = Vec::with_capacity(2);
        if registration.language().is_some() {
            let registrar = language.ok_or_else(|| {
                ProviderSdkError::new(
                    "provider.language_router_missing",
                    "provider registration has a Language facet but no Language registrar",
                )
            })?;
            leases.push(registrar.register_language(Arc::clone(&registration), gate.clone())?);
        }
        if registration.image().is_some() {
            let registrar = image.ok_or_else(|| {
                ProviderSdkError::new(
                    "provider.image_router_missing",
                    "provider registration has an Image facet but no Image registrar",
                )
            })?;
            leases.push(registrar.register_image(registration, gate.clone())?);
        }
        gate.commit();
        Ok(Self { leases })
    }

    /// Returns the number of independently leased facets in this publication.
    pub fn facet_count(&self) -> usize {
        self.leases.len()
    }
}

impl ProviderLease {
    /// Creates a lease from an exact conditional withdrawal action.
    pub fn new(cleanup: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            cleanup: Some(Box::new(cleanup)),
        }
    }
}

impl fmt::Debug for ProviderLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProviderLease(..)")
    }
}

impl Drop for ProviderLease {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

/// Private Language route contribution seam.
pub trait LanguageRegistrar: fmt::Debug + Send + Sync + 'static {
    /// Reserves one exact route hidden behind the shared provider gate.
    fn register_language(
        &self,
        registration: Arc<ProviderRegistration>,
        gate: RegistrationGate,
    ) -> Result<ProviderLease, ProviderSdkError>;
}

/// Private Image route contribution seam.
pub trait ImageRegistrar: fmt::Debug + Send + Sync + 'static {
    /// Reserves one exact route hidden behind the shared provider gate.
    fn register_image(
        &self,
        registration: Arc<ProviderRegistration>,
        gate: RegistrationGate,
    ) -> Result<ProviderLease, ProviderSdkError>;
}

/// Nominal Local contract for Language provider contributions.
#[derive(Debug)]
pub struct LanguageRegistrarContract;

impl LocalContract for LanguageRegistrarContract {
    const KEY: &'static str = "rsi.ai.language.registrar";
    type Service = dyn LanguageRegistrar;
}

/// Nominal Local contract for Image provider contributions.
#[derive(Debug)]
pub struct ImageRegistrarContract;

impl LocalContract for ImageRegistrarContract {
    const KEY: &'static str = "rsi.ai.image.registrar";
    type Service = dyn ImageRegistrar;
}

/// Invalid provider-author registration.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("{message}")]
pub struct ProviderSdkError {
    code: &'static str,
    message: String,
}

impl ProviderSdkError {
    /// Creates a bounded provider-registration failure at its owning seam.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: sanitize_error_summary(&message.into()),
        }
    }

    /// Returns the stable machine-readable provider SDK failure code.
    pub const fn code(&self) -> &'static str {
        self.code
    }
}

fn validate_id(field: &str, value: &str) -> Result<(), ProviderSdkError> {
    rsi_ai_protocol::validate_identifier(field, value)
        .map_err(|message| ProviderSdkError::new("provider.invalid_id", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_provider_codes_are_exact_bounded_and_only_live_in_the_registration() {
        use serde_json::{from_value, json};
        let mut draft = json!({
            "max_retries": 1, "retryable_kinds": [], "initial_delay_ms": 10,
            "max_delay_ms": 100, "jitter_per_mille": 10, "allow_language_regeneration": true
        });
        assert!(from_value::<DeploymentRetryPolicy>(draft.clone()).is_err());
        for codes in [
            json!([""]),
            json!(["bad code"]),
            json!(["公司"]),
            json!(["same", "same"]),
            json!(["a".repeat(256)]),
            json!((0..17).map(|i| i.to_string()).collect::<Vec<_>>()),
        ] {
            draft["retryable_codes"] = codes;
            assert!(from_value::<DeploymentRetryPolicy>(draft.clone()).is_err());
        }
        draft["retryable_codes"] = json!(["E", "e", "a".repeat(255)]);
        let parsed: DeploymentRetryPolicy = from_value(draft.clone()).unwrap();
        let catalog = ModelCatalog::default();
        let credential = rsi_credentials_protocol::CredentialRef::new("test", "default").unwrap();
        let base = catalog.retained_bytes("local", &credential, None);
        assert_eq!(
            catalog.retained_bytes(
                "local",
                &credential,
                Some(&DeploymentRetryPolicy::default())
            ),
            base
        );
        let shared = parsed.clone();
        assert_eq!(
            catalog.retained_bytes("local", &credential, Some(&shared)),
            base + 2 * size_of::<usize>() + 3 * size_of::<String>() + 257
        );
        assert_eq!(parsed.codes.unwrap().len(), 3);
        let snapshot = serde_json::to_value(&parsed.policy).unwrap();
        assert!(snapshot.get("retryable_codes").is_none());
        assert_eq!(from_value::<RetryPolicy>(snapshot).unwrap(), parsed.policy);
        draft["retryable_kinds"] = json!(["server"]);
        assert!(from_value::<DeploymentRetryPolicy>(draft.clone()).is_ok());
        draft["other"] = json!(true);
        assert!(from_value::<DeploymentRetryPolicy>(draft).is_err());
    }

    #[derive(Debug, Default)]
    struct Resolver(std::sync::atomic::AtomicUsize);
    impl MediaResolver for Resolver {
        fn read(
            &self,
            _: MediaDescriptor,
            _: AbortSignal,
        ) -> AdapterFuture<Result<bytes::Bytes, AiError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(bytes::Bytes::from_static(b"media")) })
        }
    }

    #[test]
    fn cancelled_last_waiter_keeps_queued_checksum_bytes_admitted() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (release, wait) = std::sync::mpsc::channel();
            let (entered, entry) = tokio::sync::oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                wait.recv().unwrap();
            });
            entry.await.unwrap();
            let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
            let descriptor = MediaDescriptor::new(
                rsi_ai_protocol::MediaKind::Image,
                "image/png",
                5,
                hex::encode(Sha256::digest(b"media")),
            )
            .unwrap();
            let resolver = Arc::new(Resolver(std::sync::atomic::AtomicUsize::new(0)));
            let reader: Arc<dyn MediaResolver> = resolver.clone();
            let first = Arc::new(
                MediaResolutions::new_with_semaphore(reader.clone(), 5, semaphore.clone()).unwrap(),
            );
            let MediaResolution::Pending(waiter) = first.for_descriptor(&descriptor) else {
                panic!("pending")
            };
            let mut future = Box::pin(waiter.flight.clone());
            assert!(futures_util::poll!(future.as_mut()).is_pending());
            assert_eq!(resolver.0.load(Ordering::SeqCst), 1);
            drop(future);
            drop(waiter);
            drop(first);

            let second = Arc::new(
                MediaResolutions::new_with_semaphore(reader, 5, semaphore.clone()).unwrap(),
            );
            let MediaResolution::Pending(waiter) = second.for_descriptor(&descriptor) else {
                panic!("pending")
            };
            let mut future = Box::pin(waiter.flight.clone());
            assert!(futures_util::poll!(future.as_mut()).is_pending());
            let calls_while_queued = resolver.0.load(Ordering::SeqCst);
            let capacity_while_queued = semaphore.available_permits();
            release.send(()).unwrap();
            blocker.await.unwrap();
            let result = tokio::time::timeout(std::time::Duration::from_secs(2), future)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                calls_while_queued, 1,
                "second resolver must wait for the detached checksum"
            );
            assert_eq!(capacity_while_queued, 0);
            assert_eq!(result.bytes.as_ref(), b"media");
            drop(result);
            drop(waiter);
            drop(second);
            assert_eq!(semaphore.available_permits(), 1);
        });
    }

    #[tokio::test]
    async fn media_admission_waits_for_the_complete_request_weight() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(3));
        let mut first = MediaResolutions::new_with_semaphore(
            Arc::new(Resolver::default()),
            2 * MEDIA_ADMISSION_UNIT_BYTES,
            Arc::clone(&semaphore),
        )
        .expect("first admission");
        let mut second = MediaResolutions::new_with_semaphore(
            Arc::new(Resolver::default()),
            2 * MEDIA_ADMISSION_UNIT_BYTES,
            Arc::clone(&semaphore),
        )
        .expect("second admission");
        let first_permit = first
            .state
            .get_mut()
            .unwrap()
            .admission(&first.semaphore, first.admission_units)
            .await;
        let second_task = tokio::spawn(
            second
                .state
                .get_mut()
                .unwrap()
                .admission(&second.semaphore, second.admission_units),
        );

        tokio::task::yield_now().await;
        assert!(
            !second_task.is_finished(),
            "a request must not proceed with only part of its declared weight"
        );

        drop(first_permit);
        drop(first);
        tokio::time::timeout(std::time::Duration::from_secs(1), second_task)
            .await
            .expect("second request acquires after complete capacity is released")
            .expect("admission task");
    }

    #[tokio::test]
    async fn dropping_the_last_admission_waiter_releases_its_semaphore_position() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let held = Arc::clone(&semaphore)
            .acquire_owned()
            .await
            .expect("test capacity");
        let body = b"queued media";
        let descriptor = MediaDescriptor::new(
            rsi_ai_protocol::MediaKind::Image,
            "image/png",
            u64::try_from(body.len()).expect("test body length"),
            hex::encode(Sha256::digest(body)),
        )
        .expect("descriptor");
        let context = PrepareContext {
            tool_replay: None,
            origin: rsi_ai_protocol::LanguageCallOrigin::default(),
            snapshot: PreparedCallSnapshot {
                language_settings: None,
                call_id: "1".to_owned(),
                deployment_id: "deployment".to_owned(),
                provider_family: "provider".to_owned(),
                capability: rsi_ai_protocol::AiCapability::Language,
                model: "model".to_owned(),
                protocol: "protocol".to_owned(),
                transport: "transport".to_owned(),
                endpoint_fingerprint: "endpoint".to_owned(),
                config_generation: 1,
                credential_source: None,
                retry_policy: RetryPolicy::default(),
            },
            credential: None,
            files: None,
            media: Some(Arc::new(
                MediaResolutions::new_with_semaphore(
                    Arc::new(Resolver::default()),
                    MEDIA_ADMISSION_UNIT_BYTES,
                    Arc::clone(&semaphore),
                )
                .expect("abandoned admission"),
            )),
        };
        let mut waiter = Box::pin(context.resolve_media(&descriptor, AbortSignal::new()));
        assert!(futures_util::poll!(waiter.as_mut()).is_pending());
        drop(waiter);

        drop(held);
        let _permit = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            Arc::clone(&semaphore).acquire_owned(),
        )
        .await
        .expect("an abandoned waiter must not retain released capacity")
        .expect("semaphore remains open");
    }
}
