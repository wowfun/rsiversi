//! Single-binding authenticated HTTP, admitted `PublicWebhook`, extra authenticated prefix,
//! and full-duplex WebSocket ingress (`PluginHttpIngress` + `HostReverseRouter`).

mod websocket;
pub use websocket::{PluginWsHub, WsServerCommand};

use crate::{
    drain::HostGeneration,
    principals::{
        AdmittedPublicRoute, IngressCapabilityHandle, RequestHandleTable, SubmitIngressTurnGrant,
    },
};
use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode};
use rsi_agent_session_protocol::{AgentPresetId, MessageId, SessionId};
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationWebSocket, BoundApplicationRoute, VerifiedCaller, application_body_bytes,
    validate_authenticated_prefix,
};
use rsi_api_protocol::{ApiError, CallShape, OperationCall, OperationKey, Result};
use rsi_credentials_protocol::{CredentialRef, CredentialsResolve};
use rsi_extension::{Error as ExtensionError, Handler};
use rsi_session_protocol::{
    IngressTurnSubmission, SessionInput, SessionTurnIngress, ValidatedSessionInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// Maximum concurrent `/plugins-http` HTTP requests per host generation.
pub const MAXIMUM_PLUGIN_HTTP_CONCURRENCY: usize = 16;
/// Maximum concurrent `/plugins-http` WebSocket upgrades per host generation.
pub const MAXIMUM_PLUGIN_WS_CONCURRENCY: usize = 8;
/// Maximum request body bytes for `OwnerOnly` and `AuthenticatedDevice` plugin routes (`8 MiB`).
pub const MAXIMUM_PLUGIN_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Maximum request body bytes for `PublicWebhook` routes (`1 MiB`).
pub const MAXIMUM_WEBHOOK_BODY_BYTES: usize = 1024 * 1024;
/// Per-IP rate limit ceiling for `PublicWebhook` routes (`16` requests per `60s` window).
pub const WEBHOOK_REQUESTS_PER_MINUTE: u32 = 16;
/// Inline HTTP body threshold (`128 KiB`); larger bodies use `plugin.body.read` paged fragments.
pub const INLINE_PLUGIN_HTTP_BODY_BYTES: usize = 128 * 1024;
/// Maximum queued outbound server-push WebSocket frames per connection before backpressure applies.
pub const MAXIMUM_WS_OUTBOUND_QUEUE: usize = 64;
/// Maximum raw bytes transferred in one `plugin.body.read` fragment (`512 KiB`).
const BODY_FRAGMENT_BYTES: usize = rsi_extension::body::FRAGMENT_BYTES;

/// Access policy declared for one `/plugins-http/<host_id>/<plugin_slug>` route.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRouteAccess {
    /// Only the configured Host owner may access this route.
    OwnerOnly,
    /// Any authenticated browser/device credential may access this route.
    AuthenticatedDevice,
    /// Operator-admitted public webhook route: `Cookie` stripped, `1 MiB` body cap, `16 req/min` per IP.
    PublicWebhook,
}

/// Immutable route binding captured atomically once at HTTP/WS ingress (never re-queried mid-request).
#[derive(Clone, Debug)]
pub struct ResolvedPluginDispatch {
    /// Unique monotonic identifier for this admitted route entry.
    pub bound_route_id: u64,
    /// Owning host generation identifier.
    pub host_generation: String,
    /// Route snapshot generation active when this request entered.
    pub route_generation: u64,
    /// Target plugin slug (or admitted extra prefix, e.g. `/sidebar`).
    pub plugin_slug: String,
    /// Subpath forwarded to the plugin handler (always starts with `/`).
    pub subpath: String,
    /// Admitted access policy for this route.
    pub access: PluginRouteAccess,
    /// Optional admitted ingress identifier (set exclusively for `PublicWebhook`).
    pub ingress_id: Option<String>,
    /// Cancelled immediately if this exact route is removed, replaced, or its host generation retires.
    pub route_revoked: CancellationToken,
}

/// Request-scoped store serving `plugin.body.read` fragment pulls for HTTP bodies above `128 KiB`.
#[derive(Debug, Default)]
pub struct PluginBodyStore {
    seq: AtomicU64,
    entries: Mutex<BTreeMap<String, Bytes>>,
}

/// RAII guard removing a staged HTTP request body on completion or cancellation.
#[derive(Debug)]
pub struct StagedPluginBody {
    store: Arc<PluginBodyStore>,
    token: String,
    bytes: usize,
}

impl StagedPluginBody {
    /// Opaque body token passed in `body_paged`.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Exact byte length of the staged body.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for StagedPluginBody {
    fn drop(&mut self) {
        self.store
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.token);
    }
}

impl PluginBodyStore {
    /// Stages an immutable HTTP body for `plugin.body.read` pulls during one request's lifetime.
    #[must_use]
    pub fn stage(self: &Arc<Self>, body: Bytes) -> StagedPluginBody {
        let mut nonce = [0_u8; 16];
        let _ = getrandom::fill(&mut nonce);
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let token = format!("pbody-{n}-{}", hex::encode(nonce));
        let bytes = body.len();
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(token.clone(), body);
        StagedPluginBody {
            store: Arc::clone(self),
            token,
            bytes,
        }
    }

