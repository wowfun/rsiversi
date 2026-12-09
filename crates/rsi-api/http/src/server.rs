use crate::{
    HttpConfig,
    access::Access,
    delivery::{Delivery, Flush, FlushIo},
    policy::{Policy, one},
};
use bytes::Bytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    body::{Body as _, Frame, Incoming},
    server::conn::{http1, http2},
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rsi_api_protocol::{
    ApiDispatch, ApiError, ApiMessage, ApiOutput, DeviceAuthentication, EndpointId, HostEpoch,
    OperationEffect, RequestEncoding, Result,
};
use rsi_meta::Execution;
use std::{convert::Infallible, io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::Semaphore,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

pub(crate) type Body = UnsyncBoxBody<Bytes, io::Error>;
#[cfg(test)]
#[path = "server/delivery_tests.rs"]
mod delivery_tests;

/// Explicit capabilities and identities belonging to one served generation.
#[derive(Clone, Debug)]
pub struct HttpServices {
    /// Exact domain dispatcher.
    pub dispatch: Arc<dyn ApiDispatch>,
    /// Device verification without local administrative authority.
    pub authentication: Arc<dyn DeviceAuthentication>,
    /// Persisted deployment identity supplied by its exclusive owner.
    pub endpoint: EndpointId,
    /// Exact running generation shared with the local owner metadata.
    pub epoch: HostEpoch,
}

#[derive(Debug)]
pub(crate) struct State {
    pub assets: Option<Arc<dyn crate::HttpAssets>>,
    pub upstream: Option<Arc<crate::ApplicationRoutes>>,
    pub bootstrap: Option<Arc<dyn crate::BrowserBootstrap>>,
    pub browser_session_bootstrap: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
    pub browser_owner: Option<Arc<dyn crate::BrowserOwner>>,
    pub fallback_browser_principal: rsi_api_protocol::DeviceId,
    pub streaming_upload: Option<Arc<dyn rsi_api_protocol::StreamingUploadHandler>>,
    pub upload_quotas: Arc<crate::streaming_upload::UploadQuotas>,
    pub asset_deliveries: Arc<Semaphore>,
    pub diagnostics: crate::HttpDiagnostics,
    pub dispatch: Arc<dyn ApiDispatch>,
    pub endpoint: EndpointId,
    pub epoch: HostEpoch,
    pub access: Access,
    pub execution: Execution,
    pub unclassified: Arc<Semaphore>,
    pub socket_scratch: rsi_api_protocol::ByteBudget,
}

/// Native listener whose shutdown releases transports independently of admitted mutations.
pub struct HttpServer {
    listener: TcpListener,
    state: State,
    tls: Option<TlsAcceptor>,
}
impl std::fmt::Debug for HttpServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpServer")
            .field("listener", &self.listener)
            .field("access", &self.state.access)
            .field("tls", &self.tls.is_some())
            .finish_non_exhaustive()
    }
}

impl HttpServer {
    pub(crate) fn set_browser_owner(&mut self, owner: Option<Arc<dyn crate::BrowserOwner>>) {
        self.state.browser_owner = owner;
    }
    /// Attaches optional non-secret single-document bootstrap enrichment.
    pub fn set_browser_session_bootstrap(
        &mut self,
        provider: Option<Arc<dyn crate::BrowserSessionBootstrap>>,
    ) {
        self.state.browser_session_bootstrap = provider;
    }
    pub(crate) fn set_streaming_upload(
        &mut self,
        handler: Option<Arc<dyn rsi_api_protocol::StreamingUploadHandler>>,
    ) {
        self.state.streaming_upload = handler;
    }
    /// Validates policy and TLS assets before binding its configured listening address.
    pub async fn bind(
        execution: Execution,
        config: HttpConfig,
        services: HttpServices,
    ) -> Result<Self> {
        let policy = config.policy()?;
        let tls = match &config.tls {
            Some(files) => Some(crate::tls::acceptor(files).await?),
            None => None,
        };
        let listener = TcpListener::bind(config.bind)
            .await
            .map_err(|_| ApiError::Backend("HTTP bind failed".into()))?;
        Ok(Self::new(execution, listener, policy, tls, services))
    }

