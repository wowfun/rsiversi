//! Authenticated streaming routes belonging to an application process or in-process handler.
use crate::server::{Body, State};
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt as _;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper_util::rt::TokioIo;
use rsi_api_protocol::{ApiError, AuthenticatedDevice, CallOrigin, Result};
use rsi_credentials_protocol::SecretValue;
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

mod client;

const MAX_BODY: usize = 64 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

/// Boxed HTTP response body returned by an [`ApplicationHandler`].
pub type ApplicationBody = Body;

/// Constructs an empty [`ApplicationBody`].
#[must_use]
pub fn application_body_empty() -> ApplicationBody {
    crate::server::full(Bytes::new())
}

/// Constructs a finite [`ApplicationBody`] backed by `bytes`.
#[must_use]
pub fn application_body_bytes(bytes: Bytes) -> ApplicationBody {
    crate::server::full(bytes)
}

/// Constructs a streaming [`ApplicationBody`] from an async chunk stream.
pub fn application_body_stream<S>(stream: S) -> ApplicationBody
where
    S: futures_util::Stream<Item = io::Result<Bytes>> + Send + 'static,
{
    StreamBody::new(stream.map(|item| item.map(Frame::data))).boxed_unsync()
}

/// Native HTTP prefixes reserved exclusively for RSIversi; plugin hosts cannot shadow or mount under them.
pub const RESERVED_NATIVE_PREFIXES: &[&str] = &[
    "/api",
    "/document",
    "/plugins-http",
    "/auth",
    "/health",
    "/modules",
    "/assets",
];

/// Validates an operator-admitted extra authenticated prefix against path grammar and [`RESERVED_NATIVE_PREFIXES`].
pub fn validate_authenticated_prefix(prefix: &str) -> Result<()> {
    if !valid_prefix(prefix) {
        return Err(ApiError::Invalid(format!(
            "invalid authenticated plugin prefix `{prefix}`"
        )));
    }
    if prefix == "/" {
        return Err(ApiError::Invalid(
            "authenticated plugin prefix cannot shadow reserved native prefix `/`".into(),
        ));
    }
    for reserved in RESERVED_NATIVE_PREFIXES {
        if prefix == *reserved
            || prefix
                .strip_prefix(reserved)
                .is_some_and(|rest| rest.starts_with('/'))
            || reserved
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return Err(ApiError::Invalid(format!(
                "authenticated plugin prefix `{prefix}` conflicts with reserved native prefix `{reserved}`"
            )));
        }
    }
    Ok(())
}

/// Verified caller identity bound atomically at HTTP/WS ingress (never synthesized for anonymous webhooks).
#[derive(Clone, Debug)]
pub enum VerifiedCaller {
    /// Unauthenticated external caller admitted exclusively for a bound public webhook route.
    Anonymous,
    /// Authenticated browser or device caller.
    Authenticated {
        /// Revocable device credential.
        device: AuthenticatedDevice,
        /// Shared browser-owner domain principal.
        domain_principal: rsi_api_protocol::DeviceId,
        /// True when `device.id` matches the configured browser owner.
        is_owner: bool,
    },
}

impl VerifiedCaller {
    /// True only for an authenticated browser/device owner (never true for `Anonymous`).
    #[must_use]
    pub const fn is_owner(&self) -> bool {
        matches!(self, Self::Authenticated { is_owner: true, .. })
    }

    /// Returns the authenticated device credential if present (`None` for `Anonymous`).
    #[must_use]
    pub const fn authenticated_device(&self) -> Option<&AuthenticatedDevice> {
        match self {
            Self::Anonymous => None,
            Self::Authenticated { device, .. } => Some(device),
        }
    }

    /// Returns a revocation token cancelled if the authenticated caller is revoked (never-cancelled for `Anonymous`).
    #[must_use]
    pub fn revoked_token(&self) -> CancellationToken {
        match self {
            Self::Anonymous => CancellationToken::new(),
            Self::Authenticated { device, .. } => device.revoked.clone(),
        }
    }
}

/// Opaque immutable route/generation binding resolved once at ingress and carried through dispatch.
pub type BoundApplicationRoute = Arc<dyn std::any::Any + Send + Sync>;

/// Admitted request metadata supplied to an in-process [`ApplicationHandler`].
#[derive(Clone, Debug)]
pub struct ApplicationRequestContext {
    /// Opaque 64-character lowercase hex request handle registered on [`ApplicationUpstream`] (empty for `Anonymous`).
    pub request_id: String,
    /// Verified caller identity bound at HTTP/WS entry.
    pub caller: VerifiedCaller,
    /// Canonical public origin configured on the listener, if remote TCP.
    pub public_origin: Option<Arc<crate::AssetOrigin>>,
    /// Accepted TCP socket peer address, if remote TCP.
    pub peer: Option<SocketAddr>,
    /// Cancelled when the owning application generation retires.
    pub retired: CancellationToken,
    /// Runtime execution handle for bounded background tasks.
    pub execution: rsi_meta::Execution,
    /// Immutable route binding returned once at entry by [`ApplicationHandler::bind_public_route`]
    /// or [`ApplicationHandler::bind_authenticated_route`].
    pub bound_route: Option<BoundApplicationRoute>,
}

impl ApplicationRequestContext {
    /// True only when the verified caller is the authenticated Host owner.
    #[must_use]
    pub const fn is_owner(&self) -> bool {
        self.caller.is_owner()
    }
}

/// Bounded incoming HTTP request body passed to [`ApplicationHandler::handle_http`].
pub struct ApplicationRequestBody {
    body: Limited<Incoming>,
    retired: CancellationToken,
    revoked: CancellationToken,
}