    /// Number of currently staged bodies (exposed for cleanup verification).
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Reads one `[offset..offset + 512 KiB]` base64 fragment of a staged body.
    pub fn read_fragment(&self, payload: &Value) -> rsi_extension::Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Req {
            token: String,
            offset: usize,
        }
        let req: Req =
            serde_json::from_value(payload.clone()).map_err(|_| ExtensionError::Protocol)?;
        let body = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&req.token)
            .cloned()
            .ok_or_else(|| ExtensionError::Remote("unknown or expired plugin body token".into()))?;
        rsi_extension::body::fragment(&body, req.offset)
    }
}

#[async_trait]
impl Handler for PluginBodyStore {
    async fn call(
        &self,
        method: &str,
        payload: Value,
        _cancellation: CancellationToken,
    ) -> rsi_extension::Result<Value> {
        if method == "plugin.body.read" {
            self.read_fragment(&payload)
        } else {
            Err(ExtensionError::Remote(format!(
                "unsupported method: {method}"
            )))
        }
    }
}

/// Maximum concurrent observation streams per plugin host generation.
pub const MAXIMUM_PLUGIN_OBSERVE_STREAMS: usize = 64;
/// Bounded queued events per observation stream before backpressure applies.
pub const PLUGIN_STREAM_CHANNEL_CAPACITY: usize = 64;

/// Inbound server-pushed event delivered over an active observation stream (`rsi-plugin-host-api`).
#[derive(Clone, Debug)]
pub enum PluginStreamEvent {
    /// One JSON event payload pushed by the child runtime.
    Item(Value),
    /// Graceful stream termination signalled by the child runtime.
    End,
}

/// Bounded registry of active observation streams (`plugin.stream.emit` / `plugin.stream.end`).
#[derive(Debug, Default)]
pub struct PluginStreamHub {
    seq: AtomicU64,
    streams: Mutex<BTreeMap<String, mpsc::Sender<PluginStreamEvent>>>,
}

impl PluginStreamHub {
    /// Registers a fresh bounded observation channel, returning `(stream_id, receiver)`.
    pub fn register(&self) -> Result<(String, mpsc::Receiver<PluginStreamEvent>)> {
        let mut streams = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if streams.len() >= MAXIMUM_PLUGIN_OBSERVE_STREAMS {
            return Err(ApiError::Capacity);
        }
        let mut nonce = [0_u8; 8];
        let _ = getrandom::fill(&mut nonce);
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let stream_id = format!("pstream-{n}-{}", hex::encode(nonce));
        let (tx, rx) = mpsc::channel(PLUGIN_STREAM_CHANNEL_CAPACITY);
        streams.insert(stream_id.clone(), tx);
        Ok((stream_id, rx))
    }

    /// Removes a closed observation stream.
    pub fn unregister(&self, stream_id: &str) {
        self.streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(stream_id);
    }

    /// Pushes one event into a live observation stream, bounding memory under slow consumers.
    pub async fn emit(
        &self,
        stream_id: &str,
        event: PluginStreamEvent,
        cancellation: CancellationToken,
    ) -> rsi_extension::Result<()> {
        let tx = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(stream_id)
            .cloned()
            .ok_or_else(|| {
                ExtensionError::Remote(format!("unknown observation stream `{stream_id}`"))
            })?;
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ExtensionError::Cancelled),
            res = tx.send(event) => res.map_err(|_| ExtensionError::Remote("observation stream closed".into())),
        }
    }
}

/// Unified inbound Node→Rust RPC router wired onto `rsi_extension::Connection`.
#[derive(Debug)]
pub struct HostReverseRouter {
    body_store: Arc<PluginBodyStore>,
    ws_hub: Arc<PluginWsHub>,
    stream_hub: Arc<PluginStreamHub>,
    request_handles: Arc<RequestHandleTable>,
    ingress: Mutex<Option<Weak<PluginHttpIngress>>>,
    credentials: Option<Arc<dyn CredentialsResolve>>,
    authorized_credentials: BTreeSet<CredentialRef>,
}

impl HostReverseRouter {
    /// Creates a new reverse router sharing `body_store` and `ws_hub`.
    #[must_use]
    pub fn new(body_store: Arc<PluginBodyStore>, ws_hub: Arc<PluginWsHub>) -> Self {
        Self::with_credentials(body_store, ws_hub, None, BTreeSet::new())
    }

    /// Creates a reverse router with explicit pre-validated authorized credential resolution.
    #[must_use]
    pub fn with_credentials(
        body_store: Arc<PluginBodyStore>,
        ws_hub: Arc<PluginWsHub>,
        credentials: Option<Arc<dyn CredentialsResolve>>,
        authorized_credentials: BTreeSet<CredentialRef>,
    ) -> Self {
        Self {
            body_store,
            ws_hub,
            stream_hub: Arc::new(PluginStreamHub::default()),
            request_handles: Arc::new(RequestHandleTable::default()),
            ingress: Mutex::new(None),
            credentials,
            authorized_credentials,
        }
    }

