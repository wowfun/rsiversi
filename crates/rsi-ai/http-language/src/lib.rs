//! Generation-bound Language deployments with JSON requests and SSE replies.

#![deny(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    marker::PhantomData,
    sync::Arc,
};

use http::{HeaderName, HeaderValue, Method, header};
use rsi_ai_protocol::{
    AiError, DiscoveredModel, DispatchStatus, ErrorKind, ErrorPhase, ImageToolResultCapability,
    LanguageModelLimits, LanguageModelProfiles, LanguageProfile, LanguageRequest,
    MAX_DISCOVERED_MODELS, MAX_DISCOVERY_BYTES, MessageContent, ReasoningEffortProfile,
    ToolCallKind, ToolDialect, validate_discovered_models,
};
use rsi_ai_provider::{
    AbortSignal, AdapterFuture, AdmittedLanguageRequest, LanguageAdapter, LanguageAdapterStream,
    LanguageRegistrarContract, ModelCatalog, PrepareContext, Prepared, ProviderPublication,
    ProviderRegistration,
};
use rsi_ai_transport::{
    DEFAULT_SSE_FRAME_BYTES, HttpRequest, HttpTransport, JsonRequestBody, ReqwestTransport,
    SseStream, SseTermination, collect_body, decode_sse, invalid_request_error, language_response,
    provider_error, provider_http_error, transport_connect_error,
};
use rsi_credentials_protocol::{CredentialRef, SecretValue};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;

/// Dialect-specific projection. HTTP lifetime and model admission are shared.
pub trait Dialect: Debug + Send + Sync + 'static {
    /// Correlation state produced while projecting the admitted messages.
    type Correlation: Send;

    const FAMILY: &'static str;
    const PROTOCOL: &'static str;
    const VERSION: &'static str;
    const KEY_HEADER: &'static str;
    const ERROR_CODE_FIELDS: &'static [&'static str];
    const TOOLS: ToolDialect;
    const FIXED_LEVELS: Option<&'static [&'static str]> = None;

    fn route(root: &str, model: &str) -> String;
    fn configure(request: HttpRequest) -> Result<HttpRequest, AiError> {
        Ok(request)
    }
    fn check(_request: &LanguageRequest) -> Result<(), AiError> {
        Ok(())
    }
    fn body(
        input: Input<'_>,
    ) -> impl Future<Output = Result<(JsonRequestBody, Self::Correlation), AiError>> + Send;
    fn decode(stream: SseStream, correlation: Self::Correlation) -> LanguageAdapterStream;
    fn list_url(root: &str, cursor: Option<&str>) -> String;
    fn parse_models(
        bytes: &[u8],
        out: &mut Vec<DiscoveredModel>,
    ) -> Result<Option<String>, AiError>;
}

/// Selected wire effort after applying this model's declared spelling.
#[derive(Debug)]
pub enum Effort {
    Inherit,
    Disable,
    Level(String),
}

/// Borrows the frozen request for one projection after Start.
#[allow(missing_debug_implementations)] // A projection borrows the full request and credential context.
pub struct Input<'a> {
    pub context: &'a PrepareContext,
    pub model: &'a str,
    pub request: &'a LanguageRequest,
    pub effort: Effort,
    pub default_reserve: u32,
    pub abort: AbortSignal,
}

/// Converts an upstream grammar failure without exposing the body.
pub fn protocol(message: &'static str) -> AiError {
    provider_error(
        ErrorKind::Protocol,
        ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        message,
    )
}

/// Attaches a symbolic stream failure without retaining raw diagnostics.
pub fn stream_failure(kind: ErrorKind, code: &str, summary: &'static str) -> AiError {
    provider_error(
        kind,
        ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        summary,
    )
    .with_provider_code(code)
    .unwrap_or_else(|_| protocol("invalid provider failure code"))
}

/// Rejects an unrepresentable feature before provider I/O.
pub fn unsupported(message: &'static str) -> AiError {
    provider_error(
        ErrorKind::Unsupported,
        ErrorPhase::Prepare,
        DispatchStatus::NotStarted,
        message,
    )
}