impl std::fmt::Debug for ApplicationRequestBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplicationRequestBody")
            .finish_non_exhaustive()
    }
}

impl ApplicationRequestBody {
    /// Reads the next body data chunk, cancelling on device revocation or generation retirement.
    pub async fn next_chunk(&mut self) -> Result<Option<Bytes>> {
        loop {
            let frame = tokio::select! {
                biased;
                () = self.retired.cancelled() => return Err(ApiError::ShuttingDown),
                () = self.revoked.cancelled() => return Err(ApiError::Unauthorized),
                frame = self.body.frame() => frame,
            };
            let Some(frame) = frame else {
                return Ok(None);
            };
            let frame =
                frame.map_err(|_| ApiError::Invalid("invalid application request body".into()))?;
            if let Ok(data) = frame.into_data()
                && !data.is_empty()
            {
                return Ok(Some(data));
            }
        }
    }

    /// Collects the full request body up to `max_bytes`.
    pub async fn collect_bytes(mut self, max_bytes: usize) -> Result<Bytes> {
        let ceiling = max_bytes.min(MAX_BODY);
        let mut out = BytesMut::new();
        while let Some(chunk) = self.next_chunk().await? {
            if out.len().saturating_add(chunk.len()) > ceiling {
                return Err(ApiError::Capacity);
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out.freeze())
    }
}

/// Upgraded server-side WebSocket stream passed to [`ApplicationHandler::handle_websocket`].
pub struct ApplicationWebSocket(
    tokio_tungstenite::WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>,
);

impl std::fmt::Debug for ApplicationWebSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplicationWebSocket")
            .finish_non_exhaustive()
    }
}

impl futures_util::Stream for ApplicationWebSocket {
    type Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.0).poll_next(cx)
    }
}

impl futures_util::Sink<Message> for ApplicationWebSocket {
    type Error = tokio_tungstenite::tungstenite::Error;

    fn poll_ready(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), Self::Error>> {
        Pin::new(&mut self.0).poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, item: Message) -> std::result::Result<(), Self::Error> {
        Pin::new(&mut self.0).start_send(item)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), Self::Error>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_close(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), Self::Error>> {
        Pin::new(&mut self.0).poll_close(cx)
    }
}

/// In-process handler for authenticated application HTTP routes and WebSocket upgrades.
#[async_trait::async_trait]
pub trait ApplicationHandler: std::fmt::Debug + Send + Sync + 'static {
    /// Returns true if this handler dynamically owns an operator-admitted non-reserved authenticated prefix for `path`.
    fn owns_authenticated_prefix(&self, _path: &str) -> bool {
        false
    }

    /// Atomically resolves and binds an unauthenticated public route ONCE at ingress before body collection.
    fn bind_public_route(
        &self,
        _method: &Method,
        _path: &str,
    ) -> Option<BoundApplicationRoute> {
        None
    }

    /// Atomically resolves and binds an authenticated HTTP/WS route ONCE at ingress before body collection or upgrade.
    fn bind_authenticated_route(
        &self,
        _caller: &VerifiedCaller,
        _method: &Method,
        _path: &str,
        _upgrade: bool,
    ) -> Result<Option<BoundApplicationRoute>> {
        Ok(None)
    }

    /// Handles a non-upgrade HTTP request under the admitted application slot.
    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>>;

    /// Validates a WebSocket upgrade request before sending `101 Switching Protocols`.
    fn prepare_websocket(
        &self,
        _context: &ApplicationRequestContext,
        _parts: &http::request::Parts,
    ) -> Result<HeaderMap> {
        Err(ApiError::Invalid(
            "unsupported application WebSocket route".into(),
        ))
    }

    /// Runs an upgraded WebSocket session until completion, revocation, or retirement.
    async fn handle_websocket(
        &self,
        _context: ApplicationRequestContext,
        _parts: http::request::Parts,
        _socket: ApplicationWebSocket,
    ) {
    }
}

#[derive(Clone, Debug)]
enum EndpointTarget {
    Loopback(SocketAddr),
    InProcess(Arc<dyn ApplicationHandler>),
}

/// Resident listeners select one concrete process per incoming request.
#[derive(Debug)]
pub struct ApplicationRoutes(std::sync::Mutex<Arc<ApplicationUpstream>>);

impl ApplicationRoutes {
    /// Starts with the selected process, which may still be preparing.
    pub fn new(process: Arc<ApplicationUpstream>) -> Self {
        Self(std::sync::Mutex::new(process))
    }

    pub(crate) fn current(&self) -> Arc<ApplicationUpstream> {
        rsi_counters::observe!(Locking);
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Replaces the process and retires its outstanding request handles.
    pub fn replace(&self, next: Arc<ApplicationUpstream>) {
        rsi_counters::observe!(Locking);
        let mut current = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        current.retired.cancel();
        let previous = std::mem::replace(&mut *current, next);
        drop(current);
        previous.retire();
    }

    /// Retires the current process at shutdown; later requests fail closed.
    pub fn retire(&self) {
        self.current().retire();
    }
}
/// Cache policy admitted by the application forwarder.
#[derive(Clone)]
pub(super) struct ApplicationCache(pub HeaderValue);

fn code_cache(headers: &HeaderMap, status: StatusCode) -> Option<ApplicationCache> {
    let mime = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim);
    let code = matches!(
        mime,
        Some("text/javascript" | "application/javascript" | "text/css")
    );
    if !(status == StatusCode::OK && code || status == StatusCode::NOT_MODIFIED) {
        return None;
    }
    let mut directives = Vec::new();
    for value in headers.get_all("cache-control") {
        let value = value.to_str().ok()?;
        if value.contains('"') {
            return None;
        }
        directives.extend(value.split(',').map(str::trim));
    }
    if directives
        .iter()
        .any(|d| d.eq_ignore_ascii_case("no-store"))
    {
        return None;
    }
    if headers.contains_key("etag")
        && directives
            .iter()
            .any(|d| d.eq_ignore_ascii_case("no-cache"))
    {
        return Some(ApplicationCache(HeaderValue::from_static(
            "private, no-cache",
        )));
    }
    if !code {
        return None;
    }
    if !["public", "immutable"]
        .iter()
        .all(|required| directives.iter().any(|d| d.eq_ignore_ascii_case(required)))
    {
        return None;
    }
    directives.retain(|d| !d.eq_ignore_ascii_case("public"));
    directives.push("private");
    Some(ApplicationCache(directives.join(", ").parse().ok()?))
}