    /// Attaches a weak reference to the live `PluginHttpIngress` so dynamic route updates flow
    /// through the same router without creating a strong `HostGeneration -> ingress -> HostGeneration` cycle.
    pub fn attach_ingress(&self, ingress: &Arc<PluginHttpIngress>) {
        *self
            .ingress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::downgrade(ingress));
    }

    /// Borrows the bounded observation stream hub for `rsi-plugin-host-api`.
    #[must_use]
    pub fn stream_hub(&self) -> &Arc<PluginStreamHub> {
        &self.stream_hub
    }

    /// Borrows the host-owned active request handle table.
    #[must_use]
    pub fn request_handles(&self) -> &Arc<RequestHandleTable> {
        &self.request_handles
    }

    fn ingress(&self) -> rsi_extension::Result<Arc<PluginHttpIngress>> {
        self.ingress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| ExtensionError::Remote("plugin HTTP ingress unavailable".into()))
    }

    async fn send_ws(
        &self,
        payload: Value,
        cancellation: CancellationToken,
    ) -> rsi_extension::Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WsSendReq {
            ws_id: String,
            text: Option<String>,
            binary_base64: Option<String>,
        }
        let req: WsSendReq = decode_request(payload)?;
        let cmd = match (req.text, req.binary_base64) {
            (Some(text), None) => WsServerCommand::Text(text),
            (None, Some(b64)) => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|_| ExtensionError::Protocol)?;
                WsServerCommand::Binary(bytes)
            }
            _ => return Err(ExtensionError::Protocol),
        };
        self.ws_hub
            .send_frame(&req.ws_id, cmd, cancellation)
            .await?;
        Ok(json!({ "ok": true }))
    }

    async fn close_ws(
        &self,
        payload: Value,
        cancellation: CancellationToken,
    ) -> rsi_extension::Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WsCloseReq {
            ws_id: String,
            #[serde(default = "default_ws_close_code")]
            code: u16,
            #[serde(default)]
            reason: String,
        }
        let req: WsCloseReq = decode_request(payload)?;
        self.ws_hub
            .send_frame(
                &req.ws_id,
                WsServerCommand::Close(req.code, req.reason),
                cancellation,
            )
            .await?;
        Ok(json!({ "ok": true }))
    }

    async fn submit_ingress(
        &self,
        payload: Value,
        cancellation: &CancellationToken,
    ) -> rsi_extension::Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct IngressSubmitReq {
            host_generation: String,
            route_generation: u64,
            bound_route_id: u64,
            ingress_id: String,
            workspace: String,
            session_id: SessionId,
            message_id: MessageId,
            text: String,
            agent_preset_id: Option<AgentPresetId>,
        }
        let req: IngressSubmitReq = decode_request(payload)?;
        let handle = self
            .ingress()?
            .current_snapshot()
            .ingress_handles
            .get(&req.bound_route_id)
            .cloned()
            .ok_or_else(|| ExtensionError::Remote("unauthorized ingress capability".into()))?;
        if !handle.matches_binding(
            &req.host_generation,
            req.route_generation,
            req.bound_route_id,
            &req.ingress_id,
        ) {
            return Err(ExtensionError::Remote(
                "ingress capability binding revoked or mismatched".into(),
            ));
        }
        let content = ValidatedSessionInput::try_from(vec![SessionInput::Text { text: req.text }])
            .map_err(|e| ExtensionError::Remote(e.to_string()))?;
        let submission = IngressTurnSubmission {
            workspace: req.workspace,
            session_id: req.session_id,
            message_id: req.message_id,
            content,
            agent_preset_id: req.agent_preset_id,
            attribution: None,
        };
        let receipt = handle
            .submit_turn(submission, Some(cancellation))
            .await
            .map_err(|e| ExtensionError::Remote(e.to_string()))?;
        Ok(json!({ "ok": true, "receipt": receipt }))
    }

    async fn call_host(
        &self,
        payload: Value,
        cancellation: &CancellationToken,
    ) -> rsi_extension::Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ReverseCallReq {
            request_id: String,
            operation: OperationKey,
            shape: CallShape,
            payload: Value,
        }
        let req: ReverseCallReq = decode_request(payload)?;
        let handle = self
            .request_handles
            .get(&req.request_id)
            .ok_or_else(|| ExtensionError::Remote("unknown or revoked request handle".into()))?;
        let call = OperationCall {
            key: req.operation,
            shape: req.shape,
        };
        let bytes = serde_json::to_vec(&req.payload).map_err(|_| ExtensionError::Protocol)?;
        let output = handle
            .invoke(&call, &bytes, Some(cancellation))
            .await
            .map_err(|e| ExtensionError::Remote(e.to_string()))?;
        let msg = crate::principals::expect_reply_message(output)
            .map_err(|e| ExtensionError::Remote(e.to_string()))?;
        let body: Value = serde_json::from_slice(msg.json.as_bytes())
            .map_err(|_| ExtensionError::Remote("invalid JSON reply from reverse call".into()))?;
        let mut reply = json!({ "ok": true });
        reply["result"] = body;
        Ok(reply)
    }

    async fn read_credential(
        &self,
        payload: Value,
        peer: &CancellationToken,
    ) -> rsi_extension::Result<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct CredReadReq {
            owner: String,
            slot: String,
            request_id: String,
        }
        let req: CredReadReq = decode_request(payload)?;
        let handle = self
            .request_handles
            .get(&req.request_id)
            .ok_or_else(|| ExtensionError::Remote("unknown or revoked request handle".into()))?;
        if !handle.is_owner() {
            return Err(ExtensionError::Remote(
                "non-owner request cannot read host credentials".into(),
            ));
        }
        let reference = CredentialRef::new(req.owner, req.slot)
            .map_err(|e| ExtensionError::Remote(e.to_string()))?;
        if !self.authorized_credentials.contains(&reference) {
            return Err(ExtensionError::Remote(format!(
                "credential `{}` is not authorized for this plugin host",
                reference.account()
            )));
        }
        let store = self
            .credentials
            .as_ref()
            .ok_or_else(|| ExtensionError::Remote("host credentials store unavailable".into()))?;
        let resolved = tokio::select! {
            biased;
            () = peer.cancelled() => return Err(ExtensionError::Cancelled),
            () = handle.revoked() => return Err(ExtensionError::Cancelled),
            result = store.resolve(&reference) => result.map_err(|e| ExtensionError::Remote(e.to_string()))?,
        };
        Ok(json!({
            "secret": resolved.secret.expose_secret(),
            "source": resolved.source,
        }))
    }
}