fn api_root<D: Dialect>(endpoint: &str) -> String {
    let root = endpoint.trim_end_matches('/');
    if root
        .rsplit('/')
        .next()
        .is_some_and(|part| part == D::VERSION || part == "v1")
    {
        root.to_owned()
    } else {
        format!("{root}/{}", D::VERSION)
    }
}

fn authenticated<D: Dialect>(
    method: Method,
    url: &str,
    key: &SecretValue,
) -> Result<HttpRequest, AiError> {
    let mut value = HeaderValue::from_str(key.expose_secret())
        .map_err(|_| invalid_request_error("invalid provider credential"))?;
    value.set_sensitive(true);
    let request = HttpRequest::new(method, url)
        .and_then(|request| request.header(HeaderName::from_static(D::KEY_HEADER), value))
        .map_err(invalid_request_error)?;
    D::configure(request)
}

/// Reads the complete provider catalog within one aggregate byte limit.
pub async fn discover_models<D: Dialect>(
    transport: &dyn HttpTransport,
    endpoint: &str,
    secret: &SecretValue,
) -> Result<Vec<DiscoveredModel>, AiError> {
    let root = api_root::<D>(endpoint);
    let stop = CancellationToken::new();
    let _cancel = stop.clone().drop_guard();
    let mut budget = MAX_DISCOVERY_BYTES;
    let mut models = Vec::new();
    let mut cursors = BTreeSet::new();
    let mut url = D::list_url(&root, None);
    loop {
        let request = authenticated::<D>(Method::GET, &url, secret)?;
        let response = transport
            .execute(request, stop.clone())
            .await
            .map_err(transport_connect_error)?;
        if !(200..300).contains(&response.status) {
            return Err(provider_http_error(
                response,
                ErrorPhase::FirstEvent,
                "Model discovery failed",
                D::ERROR_CODE_FIELDS,
            )
            .await);
        }
        let body = collect_body(response.body, budget)
            .await
            .map_err(rsi_ai_transport::transport_json_response_error)?;
        budget -= body.len();
        let Some(next) = D::parse_models(&body, &mut models)? else {
            break;
        };
        if next.is_empty()
            || next.len() > 4096
            || budget == 0
            || models.len() >= MAX_DISCOVERED_MODELS
            || cursors.len() + 1 >= MAX_DISCOVERED_MODELS
        {
            return Err(protocol("invalid or oversized model catalog"));
        }
        url = D::list_url(&root, Some(&next));
        if !cursors.insert(next) {
            return Err(protocol("repeated model catalog continuation"));
        }
    }
    validate_discovered_models(&models).map_err(protocol)?;
    Ok(models)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    deployment: String,
    credential: CredentialRef,
    endpoint: String,
    language_models: BTreeMap<String, LanguageModelLimits>,
    #[serde(default)]
    model_names: BTreeMap<String, String>,
    #[serde(default)]
    image_input: BTreeMap<String, bool>,
    #[serde(default)]
    reasoning_efforts: BTreeMap<String, ReasoningEffortProfile>,
    #[serde(default)]
    reasoning_values: rsi_ai_provider::EffortValues,
    #[serde(default)]
    retry_policy: rsi_ai_provider::DeploymentRetryPolicy,
}

#[derive(Debug)]
struct Deployment<D> {
    name: String,
    credential: CredentialRef,
    api: Api<D>,
    retry: rsi_ai_provider::DeploymentRetryPolicy,
}

/// Concrete provider plugins select a dialect and may inject a test transport.
#[derive(Debug, Default)]
pub struct Factory<D> {
    transport: Option<Arc<dyn HttpTransport>>,
    dialect: PhantomData<D>,
}

impl<D: Dialect> Factory<D> {
    #[must_use]
    pub fn with_transport(transport: Arc<dyn HttpTransport>) -> Self {
        Self {
            transport: Some(transport),
            dialect: PhantomData,
        }
    }
}