    /// Uses an already-bound listener, preserving all configured security validation.
    pub async fn from_listener(
        execution: Execution,
        listener: TcpListener,
        config: HttpConfig,
        services: HttpServices,
    ) -> Result<Self> {
        if listener
            .local_addr()
            .map_err(|_| ApiError::Invalid("listener address unavailable".into()))?
            != config.bind
        {
            return Err(ApiError::Invalid(
                "listener differs from configured bind address".into(),
            ));
        }
        let policy = config.policy()?;
        let tls = match &config.tls {
            Some(files) => Some(crate::tls::acceptor(files).await?),
            None => None,
        };
        Ok(Self::new(execution, listener, policy, tls, services))
    }

    fn new(
        execution: Execution,
        listener: TcpListener,
        policy: Policy,
        tls: Option<TlsAcceptor>,
        services: HttpServices,
    ) -> Self {
        let fallback_browser_principal = State::default_browser_principal(&services.endpoint);
        Self {
            listener,
            state: State {
                assets: None,
                upstream: None,
                bootstrap: None,
                browser_session_bootstrap: None,
                browser_owner: None,
                fallback_browser_principal,
                streaming_upload: None,
                upload_quotas: Arc::default(),
                asset_deliveries: Arc::new(Semaphore::new(8)),
                diagnostics: crate::HttpDiagnostics::default(),
                dispatch: services.dispatch,
                endpoint: services.endpoint,
                epoch: services.epoch,
                access: Access::Remote {
                    policy,
                    authentication: services.authentication,
                },
                execution,
                unclassified: Arc::new(Semaphore::new(32)),
                socket_scratch: rsi_api_protocol::ByteBudget::default(),
            },
            tls,
        }
    }

    /// Binds streaming application routes before this listener starts.
    #[must_use]
    pub fn with_application_upstream(mut self, upstream: Arc<crate::ApplicationRoutes>) -> Self {
        self.state.upstream = Some(upstream);
        self
    }

    /// Adds an explicitly owned immutable asset capability before this listener starts.
    #[must_use]
    pub fn with_assets(mut self, assets: Arc<dyn crate::HttpAssets>) -> Self {
        self.state.assets = Some(assets);
        self
    }

    /// Enables streaming verbatim file publication on `POST /api/v2/media/publish-file`.
    #[must_use]
    pub fn with_streaming_upload(
        mut self,
        handler: Arc<dyn rsi_api_protocol::StreamingUploadHandler>,
    ) -> Self {
        self.state.streaming_upload = Some(handler);
        self
    }

    /// Enables browser bootstrap only on an explicitly loopback HTTP listener.
    pub fn with_browser_bootstrap(
        mut self,
        bootstrap: Arc<dyn crate::BrowserBootstrap>,
    ) -> Result<Self> {
        if !self.local_addr()?.ip().is_loopback() || self.tls.is_some() {
            return Err(ApiError::Invalid(
                "browser bootstrap requires loopback HTTP".into(),
            ));
        }
        self.state.bootstrap = Some(bootstrap);
        Ok(self)
    }

    /// Returns the actual listener address, including its selected ephemeral port.
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.listener
            .local_addr()
            .map_err(|_| ApiError::Backend("listener address unavailable".into()))
    }

    /// Observes API failures without retaining the listener or any request payload.
    pub fn diagnostics(&self) -> crate::HttpDiagnostics {
        self.state.diagnostics.clone()
    }

    /// Serves at most 128 connections and drains transport jobs after cancellation.
    pub async fn serve(self, shutdown: CancellationToken) -> Result<()> {
        let shared = Arc::new(self.state);
        let shutdown = shutdown.child_token();
        let _lifetime = CancelOnDrop(shutdown.clone());
        let connections = Arc::new(Semaphore::new(128));
        let handshakes = shared.unclassified.clone();
        let mut jobs = FuturesUnordered::new();
        let mut retry_at: Option<rsi_meta::Deadline> = None;
        let result = loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break Ok(()),
                _ = jobs.next(), if !jobs.is_empty() => {},
                accepted = async {
                    if let Some(deadline) = &retry_at { deadline.wait().await; }
                    self.listener.accept().await
                } => {
                    let Ok((socket, peer)) = accepted else {
                        shared.diagnostics.connection_failure();
                        retry_at = Some(shared.execution.deadline_after(Duration::from_millis(100)));
                        continue;
                    };
                    let _ = socket.set_nodelay(true);
                    retry_at = None;
                    let Ok(permit) = connections.clone().try_acquire_owned() else { shared.diagnostics.connection_failure(); continue; };
                    let Ok(handshake) = handshakes.clone().try_acquire_owned() else { shared.diagnostics.connection_failure(); continue; };

                    let state = shared.clone();
                    let tls = self.tls.clone();
                    let stop = shutdown.clone();
                    jobs.push(shared.execution.spawn(async move {
                        let _permit = permit;
                        if let Some(tls) = tls {
                            let deadline = state.execution.deadline_after(Duration::from_secs(10));
                            let accepted = tokio::select! { biased; () = stop.cancelled() => return, result = deadline.timeout(tls.accept(socket)) => result };
                            if let Ok(Ok(mut stream)) = accepted {
                                stream.get_mut().1.set_buffer_limit(Some(16 * 1024));
                                if stream.get_ref().1.alpn_protocol() == Some(b"h2") {
                                    serve_h2(stream, state, stop, handshake, peer).await;
                                } else {
                                    serve_connection(stream, state, stop, handshake, Some(peer), true).await;
                                }
                            } else { state.diagnostics.tls_failure(); }
                        } else { serve_connection(socket, state, stop, handshake, Some(peer), true).await; }
                    }));
                }
            }
        };
        shutdown.cancel();
        drop(self.listener);
        while jobs.next().await.is_some() {}
        result
    }
}

struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

enum PendingUpgrade {
    BrowserStream(crate::browser_stream::Pending),
    Mux(crate::mux_stream::PendingMux),
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn serve_connection<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    socket: T,
    state: Arc<State>,
    stop: CancellationToken,
    idle_permit: tokio::sync::OwnedSemaphorePermit,
    peer: Option<SocketAddr>,
    keep_alive: bool,
) {
    let diagnostics = state.diagnostics.clone();
    let flush = Arc::new(Flush::default());
    let socket = FlushIo::new(
        crate::bounded_io::WriteBound::new(socket, state.execution.clone()),
        flush.clone(),
    );
    let activity = crate::delivery::Activity::new(state.unclassified.clone(), idle_permit);
    activity.track_flush(&flush);
    let requests = activity.clone();
    let upgraded: Arc<std::sync::Mutex<Option<PendingUpgrade>>> =
        Arc::new(std::sync::Mutex::new(None));
    let pending = upgraded.clone();
    let owner = state.clone();
    let service = service_fn(move |request| {
        let state = state.clone();
        let pending = pending.clone();
        let flush = flush.clone();
        let delivery = Delivery::for_stream(&requests, flush.clone());
        async move {
            let response = if let Some(delivery) = delivery {
                let application_route = state
                    .upstream
                    .as_ref()
                    .is_some_and(|u| u.current().owns(request.uri().path()));
                let mut response = if !application_route && crate::mux_stream::is_mux_path(&request)
                {
                    match crate::mux_stream::prepare_h1(&state, request, &delivery).await {
                        Ok((response, socket)) => {
                            *pending.lock().expect("upgrade slot poisoned") =
                                Some(PendingUpgrade::Mux(socket));
                            state.decorate(response, http::Version::HTTP_11)
                        }
                        Err(error) => state.decorate(failure(error), http::Version::HTTP_11),
                    }
                } else if !application_route && crate::browser_stream::is_upgrade(&request) {
                    match crate::browser_stream::prepare(&state, request, &delivery).await {
                        Ok((response, socket)) => {
                            *pending.lock().expect("upgrade slot poisoned") =
                                Some(PendingUpgrade::BrowserStream(socket));
                            state.decorate(response, http::Version::HTTP_11)
                        }
                        Err(error) => state.decorate(failure(error), http::Version::HTTP_11),
                    }
                } else {
                    state.response(request, &delivery, peer).await
                };
                if response.status() == StatusCode::SWITCHING_PROTOCOLS {
                    flush.retain_until_close(delivery);
                    response
                } else {
                    if !keep_alive {
                        response
                            .headers_mut()
                            .insert("connection", http::HeaderValue::from_static("close"));
                    }
                    delivery.begin_body(
                        response
                            .headers()
                            .get(http::header::CONTENT_TYPE)
                            .is_some_and(|value| value == "text/event-stream"),
                    );
                    response.map(|body| delivery.body(body))
                }
            } else {
                let mut response =
                    state.decorate(failure(ApiError::Capacity), http::Version::HTTP_11);
                response
                    .headers_mut()
                    .insert("connection", http::HeaderValue::from_static("close"));
                response
            };
            Ok::<_, Infallible>(response)
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(32 * 1024)
        .max_headers(64)
        .keep_alive(keep_alive)
        .writev(true);
    {
        let connection = builder
            .serve_connection(TokioIo::new(socket), service)
            .with_upgrades();
        tokio::pin!(connection);
        tokio::select! {
            biased;
            () = stop.cancelled() => {},
            result = &mut connection => {
                if result.is_err() { diagnostics.connection_failure(); }
            },
            () = activity.expired() => {},
        }
    }
    let pending = upgraded.lock().expect("upgrade slot poisoned").take();
    match pending {
        Some(PendingUpgrade::BrowserStream(pending)) => pending.run(owner, stop).await,
        Some(PendingUpgrade::Mux(pending)) => pending.run(owner, stop).await,
        None => {}
    }
}

async fn serve_h2<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    socket: T,
    state: Arc<State>,
    stop: CancellationToken,
    idle_permit: tokio::sync::OwnedSemaphorePermit,
    peer: SocketAddr,
) {
    let diagnostics = state.diagnostics.clone();
    let flush = Arc::new(Flush::default());
    let socket = FlushIo::new(
        crate::bounded_io::WriteBound::new(socket, state.execution.clone()),
        flush.clone(),
    );
    let tasks = crate::h2_tasks::Tasks::new(state.execution.clone());
    let activity = crate::delivery::Activity::new(state.unclassified.clone(), idle_permit);
    activity.track_flush(&flush);
    let requests = activity.clone();
    let stop_for_streams = stop.clone();
    let service = service_fn(move |request: Request<Incoming>| {
        let state = state.clone();
        let stop_stream = stop_for_streams.clone();
        let delivery = Delivery::for_stream(&requests, flush.clone());
        async move {
            let response = if let Some(delivery) = delivery {
                let application_route = state
                    .upstream
                    .as_ref()
                    .is_some_and(|u| u.current().owns(request.uri().path()));
                if !application_route && crate::mux_stream::is_mux_path(&request) {
                    match crate::mux_stream::prepare_h2(
                        &state,
                        request,
                        delivery.clone(),
                        stop_stream,
                    )
                    .await
                    {
                        Ok(response) => state.decorate(response, http::Version::HTTP_2),
                        Err(error) => {
                            let response = state.decorate(failure(error), http::Version::HTTP_2);
                            delivery.begin_body(false);
                            response.map(|body| delivery.body(body))
                        }
                    }
                } else {
                    let response = state.response(request, &delivery, Some(peer)).await;
                    delivery.begin_body(
                        response
                            .headers()
                            .get(http::header::CONTENT_TYPE)
                            .is_some_and(|value| value == "text/event-stream"),
                    );
                    response.map(|body| delivery.body(body))
                }
            } else {
                state.decorate(failure(ApiError::Capacity), http::Version::HTTP_2)
            };
            Ok::<_, Infallible>(response)
        }
    });
    let mut builder = http2::Builder::new(tasks.clone());
    builder
        .enable_connect_protocol()
        .timer(TokioTimer::new())
        .adaptive_window(false)
        .initial_connection_window_size(64 * 1024)
        .initial_stream_window_size(64 * 1024)
        .max_concurrent_streams(32)
        .max_frame_size(16 * 1024)
        .max_send_buf_size(64 * 1024)
        .max_header_list_size(32 * 1024)
        .header_table_size(4096)
        .max_pending_accept_reset_streams(32)
        .max_local_error_reset_streams(32);
    {
        let connection = builder.serve_connection(TokioIo::new(socket), service);
        tokio::pin!(connection);
        tokio::select! { biased;
            () = stop.cancelled() => {},
            result = &mut connection => { if result.is_err() { diagnostics.connection_failure(); } },
            () = activity.expired() => {},
        }
    }
    tasks.close().await;
}

impl State {
    async fn response(
        &self,
        request: Request<Incoming>,
        connection: &Delivery,
        peer: Option<SocketAddr>,
    ) -> Response<Body> {
        let version = request.version();
        let response = match self.handle(request, connection, peer).await {
            Ok(response) => response,
            Err(error) => failure(error),
        };
        self.decorate(response, version)
    }

    fn decorate(&self, mut response: Response<Body>, version: http::Version) -> Response<Body> {
        self.diagnostics.response(response.status());
        let cache = response
            .extensions_mut()
            .remove::<crate::upstream::ApplicationCache>()
            .map_or_else(
                || http::HeaderValue::from_static("no-store"),
                |cache| cache.0,
            );
        let headers = response.headers_mut();
        headers.insert(
            "x-rsi-http-version",
            http::HeaderValue::from_static(if version == http::Version::HTTP_2 {
                "2"
            } else {
                "1.1"
            }),
        );
        headers.insert("cache-control", cache);
        headers.insert(
            "x-content-type-options",
            http::HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            "x-rsi-wire-version",
            http::HeaderValue::from(rsi_api_protocol::API_WIRE_VERSION),
        );
        headers.insert(
            "x-rsi-endpoint-id",
            self.endpoint.as_str().parse().expect("validated identity"),
        );
        headers.insert(
            "x-rsi-host-epoch",
            self.epoch.as_str().parse().expect("validated identity"),
        );
        response
    }

    async fn handle(
        &self,
        request: Request<Incoming>,
        connection: &Delivery,
        peer: Option<SocketAddr>,
    ) -> Result<Response<Body>> {
        self.access.fence(&request)?;
        if let Some(upstream) = self.upstream.as_ref().map(|routes| routes.current())
            && upstream.owns(request.uri().path())
        {
            return upstream.forward(self, request, connection, peer).await;
        }
        if request.method() == http::Method::GET
            && let Some(assets) = &self.assets
        {
            if request.uri().query().is_some() || !request.body().is_end_stream() {
                return Err(ApiError::Invalid(
                    "asset GET requires no query or body".into(),
                ));
            }
            let permit = self
                .asset_deliveries
                .clone()
                .try_acquire_owned()
                .map_err(|_| ApiError::Capacity)?;
            connection.admit(rsi_api_protocol::ApiAdmission::new(Arc::new(permit)));
            let origin = match &self.access {
                crate::access::Access::Remote { policy, .. } => policy.origin.as_str(),
                #[cfg(any(unix, windows))]
                crate::access::Access::Local(_) => return Err(ApiError::Unauthorized),
            };
            let path = request.uri().path();
            let is_root_doc = path == "/" || path == "/index.html";
            let asset = assets.get(path)?;
            if is_root_doc
                && let Some(provider) = &self.browser_session_bootstrap
                && let Ok(device) = self.access.application_device(request.headers(), true, false)
                && let Some(asset) = asset
            {
                let extra = provider.bootstrap_data().await;
                let payload = crate::access::bootstrap_json(
                    &self.endpoint,
                    &device.id,
                    &self.epoch,
                    Some(&extra),
                );
                let mut response = render_authenticated_root_document(
                    asset,
                    request.headers(),
                    origin,
                    &payload,
                    extra.profile_preferences.as_ref(),
                )?;
                response.headers_mut().insert(
                    http::header::VARY,
                    http::HeaderValue::from_static("Cookie"),
                );
                response
                    .extensions_mut()
                    .insert(crate::upstream::ApplicationCache(
                        http::HeaderValue::from_static("private, no-store"),
                    ));
                return Ok(response);
            }
            let mut response = crate::assets::response(asset, request.headers(), origin)?;
            if is_root_doc {
                response.headers_mut().insert(
                    http::header::VARY,
                    http::HeaderValue::from_static("Cookie"),
                );
            }
            return Ok(response);
        }
        self.handle_api(request, connection).await
    }
    async fn handle_api(
        &self,
        request: Request<Incoming>,
        connection: &Delivery,
    ) -> Result<Response<Body>> {
        if request.method() != http::Method::POST || request.uri().query().is_some() {
            return Err(ApiError::Invalid(
                "API requires POST without query parameters".into(),
            ));
        }
        let (parts, body) = request.into_parts();
        let path = parts.uri.path();
        if path == rsi_api_protocol::BROWSER_BOOTSTRAP_PATH {
            let bootstrap = self.bootstrap.as_ref().ok_or(ApiError::Unavailable)?;
            return self
                .access
                .bootstrap(
                    &parts.headers,
                    &body,
                    bootstrap.as_ref(),
                    &self.endpoint,
                    &self.epoch,
                    self.browser_session_bootstrap.as_ref(),
                )
                .await;
        }
        if matches!(
            path,
            rsi_api_protocol::LOGIN_PATH | rsi_api_protocol::LOGOUT_PATH
        ) {
            return self
                .access
                .cookie(
                    path,
                    &parts.headers,
                    &body,
                    &self.endpoint,
                    &self.epoch,
                    self.browser_session_bootstrap.as_ref(),
                )
                .await;
        }
        if path == rsi_api_protocol::MEDIA_PUBLISH_FILE_PATH {
            return crate::streaming_upload::handle(self, &parts.headers, body, connection).await;
        }
        let caller = self.access.authenticate(&parts.headers)?;
        let operation = operation(path)?;
        if operation != rsi_api_protocol::describe_operation().call()
            && one(&parts.headers, "x-rsi-host-epoch")? != Some(self.epoch.as_str())
        {
            return Err(ApiError::EpochStale);
        }
        if one(&parts.headers, "x-rsi-wire-version")?
            != Some(rsi_api_protocol::API_WIRE_VERSION_STR)
        {
            return Err(ApiError::Unavailable);
        }
        let content_type = request_content_type(&parts.headers)?;
        let browser_owner = if !parts.headers.contains_key(http::header::AUTHORIZATION)
            && operation != rsi_api_protocol::caller_operation().call()
            && matches!(caller.origin, rsi_api_protocol::CallOrigin::Device(_))
        {
            Some(self.browser_principal().await?)
        } else {
            None
        };
        let invocation =
            self.dispatch
                .admit_with_browser_owner(&operation, caller.origin, browser_owner)?;
        let spec = invocation.spec().clone();
        let mime = match spec.encoding {
            RequestEncoding::Json => "application/json",
            RequestEncoding::Binary => "application/octet-stream",
        };
        if content_type != mime {
            return Err(ApiError::Invalid(
                "request encoding does not match operation".into(),
            ));
        }
        connection.admit(invocation.retain_admission());
        let retiring = invocation.retiring();
        let input = receive(
            body,
            &parts.headers,
            invocation.input_budget(),
            spec.maximum_request_bytes,
            &self.execution,
            &retiring,
            &caller.revoked,
        )
        .await?;
        if caller.revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        let result = invocation.invoke(input);
        let output = tokio::select! { biased;
            () = caller.revoked.cancelled() => return Err(ApiError::Unauthorized.after_dispatch(spec.effect == OperationEffect::Mutation)),
            output = result => output?,
        };
        Ok(match output {
            ApiOutput::Reply(message) => reply(message),
            ApiOutput::Stream(stream) => crate::sse::response(stream, caller.revoked),
        })
    }
}

fn request_content_type(headers: &http::HeaderMap) -> Result<&str> {
    match one(headers, "content-type")? {
        Some(mime @ ("application/json" | "application/octet-stream"))
            if !headers.contains_key(http::header::CONTENT_ENCODING) =>
        {
            Ok(mime)
        }
        _ => Err(ApiError::Invalid("unsupported request encoding".into())),
    }
}

pub(crate) fn operation(path: &str) -> Result<rsi_api_protocol::OperationCall> {
    rsi_api_protocol::OperationCall::from_path(path)
}

async fn receive(
    mut body: Incoming,
    headers: &http::HeaderMap,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
    execution: &Execution,
    retiring: &CancellationToken,
    revoked: &CancellationToken,
) -> Result<rsi_api_protocol::RetainedBytes> {
    let declared = one(headers, "content-length")?
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| ApiError::Invalid("invalid content length".into()))
        })
        .transpose()?;
    if declared.is_some_and(|bytes| bytes > maximum) {
        return Err(ApiError::Invalid("body exceeds registered bound".into()));
    }
    let mut receiver =
        rsi_api_protocol::ByteAccumulator::new(&budget, declared.unwrap_or(maximum))?;
    let deadline = execution.deadline_after(Duration::from_mins(1));
    loop {
        let frame = tokio::select! { biased;
            () = retiring.cancelled() => return Err(ApiError::ShuttingDown),
            () = revoked.cancelled() => return Err(ApiError::Unauthorized),
            frame = deadline.timeout(body.frame()) => frame.map_err(|_| ApiError::Invalid("body receive deadline elapsed".into()))?,
        };
        match frame {
            None => break,
            Some(Err(_)) => return Err(ApiError::Invalid("incomplete request body".into())),
            Some(Ok(frame)) => {
                let bytes = frame
                    .into_data()
                    .map_err(|_| ApiError::Invalid("request trailers are not supported".into()))?;
                receiver.append(&bytes)?;
            }
        }
    }
    let input = receiver.finish_compact()?;
    if declared.is_some_and(|bytes| bytes != input.len()) {
        return Err(ApiError::Invalid("incomplete request body".into()));
    }
    Ok(input)
}