#[async_trait]
impl Handler for HostReverseRouter {
    async fn call(
        &self,
        method: &str,
        payload: Value,
        cancellation: CancellationToken,
    ) -> rsi_extension::Result<Value> {
        match method {
            "plugin.body.read" => self.body_store.read_fragment(&payload),
            "plugin.ws.send" => self.send_ws(payload, cancellation).await,
            "plugin.ws.close" => self.close_ws(payload, cancellation).await,
            "plugin.routes.update" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct RoutesUpdateReq {
                    #[serde(default)]
                    routes: BTreeMap<String, PluginRouteAccess>,
                    #[serde(default)]
                    prefixes: Vec<String>,
                }
                let req: RoutesUpdateReq = decode_request(payload)?;
                let route_gen = self
                    .ingress()?
                    .update_routes(req.routes, req.prefixes)
                    .map_err(|e| ExtensionError::Remote(e.to_string()))?;
                Ok(json!({ "route_generation": route_gen }))
            }
            "plugin.ingress.submit" => self.submit_ingress(payload, &cancellation).await,
            "plugin.stream.emit" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct StreamEmitReq {
                    stream_id: String,
                    event: Value,
                }
                let req: StreamEmitReq = decode_request(payload)?;
                self.stream_hub
                    .emit(
                        &req.stream_id,
                        PluginStreamEvent::Item(req.event),
                        cancellation,
                    )
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "plugin.stream.end" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct StreamEndReq {
                    stream_id: String,
                }
                let req: StreamEndReq = decode_request(payload)?;
                let _ = self
                    .stream_hub
                    .emit(&req.stream_id, PluginStreamEvent::End, cancellation)
                    .await;
                self.stream_hub.unregister(&req.stream_id);
                Ok(json!({ "ok": true }))
            }
            "plugin.credentials.read" => self.read_credential(payload, &cancellation).await,
            "plugin.host.reverse_call" => self.call_host(payload, &cancellation).await,
            _ => Err(ExtensionError::Remote(format!(
                "unsupported method: {method}"
            ))),
        }
    }
}

fn decode_request<T: serde::de::DeserializeOwned>(payload: Value) -> rsi_extension::Result<T> {
    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)
}

const fn default_ws_close_code() -> u16 {
    1000
}

#[derive(Debug)]
struct IpRateBucket {
    tokens: u32,
    window_started: Instant,
}

#[derive(Debug, Default)]
struct WebhookRateLimiter {
    buckets: Mutex<BTreeMap<IpAddr, IpRateBucket>>,
}