#[async_trait::async_trait]
impl<D: Dialect> PluginFactory for Factory<D> {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let invalid = |error: AiError| MetaError::InvalidInput(error.to_string());
        let config =
            Config::deserialize(desired).map_err(|e| MetaError::InvalidInput(e.to_string()))?;
        rsi_ai_protocol::validate_identifier("deployment", &config.deployment)
            .map_err(MetaError::InvalidInput)?;
        let catalog = ModelCatalog::new(
            config.language_models,
            config.model_names,
            config.reasoning_efforts,
            config.image_input,
            config.reasoning_values,
        )
        .map_err(invalid)?;
        let api = Api::<D>::new(&config.endpoint, catalog).map_err(invalid)?;
        let retained = size_of::<Deployment<D>>()
            + 2 * size_of::<usize>() // Shared endpoint reference counts.
            + api.endpoint.len()
            + api
                .catalog
                .retained_bytes(&config.deployment, &config.credential, Some(&config.retry_policy));
        Ok(PreparedActivation::unchanged_with_state(
            Deployment {
                name: config.deployment,
                credential: config.credential,
                api,
                retry: config.retry_policy,
            },
            retained,
        )
        .requiring_local::<LanguageRegistrarContract>())
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let deployment = plan.take_state::<Deployment<D>>()?;
        let generation = plan
            .context()
            .owner()
            .ok_or_else(|| MetaError::Activation("missing provider owner".into()))?
            .1
            .0;
        let transport: Arc<dyn HttpTransport> = match &self.transport {
            Some(transport) => transport.clone(),
            None => {
                Arc::new(ReqwestTransport::new().map_err(|e| MetaError::Activation(e.to_string()))?)
            }
        };
        let fingerprint = format!(
            "sha256-{}",
            hex::encode(Sha256::digest(deployment.api.endpoint.as_bytes()))
        );
        let adapter = deployment.api.with_transport(transport);
        let registered = ProviderRegistration::builder(&deployment.name, D::FAMILY)
            .and_then(|builder| builder.with_protocol(D::PROTOCOL, "http", fingerprint))
            .and_then(|builder| {
                builder
                    .with_credential(deployment.credential)
                    .with_config_generation(generation)
                    .with_retry_policy(deployment.retry)
                    .with_language(adapter)
                    .build()
            })
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        let publication = ProviderPublication::publish(
            Arc::new(registered),
            Some(plan.local::<LanguageRegistrarContract>()?),
            None,
        )
        .map_err(|e| MetaError::Activation(e.to_string()))?;
        plan.defer(
            "withdraw language provider",
            Box::new(move || {
                Box::pin(async move {
                    drop(publication);
                    Ok(())
                })
            }),
        )
    }
}

/// Validated API root and model declarations. Construction performs no I/O.
#[derive(Debug)]
pub struct Api<D> {
    catalog: ModelCatalog,
    endpoint: Arc<str>,
    dialect: PhantomData<D>,
}

impl<D: Dialect> Api<D> {
    pub fn new(endpoint: &str, catalog: ModelCatalog) -> Result<Self, AiError> {
        if catalog.profiles().iter().len() == 0 || endpoint.contains(['?', '#']) {
            return Err(invalid_request_error(
                "expected an API root and at least one language model",
            ));
        }
        if let Some(levels) = D::FIXED_LEVELS {
            catalog.require_fixed_levels(levels)?;
        }
        let endpoint = api_root::<D>(endpoint);
        HttpRequest::new(Method::POST, D::route(&endpoint, "model"))
            .map_err(invalid_request_error)?;
        Ok(Self {
            catalog,
            endpoint: endpoint.into(),
            dialect: PhantomData,
        })
    }

    /// Binds this generation to its transport for all admitted calls.
    pub fn with_transport(self, transport: Arc<dyn HttpTransport>) -> impl LanguageAdapter {
        Adapter {
            api: self,
            transport,
        }
    }
}

#[derive(Debug)]
struct Adapter<D> {
    api: Api<D>,
    transport: Arc<dyn HttpTransport>,
}