pub(crate) fn full(bytes: Bytes) -> Body {
    Full::new(bytes)
        .map_err(|never| match never {})
        .boxed_unsync()
}

fn render_authenticated_root_document(
    asset: crate::HttpAsset,
    headers: &http::HeaderMap,
    origin: &str,
    payload: &serde_json::Value,
    profile_preferences: Option<&serde_json::Value>,
) -> Result<Response<Body>> {
    if headers.contains_key("range") {
        return Err(ApiError::Invalid(
            "asset requests do not accept byte ranges".into(),
        ));
    }
    let raw_html = std::str::from_utf8(asset.bytes.as_bytes())
        .map_err(|_| ApiError::Backend("root document is not UTF-8".into()))?;
    let json = serde_json::to_string(payload)
        .map_err(|_| ApiError::Backend("bootstrap payload serialization failed".into()))?;
    let escaped_json = if json.contains('<') {
        json.replace('<', "\\u003c")
    } else {
        json
    };
    let mut html_attrs = String::new();
    if let Some(prefs) = profile_preferences {
        let prefs_json = serde_json::to_string(prefs)
            .map_err(|_| ApiError::Backend("preferences serialization failed".into()))?;
        html_attrs.push_str(" data-rsi-preferences='");
        let mut start = 0;
        for (idx, special) in prefs_json.match_indices(['&', '\'', '<']) {
            html_attrs.push_str(&prefs_json[start..idx]);
            html_attrs.push_str(match special {
                "&" => "&amp;",
                "'" => "&#39;",
                _ => "&lt;",
            });
            start = idx + 1;
        }
        html_attrs.push_str(&prefs_json[start..]);
        html_attrs.push('\'');
        match prefs["value"]["appearance"]["theme"].as_str() {
            Some("light") => html_attrs.push_str(" data-theme=\"light\""),
            Some("dark") => html_attrs.push_str(" data-theme=\"dark\""),
            _ => {}
        }
    }
    const SCRIPT_OPEN: &str = r#"<script id="rsi-authenticated-bootstrap" type="application/json">"#;
    const SCRIPT_CLOSE: &str = "</script>";
    let mut rendered = String::with_capacity(
        raw_html.len() + html_attrs.len() + SCRIPT_OPEN.len() + escaped_json.len() + SCRIPT_CLOSE.len(),
    );
    let mut cursor = 0;
    if !html_attrs.is_empty()
        && let Some(html_pos) = raw_html.find("<html")
    {
        let insert_at = html_pos + "<html".len();
        rendered.push_str(&raw_html[cursor..insert_at]);
        rendered.push_str(&html_attrs);
        cursor = insert_at;
    }
    if let Some(head_end_rel) = raw_html[cursor..].find("</head>") {
        let head_end = cursor + head_end_rel;
        rendered.push_str(&raw_html[cursor..head_end]);
        rendered.push_str(SCRIPT_OPEN);
        rendered.push_str(&escaped_json);
        rendered.push_str(SCRIPT_CLOSE);
        rendered.push_str(&raw_html[head_end..]);
    } else {
        rendered.push_str(&raw_html[cursor..]);
        rendered.push_str(SCRIPT_OPEN);
        rendered.push_str(&escaped_json);
        rendered.push_str(SCRIPT_CLOSE);
    }
    let body_bytes = Bytes::from(rendered.into_bytes());
    Ok(Response::builder()
        .status(200)
        .header("content-type", asset.kind.mime())
        .header("content-length", body_bytes.len())
        .header(
            "content-security-policy",
            asset.policy.content_security_policy(origin)?,
        )
        .header("referrer-policy", asset.policy.referrer_policy())
        .header("x-content-type-options", "nosniff")
        .body(full(body_bytes))
        .expect("constant authenticated root headers"))
}
fn reply(message: ApiMessage) -> Response<Body> {
    let length = message.json.len()
        + message
            .binary
            .as_ref()
            .map_or(0, |binary| 16 + binary.len());
    let (body, mime) = if let Some(binary) = message.binary {
        let mut prefix = [0; 16];
        prefix[..8].copy_from_slice(&(message.json.len() as u64).to_be_bytes());
        prefix[8..].copy_from_slice(&(binary.len() as u64).to_be_bytes());
        let chunks = [
            Bytes::copy_from_slice(&prefix),
            message.json.into_bytes(),
            binary.into_bytes(),
        ];
        (
            StreamBody::new(futures_util::stream::iter(
                chunks.map(|bytes| Ok::<_, io::Error>(Frame::data(bytes))),
            ))
            .boxed_unsync(),
            "application/vnd.rsi.binary",
        )
    } else {
        (full(message.json.into_bytes()), "application/json")
    };
    let mut response = Response::new(body);
    response
        .headers_mut()
        .insert("content-type", http::HeaderValue::from_static(mime));
    response
        .headers_mut()
        .insert("content-length", http::HeaderValue::from(length));
    response
}