/// Private process listener or in-process handler with explicitly assigned, disjoint route prefixes.
/// For loopback listeners, the secret authenticates the native forwarder to the application's listener.
/// The owner must cancel `retired` before releasing the process or its leases.
#[derive(Debug)]
pub struct ApplicationUpstream {
    endpoint: tokio::sync::watch::Sender<Option<(EndpointTarget, Vec<String>)>>,
    secret: Option<SecretValue>,
    prefixes: Vec<String>,
    retired: CancellationToken,
    slots: Arc<Semaphore>,
    active_http: Arc<std::sync::atomic::AtomicUsize>,
    requests: Requests,
    client: client::DeviceClient,
}
type Requests = Arc<std::sync::Mutex<std::collections::BTreeMap<String, AppRequest>>>;
#[derive(Debug)]
struct AppRequest {
    device: AuthenticatedDevice,
    domain_id: Option<rsi_api_protocol::DeviceId>,
    resources: std::collections::BTreeMap<String, RequestResource>,
}
trait ResourceValue: std::fmt::Debug + Send + Sync + std::any::Any {}
impl<T: std::fmt::Debug + Send + Sync + 'static> ResourceValue for T {}
#[derive(Debug)]
struct RequestResource {
    value: Arc<dyn ResourceValue>,
    retired: CancellationToken,
}
impl Drop for RequestResource {
    fn drop(&mut self) {
        self.retired.cancel();
    }
}
/// An explicit device callback lifetime owned by native application composition.
/// Its opaque identity is invalid after this guard or the upstream retires.
pub struct ApplicationCallback {
    id: String,
    requests: Requests,
    active_http: Option<Arc<std::sync::atomic::AtomicUsize>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl std::fmt::Debug for ApplicationCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplicationCallback")
            .finish_non_exhaustive()
    }
}
impl ApplicationCallback {
    /// Opaque callback identity for the selected application process.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}
impl Drop for ApplicationCallback {
    fn drop(&mut self) {
        if let Some(counter) = &self.active_http {
            counter.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        }
        rsi_counters::observe!(Locking);
        self.requests
            .lock()
            .expect("application requests")
            .remove(&self.id);
    }
}

impl ApplicationUpstream {
    /// Returns the number of currently active non-upgrade HTTP requests on this upstream.
    #[must_use]
    pub fn active_http_requests(&self) -> usize {
        self.active_http.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether this process completed its route handshake.
    #[must_use]
    pub fn published(&self) -> bool {
        self.endpoint.borrow().is_some()
    }

    /// Withdraws this process's sockets, callbacks and their retained resources.
    pub fn retire(&self) {
        self.retired.cancel();
        let resources = std::mem::take(
            &mut *rsi_counters::observe!(Locking, self.requests.lock())
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        drop(resources);
    }
    /// Binds prefix ownership to a concrete loopback endpoint for one lifetime.
    pub fn new(
        address: SocketAddr,
        secret: SecretValue,
        prefixes: Vec<String>,
        retired: CancellationToken,
    ) -> Result<Self> {
        let upstream = Self::preparing(secret, Vec::new(), retired)?;
        upstream.publish(address, prefixes)?;
        Ok(upstream)
    }
    /// Binds prefix ownership directly to an in-process handler with zero loopback hop.
    pub fn in_process(
        handler: Arc<dyn ApplicationHandler>,
        prefixes: Vec<String>,
        retired: CancellationToken,
    ) -> Result<Self> {
        let upstream = Self::preparing_in_process(Vec::new(), retired)?;
        upstream.publish_in_process(handler, prefixes)?;
        Ok(upstream)
    }
    /// Allows declared application requests to wait while an in-process handler prepares.
    pub fn preparing_in_process(prefixes: Vec<String>, retired: CancellationToken) -> Result<Self> {
        if rsi_counters::observe!(Budgets, prefixes.len() > 64)
            || prefixes.iter().any(|p| !valid_prefix(p))
        {
            return Err(ApiError::Invalid(
                "invalid in-process application routes".into(),
            ));
        }
        Ok(Self {
            endpoint: tokio::sync::watch::channel(None).0,
            secret: None,
            prefixes,
            retired,
            slots: Arc::new(Semaphore::new(32)),
            active_http: Arc::default(),
            requests: Arc::default(),
            client: client::DeviceClient::default(),
        })
    }
    /// Allows declared application requests to wait while immutable packages prepare.
    pub fn preparing(
        secret: SecretValue,
        prefixes: Vec<String>,
        retired: CancellationToken,
    ) -> Result<Self> {
        if secret.expose_secret().len() != 64
            || !secret
                .expose_secret()
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
            || rsi_counters::observe!(Budgets, prefixes.len() > 64)
            || prefixes.iter().any(|p| !valid_prefix(p))
        {
            return Err(ApiError::Invalid(
                "invalid private application listener".into(),
            ));
        }
        Ok(Self {
            endpoint: tokio::sync::watch::channel(None).0,
            secret: Some(secret),
            prefixes,
            retired,
            slots: Arc::new(Semaphore::new(32)),
            active_http: Arc::default(),
            requests: Arc::default(),
            client: client::DeviceClient::default(),
        })
    }
    /// Resolves a live native request handle for an application callback.
    pub fn caller(&self, id: &str) -> Result<CallOrigin> {
        self.request_origin(id, false)
    }
    /// Resolves the actual credential behind an admitted application request.
    pub fn credential(&self, id: &str) -> Result<CallOrigin> {
        self.request_origin(id, true)
    }
    fn request_origin(&self, id: &str, credential: bool) -> Result<CallOrigin> {
        if id.len() != 64 || self.retired.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        rsi_counters::observe!(Locking);
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .filter(|request| !request.device.revoked.is_cancelled())
            .map(|request| {
                let mut device = request.device.clone();
                if !credential && let Some(id) = &request.domain_id {
                    device.id = id.clone();
                }
                device
            })
            .map(CallOrigin::Device)
            .ok_or(ApiError::Unauthorized)
    }
    /// Holds a process-local resource until explicit release or physical request retirement.
    ///
    /// # Errors
    /// Returns an error for a retired request, a reused key, or a full request.
    pub fn retain_resource<T: std::fmt::Debug + Send + Sync + 'static>(
        &self,
        id: &str,
        key: String,
        resource: Arc<T>,
    ) -> Result<()> {
        if key.is_empty() || rsi_counters::observe!(Budgets, key.len() > 256) {
            return Err(ApiError::Invalid("application resource key".into()));
        }
        rsi_counters::observe!(Locking);
        let mut requests = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let request = requests
            .get_mut(id)
            .filter(|r| !r.device.revoked.is_cancelled() && !self.retired.is_cancelled())
            .ok_or(ApiError::Unauthorized)?;
        if rsi_counters::observe!(Budgets, request.resources.len() >= 64)
            || request.resources.contains_key(&key)
        {
            return Err(ApiError::Capacity);
        }
        request.resources.insert(
            key,
            RequestResource {
                value: resource,
                retired: request.device.revoked.child_token(),
            },
        );
        Ok(())
    }
    /// Borrows a typed shared resource while the originating device and request remain live.
    ///
    /// # Errors
    /// Returns an error for a retired request, an absent key or a mismatched resource type.
    pub fn shared_resource<T: std::fmt::Debug + Send + Sync + 'static>(
        &self,
        id: &str,
        key: &str,
    ) -> Result<(Arc<T>, CancellationToken)> {
        rsi_counters::observe!(Locking);
        let requests = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let request = requests
            .get(id)
            .filter(|request| {
                !request.device.revoked.is_cancelled() && !self.retired.is_cancelled()
            })
            .ok_or(ApiError::Unauthorized)?;
        let held = request.resources.get(key).ok_or(ApiError::Unavailable)?;
        let erased: Arc<dyn std::any::Any + Send + Sync> = held.value.clone();
        Ok((
            erased.downcast::<T>().map_err(|_| ApiError::Unavailable)?,
            held.retired.clone(),
        ))
    }
    /// Idempotently releases only a resource held by this exact request.
    pub fn release_resource(&self, id: &str, key: &str) {
        rsi_counters::observe!(Locking);
        let resource = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(id)
            .and_then(|r| r.resources.remove(key));
        drop(resource);
    }
    /// Retains an explicitly supplied device principal until the returned guard retires.
    /// The caller owns the principal and its cancellation policy; this grants no local authority.
    pub fn open_callback(&self, device: &AuthenticatedDevice) -> Result<ApplicationCallback> {
        self.open_browser_callback(device, None, false)
    }
    /// Retains a browser device and optional shared domain principal; with
    /// `count_http`, the callback counts toward [`Self::active_http_requests`].
    pub fn open_browser_callback(
        &self,
        device: &AuthenticatedDevice,
        domain_id: Option<rsi_api_protocol::DeviceId>,
        count_http: bool,
    ) -> Result<ApplicationCallback> {
        if device.revoked.is_cancelled() || self.retired.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|_| ApiError::Unavailable)?;
        let id = hex::encode(random);
        rsi_counters::observe!(Locking);
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id.clone(),
                AppRequest {
                    device: device.clone(),
                    domain_id,
                    resources: std::collections::BTreeMap::new(),
                },
            );
        let active_http = count_http.then(|| {
            self.active_http
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            self.active_http.clone()
        });
        Ok(ApplicationCallback {
            id,
            requests: self.requests.clone(),
            active_http,
            _permit: permit,
        })
    }
    /// Publishes the actual private endpoint once the application is listening.
    pub fn publish(&self, address: SocketAddr, prefixes: Vec<String>) -> Result<()> {
        if self.secret.is_none()
            || !address.ip().is_loopback()
            || address.port() == 0
            || !self.valid_published_prefixes(&prefixes)
        {
            return Err(ApiError::Invalid("invalid application routes".into()));
        }
        self.publish_target(EndpointTarget::Loopback(address), prefixes)
    }
    /// Publishes an in-process handler for the declared route prefixes.
    pub fn publish_in_process(
        &self,
        handler: Arc<dyn ApplicationHandler>,
        prefixes: Vec<String>,
    ) -> Result<()> {
        if !self.valid_published_prefixes(&prefixes) {
            return Err(ApiError::Invalid("invalid application routes".into()));
        }
        self.publish_target(EndpointTarget::InProcess(handler), prefixes)
    }
    fn valid_published_prefixes(&self, prefixes: &[String]) -> bool {
        !prefixes.is_empty()
            && rsi_counters::observe!(Budgets, prefixes.len() <= 64)
            && prefixes.iter().all(|p| valid_prefix(p))
            && self.prefixes.iter().all(|p| prefixes.contains(p))
    }
    fn publish_target(&self, target: EndpointTarget, prefixes: Vec<String>) -> Result<()> {
        if !self.endpoint.send_if_modified(|endpoint| {
            if endpoint.is_some() {
                return false;
            }
            *endpoint = Some((target, prefixes));
            true
        }) {
            return Err(ApiError::Invalid(
                "application endpoint already published".into(),
            ));
        }
        Ok(())
    }
    pub(super) fn owns(&self, path: &str) -> bool {
        if let Some(version) = path.strip_prefix("/api/v")
            && version
                .split('/')
                .next()
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        let published = self.endpoint.borrow();
        let prefixes = published.as_ref().map_or(&self.prefixes, |(_, p)| p);
        if prefixes.iter().any(|p| {
            path == p
                || path
                    .strip_prefix(p)
                    .is_some_and(|tail| tail.starts_with('/'))
        }) {
            return true;
        }
        if let Some((EndpointTarget::InProcess(handler), _)) = published.as_ref() {
            let hits_reserved = RESERVED_NATIVE_PREFIXES.iter().any(|reserved| {
                if *reserved == "/" {
                    path == "/"
                } else {
                    path == *reserved
                        || path
                            .strip_prefix(reserved)
                            .is_some_and(|tail| tail.starts_with('/'))
                }
            });
            if !hits_reserved && handler.owns_authenticated_prefix(path) {
                return true;
            }
        }
        false
    }
    fn sanitize_headers(headers: &mut HeaderMap) {
        headers.remove("cookie");
        headers.remove("authorization");
        let internal: Vec<_> = headers
            .keys()
            .filter(|name| {
                name.as_str().starts_with("x-rsi-")
                    || name.as_str().starts_with("x-forwarded-")
                    || name.as_str() == "forwarded"
            })
            .cloned()
            .collect();
        for name in internal {
            headers.remove(name);
        }
    }
    fn prepare_request(
        &self,
        parts: &mut http::request::Parts,
        state: &State,
        upgrade: bool,
        peer: Option<SocketAddr>,
    ) -> Result<()> {
        parts.version = http::Version::HTTP_11;
        strip_hop_headers(&mut parts.headers)?;
        Self::sanitize_headers(&mut parts.headers);
        let secret = self.secret.as_ref().ok_or(ApiError::Unavailable)?;
        parts.headers.insert(
            "x-rsi-upstream-key",
            secret
                .expose_secret()
                .parse()
                .map_err(|_| ApiError::Unavailable)?,
        );
        if let crate::access::Access::Remote { policy, .. } = &state.access {
            parts.headers.insert(
                "x-rsi-upstream-origin",
                policy
                    .origin
                    .as_str()
                    .parse()
                    .map_err(|_| ApiError::Unavailable)?,
            );
            let peer = peer.ok_or(ApiError::Unavailable)?;
            parts.headers.insert(
                "x-rsi-upstream-peer",
                peer.to_string()
                    .parse()
                    .map_err(|_| ApiError::Unavailable)?,
            );
            parts.headers.insert(
                "host",
                policy
                    .authority
                    .parse()
                    .map_err(|_| ApiError::Unavailable)?,
            );
        }
        if upgrade {
            parts
                .headers
                .insert("connection", HeaderValue::from_static("upgrade"));
            parts
                .headers
                .insert("upgrade", HeaderValue::from_static("websocket"));
        }
        Ok(())
    }
    #[allow(clippy::too_many_lines)]
    pub(super) async fn forward(
        &self,
        state: &State,
        incoming: Request<Incoming>,
        delivery: &crate::delivery::Delivery,
        peer: Option<SocketAddr>,
    ) -> Result<Response<Body>> {
        if self.retired.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        let upgrade = incoming.headers().contains_key("upgrade");
        if upgrade
            && (incoming.method() != Method::GET
                || rsi_counters::observe!(
                    Verification,
                    incoming.version() != http::Version::HTTP_11
                )
                || crate::policy::one(incoming.headers(), "upgrade")?
                    .is_none_or(|v| !v.eq_ignore_ascii_case("websocket")))
        {
            return Err(ApiError::Unauthorized);
        }
        let safe_read = !upgrade && matches!(*incoming.method(), Method::GET | Method::HEAD);
        let published = self
            .endpoint
            .borrow()
            .as_ref()
            .map(|(target, _)| target.clone());
        let published = match published {
            Some(EndpointTarget::InProcess(handler)) if !upgrade => {
                if let Some(bound_route) =
                    handler.bind_public_route(incoming.method(), incoming.uri().path())
                {
                    if self.retired.is_cancelled() {
                        return Err(ApiError::ShuttingDown);
                    }
                    let permit = self
                        .slots
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| ApiError::Capacity)?;
                    self.active_http
                        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                    let slot = Arc::new(ApplicationCallback {
                        id: String::new(),
                        requests: self.requests.clone(),
                        active_http: Some(self.active_http.clone()),
                        _permit: permit,
                    });
                    delivery.admit(rsi_api_protocol::ApiAdmission::new(slot.clone()));
                    return self
                        .forward_in_process(
                            state,
                            incoming,
                            peer,
                            false,
                            safe_read,
                            VerifiedCaller::Anonymous,
                            Some(bound_route),
                            slot,
                            handler,
                        )
                        .await;
                }
                Some(EndpointTarget::InProcess(handler))
            }
            target => target,
        };
        let device = state
            .access
            .application_device(incoming.headers(), safe_read, upgrade)?;
        let principal = state.browser_principal().await?;
        let is_owner = state.browser_owner.is_some() && device.id == principal;
        let slot =
            Arc::new(self.open_browser_callback(&device, Some(principal.clone()), !upgrade)?);
        delivery.admit(rsi_api_protocol::ApiAdmission::new(slot.clone()));
        if self.retired.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        if device.revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        let target = if let Some(target) = published {
            target
        } else {
            let mut endpoint = self.endpoint.subscribe();
            tokio::select! {
                biased;
                () = self.retired.cancelled() => return Err(ApiError::ShuttingDown),
                () = device.revoked.cancelled() => return Err(ApiError::Unauthorized),
                ready = endpoint.wait_for(Option::is_some) => {
                    ready.map_err(|_| ApiError::Unavailable)?
                        .as_ref().ok_or(ApiError::Unavailable)?.0.clone()
                }
            }
        };
        match target {
            EndpointTarget::InProcess(handler) => {
                let caller = VerifiedCaller::Authenticated {
                    device,
                    domain_principal: principal,
                    is_owner,
                };
                let bound_route = handler.bind_authenticated_route(
                    &caller,
                    incoming.method(),
                    incoming.uri().path(),
                    upgrade,
                )?;
                self.forward_in_process(
                    state,
                    incoming,
                    peer,
                    upgrade,
                    safe_read,
                    caller,
                    bound_route,
                    slot,
                    handler,
                )
                .await
            }
            EndpointTarget::Loopback(address) => {
                self.forward_loopback(
                    state, incoming, peer, upgrade, safe_read, device, is_owner, slot, address,
                )
                .await
            }
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    async fn forward_in_process(
        &self,
        state: &State,
        mut incoming: Request<Incoming>,
        peer: Option<SocketAddr>,
        upgrade: bool,
        safe_read: bool,
        caller: VerifiedCaller,
        bound_route: Option<BoundApplicationRoute>,
        slot: Arc<ApplicationCallback>,
        handler: Arc<dyn ApplicationHandler>,
    ) -> Result<Response<Body>> {
        let public_origin = match &state.access {
            crate::access::Access::Remote { policy, .. } => Some(policy.origin.clone()),
            #[cfg(any(unix, windows))]
            crate::access::Access::Local(_) => None,
        };
        let revoked = caller.revoked_token();
        let context = ApplicationRequestContext {
            request_id: slot.id.clone(),
            caller,
            public_origin,
            peer,
            retired: self.retired.clone(),
            execution: state.execution.clone(),
            bound_route,
        };
        if upgrade {
            for header in [
                "upgrade",
                "connection",
                "sec-websocket-key",
                "sec-websocket-version",
            ] {
                crate::policy::one(incoming.headers(), header)?;
            }
            let mut response =
                tokio_tungstenite::tungstenite::handshake::server::create_response_with_body(
                    &incoming,
                    application_body_empty,
                )
                .map_err(|_| ApiError::Invalid("invalid application WebSocket handshake".into()))?;
            let client_upgrade = hyper::upgrade::on(&mut incoming);
            let (mut parts, _) = incoming.into_parts();
            strip_hop_headers(&mut parts.headers)?;
            Self::sanitize_headers(&mut parts.headers);
            let extra = handler.prepare_websocket(&context, &parts)?;
            for (name, value) in &extra {
                response.headers_mut().insert(name, value.clone());
            }
            prepare_response(&mut response, false)?;
            response
                .headers_mut()
                .insert("connection", HeaderValue::from_static("upgrade"));
            response
                .headers_mut()
                .insert("upgrade", HeaderValue::from_static("websocket"));
            let retired = self.retired.clone();
            state.execution.spawn_detached(async move {
                let _slot = slot;
                tokio::select! {
                    biased;
                    () = retired.cancelled() => {},
                    () = revoked.cancelled() => {},
                    () = async {
                        if let Ok(upgraded) = client_upgrade.await {
                            let ws_config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                                .max_message_size(Some(MAX_BODY))
                                .max_frame_size(Some(16 * 1024 * 1024));
                            let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
                                TokioIo::new(upgraded),
                                tokio_tungstenite::tungstenite::protocol::Role::Server,
                                Some(ws_config),
                            )
                            .await;
                            handler.handle_websocket(context, parts, ApplicationWebSocket(ws)).await;
                        }
                    } => {}
                }
            });
            return Ok(response);
        }
        let (mut parts, body) = incoming.into_parts();
        strip_hop_headers(&mut parts.headers)?;
        Self::sanitize_headers(&mut parts.headers);
        let req_body = ApplicationRequestBody {
            body: Limited::new(body, MAX_BODY),
            retired: self.retired.clone(),
            revoked: revoked.clone(),
        };
        let mut response = tokio::select! {
            biased;
            () = self.retired.cancelled() => return Err(ApiError::ShuttingDown),
            () = revoked.cancelled() => return Err(ApiError::Unauthorized),
            reply = handler.handle_http(context, parts, req_body) => reply?,
        };
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            return Err(ApiError::Unavailable);
        }
        prepare_response(&mut response, safe_read)?;
        let retired = self.retired.clone();
        Ok(response.map(|mut body| {
            let stream = async_stream::stream! {
                let _slot = slot;
                loop {
                    let frame = tokio::select! {
                        biased;
                        () = retired.cancelled() => { yield Err(io::Error::other("application retired")); break; },
                        () = revoked.cancelled() => { yield Err(io::Error::other("device revoked")); break; },
                        frame = body.frame() => frame,
                    };
                    let Some(frame) = frame else { break };
                    yield frame;
                }
            };
            StreamBody::new(stream).boxed_unsync()
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_loopback(
        &self,
        state: &State,
        mut incoming: Request<Incoming>,
        peer: Option<SocketAddr>,
        upgrade: bool,
        safe_read: bool,
        device: AuthenticatedDevice,
        is_owner: bool,
        slot: Arc<ApplicationCallback>,
        address: SocketAddr,
    ) -> Result<Response<Body>> {
        let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut incoming));
        let (mut parts, body) = incoming.into_parts();
        self.prepare_request(&mut parts, state, upgrade, peer)?;
        if is_owner {
            parts
                .headers
                .insert("x-rsi-upstream-owner", HeaderValue::from_static("1"));
        }
        parts.headers.insert(
            "x-rsi-upstream-request",
            slot.id.parse().map_err(|_| ApiError::Unavailable)?,
        );
        parts.uri = http::Uri::builder()
            .scheme("http")
            .authority(address.to_string())
            .path_and_query(
                parts
                    .uri
                    .path_and_query()
                    .ok_or(ApiError::Unauthorized)?
                    .clone(),
            )
            .build()
            .map_err(|_| ApiError::Unauthorized)?;
        let client = self
            .client
            .for_device(&state.execution, &self.retired, &device);
        let request = Request::from_parts(parts, Limited::new(body, MAX_BODY));
        let mut response = tokio::select! {
            biased;
            ()=self.retired.cancelled()=>return Err(ApiError::ShuttingDown),
            ()=device.revoked.cancelled()=>return Err(ApiError::Unauthorized),
            reply=client.request(request)=>reply.map_err(|_|ApiError::Unavailable)?,
        };
        let switching = response.status() == StatusCode::SWITCHING_PROTOCOLS;
        if switching && !upgrade {
            return Err(ApiError::Unavailable);
        }
        prepare_response(&mut response, safe_read)?;
        if switching {
            let peer = hyper::upgrade::on(&mut response);
            let client = client_upgrade.ok_or(ApiError::Unauthorized)?;
            let retired = self.retired.clone();
            let revoked = device.revoked;
            state.execution.spawn_detached(async move {
                let _slot=slot;
                tokio::select! {
                    biased; ()=retired.cancelled()=>{}, ()=revoked.cancelled()=>{},
                    _=async {
                        let (a,b)=tokio::try_join!(client,peer)?;
                        let _=tokio::io::copy_bidirectional(&mut TokioIo::new(a),&mut TokioIo::new(b)).await;
                        Ok::<_,hyper::Error>(())
                    }=>{}
                }
            });
            response
                .headers_mut()
                .insert("connection", HeaderValue::from_static("upgrade"));
            response
                .headers_mut()
                .insert("upgrade", HeaderValue::from_static("websocket"));
            return Ok(response.map(|_| crate::server::full(Bytes::new())));
        }
        let retired = self.retired.clone();
        let revoked = device.revoked;
        Ok(response.map(|body| {
            let mut body=Limited::new(body,MAX_BODY);
            let stream=async_stream::stream!{
                let _slot=slot;
                loop {
                    let frame=tokio::select! {biased;
                        ()=retired.cancelled()=>{yield Err(io::Error::other("application retired"));break;},
                        ()=revoked.cancelled()=>{yield Err(io::Error::other("device revoked"));break;},
                        frame=body.frame()=>frame,
                    };
                    let Some(frame)=frame else {break};
                    yield frame.map_err(io::Error::other);
                }
            };
            StreamBody::new(stream).boxed_unsync()
        }))
    }
}