impl<D: Dialect> LanguageAdapter for Adapter<D> {
    fn models(&self) -> &LanguageModelProfiles {
        self.api.catalog.profiles()
    }
    fn display_name(&self, model: &str) -> Option<&str> {
        self.api.catalog.display_name(model)
    }

    fn describe(&self, model: &str) -> Result<LanguageProfile, AiError> {
        let limits = self.api.catalog.limits(model)?;
        Ok(LanguageProfile::new(
            limits.context_window_tokens(),
            limits.default_output_reserve_tokens(),
            limits.max_output_reserve_tokens(),
            D::TOOLS,
            false,
            ImageToolResultCapability::No,
            vec![],
        )
        .expect("validated model limits")
        .with_reasoning_efforts(self.api.catalog.efforts(model)))
    }

    fn validate_request(&self, model: &str, request: &LanguageRequest) -> Result<(), AiError> {
        self.api.catalog.validate(model, request, false)?;
        if !request.hosted_tools().is_empty()
            || !request.extensions().is_empty()
            || request.tools().iter().any(|tool| tool.freeform().is_some())
        {
            return Err(unsupported(
                "only caller-provided function tools are supported",
            ));
        }
        for block in request
            .messages()
            .iter()
            .flat_map(rsi_ai_protocol::Message::content)
        {
            match block {
                MessageContent::Audio(_) => return Err(unsupported("audio input is unavailable")),
                MessageContent::ToolCall(call) if call.kind == ToolCallKind::Freeform => {
                    return Err(unsupported("freeform tool history is unavailable"));
                }
                MessageContent::ToolResult { content, .. }
                    if !content
                        .iter()
                        .all(|part| matches!(part, MessageContent::Text { .. })) =>
                {
                    return Err(unsupported("tool results require text"));
                }
                _ => {}
            }
        }
        D::check(request)
    }

    fn prepare_admitted(
        &self,
        context: PrepareContext,
        input: AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, AiError>> {
        let (model, request) = input.into_parts();
        let snapshot = context.snapshot().clone();
        let default_reserve = self
            .api
            .catalog
            .profiles()
            .get(&model)
            .expect("admitted model")
            .default_output_reserve_tokens();
        let effort = self
            .api
            .catalog
            .selected(&model, &request)
            .map_or(Effort::Inherit, |level| {
                match self.api.catalog.api_value(&model, level) {
                    Some(wire) => Effort::Level(wire.to_owned()),
                    None => Effort::Disable,
                }
            });
        let transport = self.transport.clone();
        let endpoint = self.api.endpoint.clone();
        Box::pin(async move {
            Ok(Prepared::new(snapshot, move |abort| {
                Box::pin(async move {
                    let key = context.credential().ok_or_else(|| {
                        provider_error(
                            ErrorKind::Authentication,
                            ErrorPhase::Send,
                            DispatchStatus::NotDispatched,
                            "provider credential is unavailable",
                        )
                    })?;
                    let url = D::route(&endpoint, &model);
                    let outgoing = authenticated::<D>(Method::POST, &url, &key.secret)?
                        .header(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        )
                        .and_then(|r| {
                            r.header(
                                header::ACCEPT,
                                HeaderValue::from_static("text/event-stream"),
                            )
                        })
                        .map_err(invalid_request_error)?;
                    let (body, correlation) = D::body(Input {
                        context: &context,
                        model: &model,
                        request: &request,
                        effort,
                        default_reserve,
                        abort: abort.clone(),
                    })
                    .await?;
                    context.release_resolved_media();
                    let response = transport
                        .execute_language(
                            outgoing.json_body(body),
                            context.origin(),
                            abort.cancellation_token(),
                        )
                        .await
                        .map_err(transport_connect_error)?;
                    language_response(
                        response,
                        "Language service request failed",
                        D::ERROR_CODE_FIELDS,
                        |body| {
                            D::decode(
                                decode_sse(body, SseTermination::Eof, DEFAULT_SSE_FRAME_BYTES),
                                correlation,
                            )
                        },
                    )
                    .await
                })
            }))
        })
    }
}