pub(crate) fn failure(error: ApiError) -> Response<Body> {
    let status = match &error {
        ApiError::UnknownOperation | ApiError::Unavailable => StatusCode::NOT_FOUND,
        ApiError::OperationRetiring
        | ApiError::ProtocolMismatch
        | ApiError::CallShapeMismatch
        | ApiError::EpochStale
        | ApiError::ShuttingDown => StatusCode::CONFLICT,
        ApiError::OutcomeUnknown | ApiError::Backend(_) => StatusCode::INTERNAL_SERVER_ERROR,
        ApiError::Unauthorized => StatusCode::UNAUTHORIZED,
        ApiError::Capacity => StatusCode::TOO_MANY_REQUESTS,
        ApiError::Invalid(_) => StatusCode::BAD_REQUEST,
        ApiError::Domain(_) => StatusCode::UNPROCESSABLE_ENTITY,
    };
    let (bytes, mime) = match error {
        ApiError::Domain(bytes) => (bytes.into_bytes(), "application/vnd.rsi.domain-error+json"),
        error => (crate::error::json(&error), "application/json"),
    };
    let length = bytes.len();
    let mut response = Response::new(full(bytes));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert("content-type", http::HeaderValue::from_static(mime));
    response
        .headers_mut()
        .insert("content-length", http::HeaderValue::from(length));
    response
}