fn prepare_response<B>(response: &mut Response<B>, safe_read: bool) -> Result<()> {
    strip_hop_headers(response.headers_mut())?;
    response.headers_mut().remove("set-cookie");
    if safe_read && let Some(cache) = code_cache(response.headers(), response.status()) {
        response.extensions_mut().insert(cache);
    }
    Ok(())
}

fn valid_prefix(path: &str) -> bool {
    path.len() > 1
        && rsi_counters::observe!(Budgets, path.len() <= 128)
        && path.starts_with('/')
        && !path.ends_with('/')
        && !path.split('/').skip(1).any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn strip_hop_headers(headers: &mut HeaderMap) -> Result<()> {
    let mut nominated = Vec::new();
    for value in headers.get_all("connection") {
        for name in value
            .to_str()
            .map_err(|_| ApiError::Unauthorized)?
            .split(',')
        {
            let name = http::HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|_| ApiError::Unauthorized)?;
            if matches!(name.as_str(), "host" | "origin" | "sec-fetch-site") {
                return Err(ApiError::Unauthorized);
            }
            nominated.push(name);
        }
    }
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        "connection",
        "proxy-authorization",
        "proxy-authenticate",
        "keep-alive",
        "transfer-encoding",
        "upgrade",
        "te",
        "trailer",
    ] {
        headers.remove(name);
    }
    Ok(())
}
#[cfg(test)]
mod request_resource_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct Count(Arc<AtomicUsize>);
    impl Drop for Count {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn replacing_a_process_keeps_the_browser_and_retires_every_old_request() {
        let device = AuthenticatedDevice {
            id: rsi_api_protocol::DeviceId::generate().unwrap(),
            revoked: CancellationToken::new(),
        };
        let process = |key: &str| {
            Arc::new(
                ApplicationUpstream::preparing(
                    SecretValue::new(key.repeat(64)).unwrap(),
                    vec!["/api".into()],
                    CancellationToken::new(),
                )
                .unwrap(),
            )
        };
        let old = process("a");
        let routes = ApplicationRoutes::new(old.clone());
        let request = old.open_callback(&device).unwrap();
        old.retain_resource(&request.id, "wait".into(), Arc::new(8u64))
            .unwrap();
        let (_, retired) = old.shared_resource::<u64>(&request.id, "wait").unwrap();
        let next = process("b");
        routes.replace(next.clone());
        assert!(retired.is_cancelled());
        assert!(old.caller(&request.id).is_err());
        assert!(next.caller(&request.id).is_err());
        let fresh = routes.current().open_callback(&device).unwrap();
        assert!(next.caller(&fresh.id).is_ok());
    }

    #[test]
    fn a_physical_request_owns_only_its_resources_and_releases_them_on_retirement() {
        let upstream = ApplicationUpstream::new(
            ([127, 0, 0, 1], 8123).into(),
            SecretValue::new("a".repeat(64)).unwrap(),
            vec!["/api".into()],
            CancellationToken::new(),
        )
        .unwrap();
        let device = AuthenticatedDevice {
            id: rsi_api_protocol::DeviceId::generate().unwrap(),
            revoked: CancellationToken::new(),
        };
        let first = upstream.open_callback(&device).unwrap();
        let other = upstream.open_callback(&device).unwrap();
        upstream
            .retain_resource(&first.id, "observer".into(), Arc::new(17u64))
            .unwrap();
        let (observer, lifetime) = upstream
            .shared_resource::<u64>(&first.id, "observer")
            .unwrap();
        assert_eq!(*observer, 17);
        assert!(
            upstream
                .shared_resource::<String>(&first.id, "observer")
                .is_err()
        );
        assert!(
            upstream
                .shared_resource::<u64>(&other.id, "observer")
                .is_err()
        );
        upstream.release_resource(&first.id, "observer");
        assert!(lifetime.is_cancelled());
        let count = Arc::new(AtomicUsize::new(0));
        for key in ["one", "two"] {
            upstream
                .retain_resource(&first.id, key.into(), Arc::new(Count(count.clone())))
                .unwrap();
        }
        upstream.release_resource(&other.id, "one");
        assert_eq!(count.load(Ordering::SeqCst), 0);
        upstream.release_resource(&first.id, "one");
        upstream.release_resource(&first.id, "one");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        drop(first);
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn an_application_callback_outlives_browser_credentials_but_not_its_owner() {
        let upstream = ApplicationUpstream::preparing(
            SecretValue::new("a".repeat(64)).unwrap(),
            vec![],
            CancellationToken::new(),
        )
        .unwrap();
        let owner = AuthenticatedDevice {
            id: rsi_api_protocol::DeviceId::generate().unwrap(),
            revoked: CancellationToken::new(),
        };
        let browser = AuthenticatedDevice {
            id: owner.id.clone(),
            revoked: CancellationToken::new(),
        };
        let background = upstream.open_callback(&owner).unwrap();
        let request = upstream.open_callback(&browser).unwrap();
        let request_id = request.id().to_owned();
        upstream
            .retain_resource(background.id(), "observer".into(), Arc::new(17u64))
            .unwrap();
        let (observer, stopped) = upstream
            .shared_resource::<u64>(background.id(), "observer")
            .unwrap();
        assert_eq!(*observer, 17);
        browser.revoked.cancel();
        assert!(upstream.caller(&request_id).is_err());
        drop(request);
        assert!(matches!(upstream.caller(background.id()).unwrap(),
            CallOrigin::Device(device) if device.id == owner.id));
        assert!(!stopped.is_cancelled());
        owner.revoked.cancel();
        assert!(stopped.is_cancelled());
        assert!(upstream.caller(background.id()).is_err());
        assert!(upstream.open_callback(&owner).is_err());
        let id = background.id().to_owned();
        drop(background);
        assert!(upstream.shared_resource::<u64>(&id, "observer").is_err());
    }

    #[derive(Debug)]
    struct EchoHandler;

    #[async_trait::async_trait]
    impl ApplicationHandler for EchoHandler {
        async fn handle_http(
            &self,
            _context: ApplicationRequestContext,
            _parts: http::request::Parts,
            body: ApplicationRequestBody,
        ) -> Result<Response<ApplicationBody>> {
            let bytes = body.collect_bytes(1024).await?;
            Ok(Response::new(application_body_bytes(bytes)))
        }
    }

    #[test]
    fn in_process_upstream_publishes_and_swaps_cleanly_with_loopback_generation() {
        let device = AuthenticatedDevice {
            id: rsi_api_protocol::DeviceId::generate().unwrap(),
            revoked: CancellationToken::new(),
        };
        let in_proc = Arc::new(
            ApplicationUpstream::in_process(
                Arc::new(EchoHandler),
                vec!["/api".into(), "/document".into()],
                CancellationToken::new(),
            )
            .unwrap(),
        );
        assert!(in_proc.published());
        assert!(in_proc.owns("/api/session/list"));
        assert!(in_proc.owns("/document/"));
        assert!(!in_proc.owns("/api/v2/browser-bootstrap"));
        let routes = ApplicationRoutes::new(in_proc.clone());
        let cb = in_proc.open_callback(&device).unwrap();
        in_proc
            .retain_resource(cb.id(), "page".into(), Arc::new(42u64))
            .unwrap();
        let (_, token) = in_proc.shared_resource::<u64>(cb.id(), "page").unwrap();
        let sidecar = Arc::new(
            ApplicationUpstream::new(
                ([127, 0, 0, 1], 9123).into(),
                SecretValue::new("f".repeat(64)).unwrap(),
                vec!["/api".into(), "/document".into()],
                CancellationToken::new(),
            )
            .unwrap(),
        );
        routes.replace(sidecar.clone());
        assert!(token.is_cancelled());
        assert!(in_proc.caller(cb.id()).is_err());
        assert!(routes.current().open_callback(&device).is_ok());
    }
}