impl WebhookRateLimiter {
    fn allow(&self, ip: IpAddr, now: Instant) -> bool {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if buckets.len() > 4096 {
            buckets.retain(|_, b| now.duration_since(b.window_started) < Duration::from_mins(1));
        }
        let entry = buckets.entry(ip).or_insert(IpRateBucket {
            tokens: WEBHOOK_REQUESTS_PER_MINUTE,
            window_started: now,
        });
        if now.duration_since(entry.window_started) >= Duration::from_mins(1) {
            entry.tokens = WEBHOOK_REQUESTS_PER_MINUTE;
            entry.window_started = now;
        }
        if entry.tokens == 0 {
            return false;
        }
        entry.tokens -= 1;
        true
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PagedBinaryRef {
    token: String,
    bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForwardedHttpResponse {
    status: u16,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body_base64: Option<String>,
    #[serde(default)]
    body_paged: Option<PagedBinaryRef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PagedFragmentReply {
    offset: usize,
    data: String,
}

#[derive(Debug)]
struct BoundRouteEntry {
    bound_route_id: u64,
    route_generation: u64,
    access: PluginRouteAccess,
    ingress_id: Option<String>,
    revoked: CancellationToken,
}

#[derive(Debug, Default)]
struct RouteSnapshot {
    generation: u64,
    last_id: u64,
    slug_routes: BTreeMap<String, BoundRouteEntry>,
    authenticated_prefixes: BTreeMap<String, BoundRouteEntry>,
    ingress_handles: BTreeMap<u64, Arc<IngressCapabilityHandle>>,
}

impl RouteSnapshot {
    fn bind(&mut self, access: PluginRouteAccess) -> BoundRouteEntry {
        self.last_id += 1;
        BoundRouteEntry {
            bound_route_id: self.last_id,
            route_generation: self.generation,
            access,
            ingress_id: None,
            revoked: CancellationToken::new(),
        }
    }

    fn prefix(&self, path: &str) -> Option<(&str, &BoundRouteEntry)> {
        self.authenticated_prefixes
            .iter()
            .filter(|(prefix, _)| {
                path.strip_prefix(prefix.as_str())
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
            })
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(prefix, entry)| (prefix.as_str(), entry))
    }
}

const fn max_body_bytes(access: PluginRouteAccess) -> usize {
    match access {
        PluginRouteAccess::PublicWebhook => MAXIMUM_WEBHOOK_BODY_BYTES,
        PluginRouteAccess::OwnerOnly | PluginRouteAccess::AuthenticatedDevice => {
            MAXIMUM_PLUGIN_HTTP_BODY_BYTES
        }
    }
}

/// Bounded `/plugins-http/<host_id>/<plugin_slug>` + operator-admitted extra prefix handler
/// forwarding atomically to a [`HostGeneration`].
#[derive(Debug)]
pub struct PluginHttpIngress {
    host_id: String,
    plugins_http_prefix: String,
    generation: Arc<HostGeneration>,
    body_store: Arc<PluginBodyStore>,
    ws_hub: Arc<PluginWsHub>,
    admitted_public_routes: BTreeMap<String, SubmitIngressTurnGrant>,
    admitted_authenticated_prefixes: BTreeSet<String>,
    snapshot: RwLock<RouteSnapshot>,
    http_slots: Semaphore,
    ws_slots: Semaphore,
    webhook_limiter: WebhookRateLimiter,
    session_turn_ingress: Option<Arc<dyn SessionTurnIngress>>,
}

impl PluginHttpIngress {
    /// Creates an ingress handler for `host_id` with static per-slug route access policies
    /// (for direct unit tests where all supplied `PublicWebhook` routes are admitted).
    #[must_use]
    pub fn new(
        host_id: impl Into<String>,
        generation: Arc<HostGeneration>,
        routes: BTreeMap<String, PluginRouteAccess>,
    ) -> Self {
        Self::with_body_store(
            host_id,
            generation,
            Arc::new(PluginBodyStore::default()),
            routes,
        )
    }

    /// Creates an ingress handler sharing `body_store` with `rsi_extension::Connection`.
    #[must_use]
    pub fn with_body_store(
        host_id: impl Into<String>,
        generation: Arc<HostGeneration>,
        body_store: Arc<PluginBodyStore>,
        routes: BTreeMap<String, PluginRouteAccess>,
    ) -> Self {
        let admitted_public = routes
            .iter()
            .filter(|(_, access)| **access == PluginRouteAccess::PublicWebhook)
            .map(|(slug, _)| AdmittedPublicRoute {
                slug: slug.clone(),
                grant: SubmitIngressTurnGrant {
                    ingress_id: slug.clone(),
                    allowed_workspaces: BTreeSet::new(),
                    max_turns_per_hour: 60,
                    agent_preset: None,
                    max_sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                },
            })
            .collect();
        Self::with_admission(
            host_id,
            generation,
            body_store,
            Arc::new(PluginWsHub::default()),
            routes,
            admitted_public,
            Vec::new(),
            Vec::new(),
            None,
        )
    }

    /// Creates an ingress handler enforcing operator-admitted public routes and extra authenticated prefixes.
    ///
    /// `admitted_prefixes` is the immutable operator allowlist for this generation; `initial_prefixes`
    /// is the subset declared active by the child at activation (intersected against `admitted_prefixes`).
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn with_admission(
        host_id: impl Into<String>,
        generation: Arc<HostGeneration>,
        body_store: Arc<PluginBodyStore>,
        ws_hub: Arc<PluginWsHub>,
        initial_routes: BTreeMap<String, PluginRouteAccess>,
        admitted_public: Vec<AdmittedPublicRoute>,
        admitted_prefixes: Vec<String>,
        initial_prefixes: Vec<String>,
        session_turn_ingress: Option<Arc<dyn SessionTurnIngress>>,
    ) -> Self {
        let host_id = host_id.into();
        let plugins_http_prefix = format!("/plugins-http/{host_id}/");
        let admitted_public_routes: BTreeMap<String, SubmitIngressTurnGrant> = admitted_public
            .into_iter()
            .map(|r| (r.slug, r.grant))
            .collect();
        let admitted_authenticated_prefixes: BTreeSet<String> = admitted_prefixes
            .into_iter()
            .filter(|p| validate_authenticated_prefix(p).is_ok())
            .collect();
        let active_initial_prefixes = initial_prefixes
            .into_iter()
            .filter(|p| admitted_authenticated_prefixes.contains(p))
            .collect();

        let ingress = Self {
            host_id,
            plugins_http_prefix,
            generation,
            body_store,
            ws_hub,
            admitted_public_routes,
            admitted_authenticated_prefixes,
            snapshot: RwLock::default(),
            http_slots: Semaphore::new(MAXIMUM_PLUGIN_HTTP_CONCURRENCY),
            ws_slots: Semaphore::new(MAXIMUM_PLUGIN_WS_CONCURRENCY),
            webhook_limiter: WebhookRateLimiter::default(),
            session_turn_ingress,
        };
        ingress.publish_routes(initial_routes, active_initial_prefixes);
        ingress
    }

    /// Borrows the request-scoped [`PluginBodyStore`] backing `plugin.body.read`.
    #[must_use]
    pub fn body_store(&self) -> &Arc<PluginBodyStore> {
        &self.body_store
    }

    /// Borrows the full-duplex [`PluginWsHub`] backing `plugin.ws.send` / `plugin.ws.close`.
    #[must_use]
    pub fn ws_hub(&self) -> &Arc<PluginWsHub> {
        &self.ws_hub
    }

    /// Publishes one generation of bound routes and their post-response capabilities.
    /// Unchanged bindings retain their revocation tokens and rate windows.
    pub fn update_routes(
        &self,
        requested_routes: BTreeMap<String, PluginRouteAccess>,
        requested_prefixes: Vec<String>,
    ) -> Result<u64> {
        let prefixes: BTreeSet<_> = requested_prefixes.into_iter().collect();
        if !prefixes.is_subset(&self.admitted_authenticated_prefixes) {
            return Err(ApiError::Unauthorized);
        }
        Ok(self.publish_routes(requested_routes, prefixes))
    }

    fn publish_routes(
        &self,
        requested_routes: BTreeMap<String, PluginRouteAccess>,
        prefixes: BTreeSet<String>,
    ) -> u64 {
        let mut table = self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.generation += 1;
        let generation = table.generation;
        let RouteSnapshot {
            slug_routes,
            authenticated_prefixes,
            ingress_handles,
            ..
        } = &mut *table;
        let mut retired = Vec::new();
        for (_, route) in slug_routes.extract_if(.., |slug, route| {
            requested_routes.get(slug) != Some(&route.access)
        }) {
            ingress_handles.remove(&route.bound_route_id);
            retired.push(route.revoked);
        }
        for (_, route) in
            authenticated_prefixes.extract_if(.., |prefix, _| !prefixes.contains(prefix))
        {
            retired.push(route.revoked);
        }
        for (slug, access) in requested_routes {
            if table.slug_routes.contains_key(&slug) {
                continue;
            }
            let route = if access == PluginRouteAccess::PublicWebhook {
                let Some(grant) = self.admitted_public_routes.get(&slug) else {
                    continue;
                };
                let mut route = table.bind(access);
                route.ingress_id = Some(grant.ingress_id.clone());
                if let Some(session) = &self.session_turn_ingress {
                    let capability = IngressCapabilityHandle::new(
                        Arc::clone(session),
                        self.host_id.clone(),
                        self.generation.id().to_owned(),
                        generation,
                        route.bound_route_id,
                        grant.clone(),
                        route.revoked.clone(),
                        self.generation.retired_token(),
                    );
                    table
                        .ingress_handles
                        .insert(route.bound_route_id, Arc::new(capability));
                }
                route
            } else {
                table.bind(access)
            };
            table.slug_routes.insert(slug, route);
        }
        for prefix in prefixes {
            if !table.authenticated_prefixes.contains_key(&prefix) {
                let route = table.bind(PluginRouteAccess::OwnerOnly);
                table.authenticated_prefixes.insert(prefix, route);
            }
        }
        drop(table);
        for token in retired {
            token.cancel();
        }
        generation
    }

    fn current_snapshot(&self) -> std::sync::RwLockReadGuard<'_, RouteSnapshot> {
        self.snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Resolves the longest admitted prefix or exact plugin slug against one generation.
    pub fn resolve_dispatch(&self, path: &str) -> Result<ResolvedPluginDispatch> {
        let table = self.current_snapshot();
        let (slug, entry, tail) = if let Some(rest) = path.strip_prefix(&self.plugins_http_prefix) {
            let end = rest.find('/').unwrap_or(rest.len());
            let (slug, tail) = rest.split_at(end);
            if slug.is_empty() {
                return Err(ApiError::Invalid("missing plugin slug".into()));
            }
            let entry = table
                .slug_routes
                .get(slug)
                .ok_or(ApiError::UnknownOperation)?;
            (slug, entry, tail)
        } else {
            let (prefix, entry) = table.prefix(path).ok_or(ApiError::UnknownOperation)?;
            (prefix, entry, &path[prefix.len()..])
        };
        Ok(ResolvedPluginDispatch {
            bound_route_id: entry.bound_route_id,
            host_generation: self.generation.id().to_owned(),
            route_generation: entry.route_generation,
            plugin_slug: slug.to_owned(),
            subpath: if tail.is_empty() { "/" } else { tail }.to_owned(),
            access: entry.access,
            ingress_id: entry.ingress_id.clone(),
            route_revoked: entry.revoked.clone(),
        })
    }

    async fn read_paged_response_body(
        &self,
        paged: &PagedBinaryRef,
        stop: &CancellationToken,
    ) -> Result<Vec<u8>> {
        if paged.bytes > MAXIMUM_PLUGIN_HTTP_BODY_BYTES
            || paged.token.is_empty()
            || paged.token.len() > 256
        {
            return Err(ApiError::Backend(
                "invalid paged plugin HTTP response descriptor".into(),
            ));
        }
        let mut out = Vec::with_capacity(paged.bytes.saturating_add(2));
        while out.len() < paged.bytes {
            let reply = self
                .generation
                .peer()
                .request(
                    "plugin.body.read",
                    json!({
                        "token": paged.token,
                        "offset": out.len(),
                    }),
                    stop.child_token(),
                )
                .await
                .map_err(|e| ApiError::Backend(e.to_string()))?;
            let frag: PagedFragmentReply = serde_json::from_value(reply)
                .map_err(|_| ApiError::Backend("invalid plugin.body.read reply".into()))?;
            let max_chunk = BODY_FRAGMENT_BYTES.min(paged.bytes - out.len());
            if frag.offset != out.len() || frag.data.len() > max_chunk.div_ceil(3) * 4 {
                return Err(ApiError::Backend(
                    "plugin.body.read fragment out of bounds".into(),
                ));
            }
            let before = out.len();
            base64::engine::general_purpose::STANDARD
                .decode_vec(frag.data, &mut out)
                .map_err(|_| ApiError::Backend("invalid base64 in plugin.body.read".into()))?;
            let got = out.len() - before;
            if got == 0 || got > max_chunk {
                return Err(ApiError::Backend(
                    "empty or oversized plugin.body.read chunk".into(),
                ));
            }
        }
        Ok(out)
    }

    /// Forwards one pre-collected HTTP request using an already-bound [`ResolvedPluginDispatch`]
    /// (zero re-lookup), enforcing access policy, `Cookie` stripping, body caps, and rate limits.
    #[allow(clippy::too_many_lines)]
    pub async fn forward_bound_http(
        &self,
        dispatch: &ResolvedPluginDispatch,
        is_owner: bool,
        peer: Option<SocketAddr>,
        parts: &http::request::Parts,
        raw_body: Bytes,
        retired: &CancellationToken,
    ) -> Result<Response<ApplicationBody>> {
        if dispatch.route_revoked.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        let _http_permit = self
            .http_slots
            .try_acquire()
            .map_err(|_| ApiError::Capacity)?;
        let _drain_guard = self
            .generation
            .enter_stream_or_upgrade()
            .map_err(|_| ApiError::ShuttingDown)?;

        match dispatch.access {
            PluginRouteAccess::OwnerOnly if !is_owner => {
                return Err(ApiError::Unauthorized);
            }
            PluginRouteAccess::OwnerOnly | PluginRouteAccess::AuthenticatedDevice => {}
            PluginRouteAccess::PublicWebhook => {
                let peer_ip = peer.map_or(IpAddr::from([127, 0, 0, 1]), |addr| addr.ip());
                if !self.webhook_limiter.allow(peer_ip, Instant::now()) {
                    return Err(ApiError::Capacity);
                }
            }
        }

        if raw_body.len() > max_body_bytes(dispatch.access) {
            return Err(ApiError::Invalid(
                "plugin HTTP body exceeds route ceiling".into(),
            ));
        }

        let mut headers = Vec::new();
        for (name, val) in &parts.headers {
            if dispatch.access == PluginRouteAccess::PublicWebhook && name == http::header::COOKIE {
                continue;
            }
            if let Ok(s) = val.to_str() {
                headers.push((name.as_str().to_owned(), s.to_owned()));
            }
        }

        let mut staged_guard: Option<StagedPluginBody> = None;
        let mut payload = json!({
            "plugin": dispatch.plugin_slug,
            "method": parts.method.as_str(),
            "path": dispatch.subpath,
            "query": parts.uri.query(),
            "headers": headers,
            "is_owner": is_owner && dispatch.access != PluginRouteAccess::PublicWebhook,
            "bound_route_id": dispatch.bound_route_id,
            "route_generation": dispatch.route_generation,
            "ingress_id": dispatch.ingress_id,
        });
        if raw_body.len() <= INLINE_PLUGIN_HTTP_BODY_BYTES {
            payload["body_base64"] =
                Value::String(base64::engine::general_purpose::STANDARD.encode(&raw_body));
        } else {
            let staged = self.body_store.stage(raw_body);
            payload["body_paged"] = json!({
                "token": staged.token(),
                "bytes": staged.bytes(),
            });
            staged_guard = Some(staged);
        }

        let stop = retired.child_token();
        let reply = tokio::select! {
            biased;
            () = dispatch.route_revoked.cancelled() => {
                stop.cancel();
                Err(ApiError::ShuttingDown)
            }
            res = self.generation.peer().request("plugin_host.http_request", payload, stop.clone()) => {
                res.map_err(|e| ApiError::Backend(e.to_string()))
            }
        };
        drop(staged_guard);
        let reply = reply?;

        let parsed: ForwardedHttpResponse = serde_json::from_value(reply)
            .map_err(|_| ApiError::Backend("invalid plugin HTTP response".into()))?;
        let status = StatusCode::from_u16(parsed.status)
            .map_err(|_| ApiError::Backend("invalid plugin HTTP status".into()))?;
        let decoded_body = match (parsed.body_paged, parsed.body_base64) {
            (Some(paged), None) => self.read_paged_response_body(&paged, &stop).await?,
            (None, Some(b64)) => base64::engine::general_purpose::STANDARD
                .decode(&b64)
                .map_err(|_| ApiError::Backend("invalid plugin HTTP base64 body".into()))?,
            (None, None) => Vec::new(),
            (Some(_), Some(_)) => {
                return Err(ApiError::Backend(
                    "ambiguous inline and paged plugin HTTP response body".into(),
                ));
            }
        };
        if decoded_body.len() > MAXIMUM_PLUGIN_HTTP_BODY_BYTES {
            return Err(ApiError::Backend(
                "plugin HTTP response body exceeds 8 MiB ceiling".into(),
            ));
        }
        let mut builder = Response::builder().status(status);
        for (k, v) in parsed.headers {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|_| ApiError::Backend("invalid plugin response header".into()))?;
            let value = HeaderValue::from_str(&v)
                .map_err(|_| ApiError::Backend("invalid plugin response header value".into()))?;
            builder = builder.header(name, value);
        }
        builder
            .body(application_body_bytes(Bytes::from(decoded_body)))
            .map_err(|_| ApiError::Backend("failed to build plugin HTTP response".into()))
    }

    /// Convenience helper for direct unit tests that resolves and forwards in one call.
    pub async fn forward_http(
        &self,
        is_owner: bool,
        peer: Option<SocketAddr>,
        parts: &http::request::Parts,
        raw_body: Bytes,
        retired: &CancellationToken,
    ) -> Result<Response<ApplicationBody>> {
        let dispatch = self.resolve_dispatch(parts.uri.path())?;
        self.forward_bound_http(&dispatch, is_owner, peer, parts, raw_body, retired)
            .await
    }
}

#[async_trait]
impl ApplicationHandler for PluginHttpIngress {
    fn owns_authenticated_prefix(&self, path: &str) -> bool {
        self.current_snapshot().prefix(path).is_some()
    }

    fn bind_public_route(&self, _method: &Method, path: &str) -> Option<BoundApplicationRoute> {
        let dispatch = self.resolve_dispatch(path).ok()?;
        if dispatch.access == PluginRouteAccess::PublicWebhook
            && self.generation.is_desired_active()
        {
            Some(Arc::new(dispatch))
        } else {
            None
        }
    }

    fn bind_authenticated_route(
        &self,
        caller: &VerifiedCaller,
        _method: &Method,
        path: &str,
        upgrade: bool,
    ) -> Result<Option<BoundApplicationRoute>> {
        let dispatch = self.resolve_dispatch(path)?;
        if upgrade {
            if dispatch.access == PluginRouteAccess::PublicWebhook {
                return Err(ApiError::Invalid(
                    "public webhook routes cannot upgrade to WebSocket".into(),
                ));
            }
            if !self.generation.is_desired_active() {
                return Err(ApiError::ShuttingDown);
            }
        }
        if dispatch.access == PluginRouteAccess::OwnerOnly && !caller.is_owner() {
            return Err(ApiError::Unauthorized);
        }
        Ok(Some(Arc::new(dispatch)))
    }

    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>> {
        // Use the single immutable route binding resolved at entry — NEVER re-lookup!
        let dispatch = context
            .bound_route
            .as_ref()
            .and_then(|b| b.downcast_ref::<ResolvedPluginDispatch>())
            .ok_or(ApiError::UnknownOperation)?;
        if dispatch.route_revoked.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        let raw_body = body.collect_bytes(max_body_bytes(dispatch.access)).await?;
        self.forward_bound_http(
            dispatch,
            context.is_owner(),
            context.peer,
            &parts,
            raw_body,
            &context.retired,
        )
        .await
    }

    fn prepare_websocket(
        &self,
        context: &ApplicationRequestContext,
        _parts: &http::request::Parts,
    ) -> Result<HeaderMap> {
        let dispatch = context
            .bound_route
            .as_ref()
            .and_then(|b| b.downcast_ref::<ResolvedPluginDispatch>())
            .ok_or(ApiError::UnknownOperation)?;
        if dispatch.route_revoked.is_cancelled() || !self.generation.is_desired_active() {
            return Err(ApiError::ShuttingDown);
        }
        if dispatch.access == PluginRouteAccess::PublicWebhook {
            return Err(ApiError::Invalid(
                "public webhook routes cannot upgrade to WebSocket".into(),
            ));
        }
        if dispatch.access == PluginRouteAccess::OwnerOnly && !context.is_owner() {
            return Err(ApiError::Unauthorized);
        }
        Ok(HeaderMap::new())
    }

    async fn handle_websocket(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        socket: ApplicationWebSocket,
    ) {
        let Some(dispatch) = context
            .bound_route
            .as_ref()
            .and_then(|route| route.downcast_ref::<ResolvedPluginDispatch>())
        else {
            return;
        };
        self.serve_socket(
            socket,
            dispatch,
            &context.retired,
            context.is_owner(),
            parts,
        )
        .await;
    }
}