#[cfg(test)]
mod bootstrap_tests {
    use super::*;
    #[derive(Debug)]
    struct Unavailable;
    impl DeviceAuthentication for Unavailable {
        fn authenticate(
            &self,
            _: &rsi_credentials_protocol::SecretValue,
        ) -> Result<rsi_api_protocol::AuthenticatedDevice> {
            Err(ApiError::Unauthorized)
        }
    }
    impl crate::BrowserBootstrap for Unavailable {
        fn redeem(
            &self,
            _: &rsi_credentials_protocol::SecretValue,
        ) -> Result<rsi_credentials_protocol::SecretValue> {
            Err(ApiError::Unauthorized)
        }
    }
    #[tokio::test]
    async fn bootstrap_rejects_nonloopback_and_tls_independently() {
        for (loopback, tls) in [(true, false), (false, false), (true, true), (false, true)] {
            let execution = Execution::native(tokio::runtime::Handle::current());
            let registry = Arc::new(rsi_api::ApiRegistry::new(execution.clone()));
            let listener = TcpListener::bind(if loopback { "127.0.0.1:0" } else { "0.0.0.0:0" })
                .await
                .unwrap();
            let tls = if tls {
                let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../fixtures/rsi-api/tls");
                Some(
                    crate::tls::acceptor(&crate::TlsFiles {
                        certificate: directory.join("server-cert.pem"),
                        key: directory.join("server-key.pem"),
                    })
                    .await
                    .unwrap(),
                )
            } else {
                None
            };
            let permitted = loopback && tls.is_none();
            // Isolate this guard from HttpConfig's independent rejection of nonloopback HTTP.
            let server = HttpServer::new(
                execution,
                listener,
                Policy::new("127.0.0.1", tls.is_some()),
                tls,
                HttpServices {
                    dispatch: registry.clone(),
                    authentication: Arc::new(Unavailable),
                    endpoint: EndpointId::from_bytes([1; 16]),
                    epoch: HostEpoch::from_bytes([2; 16]),
                },
            );
            let result = server.with_browser_bootstrap(Arc::new(Unavailable));
            if permitted {
                assert!(result.is_ok());
            } else {
                assert!(
                    matches!(result, Err(ApiError::Invalid(ref message)) if message == "browser bootstrap requires loopback HTTP")
                );
            }
            drop(result);
            registry.close().await;
        }
    }
}
