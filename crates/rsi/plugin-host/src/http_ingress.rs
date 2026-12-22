//! Single-binding authenticated HTTP, admitted PublicWebhook, extra authenticated prefix,
//! and full-duplex WebSocket ingress (`PluginHttpIngress` + `HostReverseRouter`).

use crate::{
    drain::HostGeneration,
    principals::{
        AdmittedPublicRoute, IngressCapabilityHandle, RequestHandleTable, SubmitIngressTurnGrant,
    },
};
use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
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
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Semaphore, mpsc};
use tokio_tungstenite::tungstenite::{
    Message,
    protocol::{CloseFrame, frame::coding::CloseCode},
};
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

/// Outbound server-push WebSocket command queued from Node to an active browser socket.
#[derive(Debug)]
pub enum WsServerCommand {
    /// UTF-8 text frame.
    Text(String),
    /// Raw binary frame.
    Binary(Vec<u8>),
    /// Explicit WebSocket close frame.
    Close(u16, String),
}

/// Bounded full-duplex WebSocket connection hub supporting server→client push frames over transport v3.
#[derive(Debug, Default)]
pub struct PluginWsHub {
    seq: AtomicU64,
    sockets: Mutex<BTreeMap<String, mpsc::Sender<WsServerCommand>>>,
}

impl PluginWsHub {
    /// Registers one newly upgraded WebSocket, returning its unique `ws_id` and outbound receiver.
    #[must_use]
    pub fn register(&self) -> (String, mpsc::Receiver<WsServerCommand>) {
        let id = format!("ws-{}", self.seq.fetch_add(1, Ordering::Relaxed) + 1);
        let (tx, rx) = mpsc::channel(MAXIMUM_WS_OUTBOUND_QUEUE);
        self.sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), tx);
        (id, rx)
    }

    /// Removes a closed WebSocket connection.
    pub fn unregister(&self, ws_id: &str) {
        self.sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(ws_id);
    }

    /// Number of currently tracked active WebSockets.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Queues one server-pushed frame to `ws_id`, applying bounded backpressure if the browser is slow.
    pub async fn send_frame(
        &self,
        ws_id: &str,
        cmd: WsServerCommand,
        cancellation: CancellationToken,
    ) -> rsi_extension::Result<()> {
        let tx = self
            .sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(ws_id)
            .cloned()
            .ok_or_else(|| ExtensionError::Remote(format!("unknown WebSocket id `{ws_id}`")))?;
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ExtensionError::Cancelled),
            res = tx.send(cmd) => res.map_err(|_| ExtensionError::Remote("WebSocket closed".into())),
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
    ingress_handles: Mutex<BTreeMap<String, IngressCapabilityHandle>>,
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
            ingress_handles: Mutex::new(BTreeMap::new()),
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

    /// Installs or replaces the admission-bound ingress capability handles for active public routes.
    pub fn replace_ingress_handles(&self, handles: BTreeMap<String, IngressCapabilityHandle>) {
        *self
            .ingress_handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = handles;
    }

    /// Looks up an active admission-bound ingress capability handle by `ingress_id`.
    #[must_use]
    pub fn ingress_handle(&self, ingress_id: &str) -> Option<IngressCapabilityHandle> {
        self.ingress_handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(ingress_id)
            .cloned()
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
            "plugin.ws.send" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct WsSendReq {
                    ws_id: String,
                    #[serde(default)]
                    text: Option<String>,
                    #[serde(default)]
                    binary_base64: Option<String>,
                }
                let req: WsSendReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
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
            "plugin.ws.close" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct WsCloseReq {
                    ws_id: String,
                    #[serde(default = "default_ws_close_code")]
                    code: u16,
                    #[serde(default)]
                    reason: String,
                }
                let req: WsCloseReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
                self.ws_hub
                    .send_frame(
                        &req.ws_id,
                        WsServerCommand::Close(req.code, req.reason),
                        cancellation,
                    )
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "plugin.routes.update" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct RoutesUpdateReq {
                    #[serde(default)]
                    routes: BTreeMap<String, PluginRouteAccess>,
                    #[serde(default)]
                    prefixes: Vec<String>,
                }
                let req: RoutesUpdateReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
                let ingress = self
                    .ingress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .ok_or_else(|| {
                        ExtensionError::Remote("plugin HTTP ingress unavailable".into())
                    })?;
                let route_gen = ingress
                    .update_routes(req.routes, req.prefixes)
                    .map_err(|e| ExtensionError::Remote(e.to_string()))?;
                Ok(json!({ "route_generation": route_gen }))
            }
            "plugin.ingress.submit" => {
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
                    #[serde(default)]
                    agent_preset_id: Option<AgentPresetId>,
                }
                let req: IngressSubmitReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
                let handle = self.ingress_handle(&req.ingress_id).ok_or_else(|| {
                    ExtensionError::Remote("unauthorized ingress capability".into())
                })?;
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
                let content =
                    ValidatedSessionInput::try_from(vec![SessionInput::Text { text: req.text }])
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
                    .submit_turn(submission, Some(&cancellation))
                    .await
                    .map_err(|e| ExtensionError::Remote(e.to_string()))?;
                Ok(json!({ "ok": true, "receipt": receipt }))
            }
            "plugin.stream.emit" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct StreamEmitReq {
                    stream_id: String,
                    event: Value,
                }
                let req: StreamEmitReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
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
                let req: StreamEndReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
                let _ = self
                    .stream_hub
                    .emit(&req.stream_id, PluginStreamEvent::End, cancellation)
                    .await;
                self.stream_hub.unregister(&req.stream_id);
                Ok(json!({ "ok": true }))
            }
            "plugin.credentials.read" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct CredReadReq {
                    owner: String,
                    slot: String,
                    request_id: String,
                }
                let req: CredReadReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
                let handle = self.request_handles.get(&req.request_id).ok_or_else(|| {
                    ExtensionError::Remote("unknown or revoked request handle".into())
                })?;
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
                let store = self.credentials.as_ref().ok_or_else(|| {
                    ExtensionError::Remote("host credentials store unavailable".into())
                })?;
                let resolved = store
                    .resolve(&reference)
                    .await
                    .map_err(|e| ExtensionError::Remote(e.to_string()))?;
                Ok(json!({
                    "secret": resolved.secret.expose_secret(),
                    "source": resolved.source,
                }))
            }
            "plugin.host.reverse_call" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ReverseCallReq {
                    request_id: String,
                    operation: OperationKey,
                    shape: CallShape,
                    payload: Value,
                }
                let req: ReverseCallReq =
                    serde_json::from_value(payload).map_err(|_| ExtensionError::Protocol)?;
                let handle = self.request_handles.get(&req.request_id).ok_or_else(|| {
                    ExtensionError::Remote("unknown or revoked request handle".into())
                })?;
                let call = OperationCall {
                    key: req.operation,
                    shape: req.shape,
                };
                let bytes =
                    serde_json::to_vec(&req.payload).map_err(|_| ExtensionError::Protocol)?;
                let output = handle
                    .invoke(&call, &bytes, Some(&cancellation))
                    .await
                    .map_err(|e| ExtensionError::Remote(e.to_string()))?;
                let msg = crate::principals::expect_reply_message(output)
                    .map_err(|e| ExtensionError::Remote(e.to_string()))?;
                let body: Value = serde_json::from_slice(msg.json.as_bytes()).map_err(|_| {
                    ExtensionError::Remote("invalid JSON reply from reverse call".into())
                })?;
                Ok(json!({ "ok": true, "result": body }))
            }
            _ => Err(ExtensionError::Remote(format!(
                "unsupported method: {method}"
            ))),
        }
    }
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

#[derive(Clone, Debug)]
struct BoundRouteEntry {
    bound_route_id: u64,
    route_generation: u64,
    access: PluginRouteAccess,
    ingress_id: Option<String>,
    grant: Option<SubmitIngressTurnGrant>,
    ingress_handle: Option<IngressCapabilityHandle>,
    revoked: CancellationToken,
}

#[derive(Debug)]
struct RouteSnapshot {
    slug_routes: BTreeMap<String, BoundRouteEntry>,
    authenticated_prefixes: BTreeMap<String, BoundRouteEntry>,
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
    admitted_public_routes: BTreeMap<String, AdmittedPublicRoute>,
    admitted_authenticated_prefixes: BTreeSet<String>,
    route_id_seq: AtomicU64,
    route_gen_seq: AtomicU64,
    update_lock: Mutex<()>,
    snapshot: RwLock<Arc<RouteSnapshot>>,
    http_slots: Arc<Semaphore>,
    ws_slots: Arc<Semaphore>,
    webhook_limiter: WebhookRateLimiter,
    reverse_router: Option<Arc<HostReverseRouter>>,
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
        reverse_router: Option<Arc<HostReverseRouter>>,
        session_turn_ingress: Option<Arc<dyn SessionTurnIngress>>,
    ) -> Self {
        let host_id = host_id.into();
        let plugins_http_prefix = format!("/plugins-http/{host_id}/");
        let admitted_public_routes: BTreeMap<String, AdmittedPublicRoute> = admitted_public
            .into_iter()
            .map(|r| (r.slug.clone(), r))
            .collect();
        let admitted_authenticated_prefixes: BTreeSet<String> = admitted_prefixes
            .into_iter()
            .filter(|p| validate_authenticated_prefix(p).is_ok())
            .collect();
        let active_initial_prefixes: Vec<String> = initial_prefixes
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
            route_id_seq: AtomicU64::new(0),
            route_gen_seq: AtomicU64::new(0),
            update_lock: Mutex::new(()),
            snapshot: RwLock::new(Arc::new(RouteSnapshot {
                slug_routes: BTreeMap::new(),
                authenticated_prefixes: BTreeMap::new(),
            })),
            http_slots: Arc::new(Semaphore::new(MAXIMUM_PLUGIN_HTTP_CONCURRENCY)),
            ws_slots: Arc::new(Semaphore::new(MAXIMUM_PLUGIN_WS_CONCURRENCY)),
            webhook_limiter: WebhookRateLimiter::default(),
            reverse_router,
            session_turn_ingress,
        };
        let _ = ingress.update_routes(initial_routes, active_initial_prefixes);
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

    /// Current monotonic route table generation.
    #[must_use]
    pub fn route_generation(&self) -> u64 {
        self.route_gen_seq.load(Ordering::Acquire)
    }

    /// Atomically diffs and swaps the route table under serialization, preserving unchanged
    /// routes (and their live capability tokens/rate-limit windows) while revoking only removed
    /// or policy-changed entries.
    pub fn update_routes(
        &self,
        requested_routes: BTreeMap<String, PluginRouteAccess>,
        requested_prefixes: Vec<String>,
    ) -> Result<u64> {
        for prefix in &requested_prefixes {
            validate_authenticated_prefix(prefix)?;
            if !self.admitted_authenticated_prefixes.contains(prefix) {
                return Err(ApiError::Unauthorized);
            }
        }

        let _update_guard = self
            .update_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.current_snapshot();
        let next_gen = self.route_gen_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let mut slug_routes = BTreeMap::new();
        let mut ingress_handles = BTreeMap::new();
        let mut preserved_ids = BTreeSet::new();

        for (slug, access) in requested_routes {
            let (effective_access, ingress_id, grant) = match access {
                PluginRouteAccess::PublicWebhook => {
                    let Some(admitted) = self.admitted_public_routes.get(&slug) else {
                        // Child metadata `auth: 'anonymous'` NEVER auto-exposes an unadmitted route!
                        continue;
                    };
                    (
                        PluginRouteAccess::PublicWebhook,
                        Some(admitted.grant.ingress_id.clone()),
                        Some(admitted.grant.clone()),
                    )
                }
                other => (other, None, None),
            };
            if let Some(existing) = previous.slug_routes.get(&slug)
                && existing.access == effective_access
                && existing.ingress_id == ingress_id
                && existing.grant == grant
            {
                preserved_ids.insert(existing.bound_route_id);
                if let (Some(id), Some(handle)) = (
                    existing.ingress_id.as_ref(),
                    existing.ingress_handle.as_ref(),
                ) {
                    ingress_handles.insert(id.clone(), handle.clone());
                }
                slug_routes.insert(slug, existing.clone());
                continue;
            }
            let bound_route_id = self.route_id_seq.fetch_add(1, Ordering::Relaxed) + 1;
            let revoked = CancellationToken::new();
            let ingress_handle = if let (Some(grant_val), Some(session_ingress)) =
                (grant.as_ref(), self.session_turn_ingress.as_ref())
            {
                let handle = IngressCapabilityHandle::new(
                    Arc::clone(session_ingress),
                    self.host_id.clone(),
                    self.generation.id().to_owned(),
                    next_gen,
                    bound_route_id,
                    grant_val.clone(),
                    revoked.clone(),
                    self.generation.retired_token(),
                );
                ingress_handles.insert(grant_val.ingress_id.clone(), handle.clone());
                Some(handle)
            } else {
                None
            };
            slug_routes.insert(
                slug,
                BoundRouteEntry {
                    bound_route_id,
                    route_generation: next_gen,
                    access: effective_access,
                    ingress_id,
                    grant,
                    ingress_handle,
                    revoked,
                },
            );
        }

        let mut authenticated_prefixes = BTreeMap::new();
        for prefix in requested_prefixes {
            if let Some(existing) = previous.authenticated_prefixes.get(&prefix) {
                preserved_ids.insert(existing.bound_route_id);
                authenticated_prefixes.insert(prefix, existing.clone());
                continue;
            }
            let bound_route_id = self.route_id_seq.fetch_add(1, Ordering::Relaxed) + 1;
            authenticated_prefixes.insert(
                prefix,
                BoundRouteEntry {
                    bound_route_id,
                    route_generation: next_gen,
                    access: PluginRouteAccess::OwnerOnly,
                    ingress_id: None,
                    grant: None,
                    ingress_handle: None,
                    revoked: CancellationToken::new(),
                },
            );
        }

        let new_snap = Arc::new(RouteSnapshot {
            slug_routes,
            authenticated_prefixes,
        });
        {
            let mut guard = self
                .snapshot
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = new_snap;
        }
        // Immediately revoke only removed or policy-changed route entries while leaving unchanged
        // routes and their in-flight requests/async ingress tokens intact.
        for entry in previous.slug_routes.values() {
            if !preserved_ids.contains(&entry.bound_route_id) {
                entry.revoked.cancel();
            }
        }
        for entry in previous.authenticated_prefixes.values() {
            if !preserved_ids.contains(&entry.bound_route_id) {
                entry.revoked.cancel();
            }
        }
        if let Some(router) = &self.reverse_router {
            router.replace_ingress_handles(ingress_handles);
        }
        Ok(next_gen)
    }

    fn current_snapshot(&self) -> Arc<RouteSnapshot> {
        self.snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Resolves `path` atomically against the current immutable `RouteSnapshot`.
    pub fn resolve_dispatch(&self, path: &str) -> Result<ResolvedPluginDispatch> {
        let snap = self.current_snapshot();
        if let Some(rest) = path.strip_prefix(&self.plugins_http_prefix) {
            let (slug, tail) = match rest.split_once('/') {
                Some((slug, tail)) => (slug, tail),
                None => (rest, ""),
            };
            if slug.is_empty() {
                return Err(ApiError::Invalid("missing plugin slug".into()));
            }
            let entry = snap
                .slug_routes
                .get(slug)
                .ok_or(ApiError::UnknownOperation)?;
            return Ok(ResolvedPluginDispatch {
                bound_route_id: entry.bound_route_id,
                host_generation: self.generation.id().to_owned(),
                route_generation: entry.route_generation,
                plugin_slug: slug.to_owned(),
                subpath: format!("/{tail}"),
                access: entry.access,
                ingress_id: entry.ingress_id.clone(),
                route_revoked: entry.revoked.clone(),
            });
        }
        // Longest-prefix match against operator-admitted extra authenticated prefixes (e.g. `/sidebar`).
        let mut best: Option<(&str, &BoundRouteEntry)> = None;
        for (pfx, entry) in &snap.authenticated_prefixes {
            if path == pfx
                || path
                    .strip_prefix(pfx.as_str())
                    .is_some_and(|tail| tail.starts_with('/'))
            {
                if best.is_none_or(|(b, _)| pfx.len() > b.len()) {
                    best = Some((pfx.as_str(), entry));
                }
            }
        }
        let (pfx, entry) = best.ok_or(ApiError::UnknownOperation)?;
        let tail = path.strip_prefix(pfx).unwrap_or("");
        let subpath = if tail.is_empty() {
            "/".to_owned()
        } else {
            tail.to_owned()
        };
        Ok(ResolvedPluginDispatch {
            bound_route_id: entry.bound_route_id,
            host_generation: self.generation.id().to_owned(),
            route_generation: entry.route_generation,
            plugin_slug: pfx.to_owned(),
            subpath,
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
            .clone()
            .try_acquire_owned()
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
        let snap = self.current_snapshot();
        snap.authenticated_prefixes.keys().any(|pfx| {
            path == pfx
                || path
                    .strip_prefix(pfx.as_str())
                    .is_some_and(|tail| tail.starts_with('/'))
        })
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
        mut socket: ApplicationWebSocket,
    ) {
        let Some(dispatch) = context
            .bound_route
            .as_ref()
            .and_then(|b| b.downcast_ref::<ResolvedPluginDispatch>())
            .cloned()
        else {
            let _ = socket.close().await;
            return;
        };
        if dispatch.route_revoked.is_cancelled() {
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Restart,
                    reason: "service restart".into(),
                })))
                .await;
            let _ = socket.close().await;
            return;
        }
        let Ok(_ws_permit) = self.ws_slots.clone().try_acquire_owned() else {
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Again,
                    reason: "plugin websocket capacity exhausted".into(),
                })))
                .await;
            let _ = socket.close().await;
            return;
        };
        let Ok(_drain_guard) = self.generation.enter_stream_or_upgrade() else {
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Restart,
                    reason: "service restart".into(),
                })))
                .await;
            let _ = socket.close().await;
            return;
        };

        let (ws_id, mut outbound_rx) = self.ws_hub.register();
        let retired = self.generation.retired_token();
        let headers: Vec<(String, String)> = parts
            .headers
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|s| (k.as_str().to_owned(), s.to_owned()))
            })
            .collect();

        // Notify child of open socket (best-effort for minimal peers that only handle `plugin_host.ws_frame`).
        let _ = self
            .generation
            .peer()
            .request(
                "plugin_host.ws_open",
                json!({
                    "ws_id": ws_id,
                    "plugin": dispatch.plugin_slug,
                    "path": dispatch.subpath,
                    "query": parts.uri.query(),
                    "headers": headers,
                    "is_owner": context.is_owner(),
                    "bound_route_id": dispatch.bound_route_id,
                    "route_generation": dispatch.route_generation,
                }),
                retired.child_token(),
            )
            .await;

        let (mut ws_sink, mut ws_stream) = socket.split();
        let close_signal = CancellationToken::new();
        let restart_flag = AtomicBool::new(false);
        let (reply_tx, mut reply_rx) = mpsc::channel::<WsServerCommand>(MAXIMUM_WS_OUTBOUND_QUEUE);

        // Writer and reader run concurrently via `tokio::join!` so outbound server pushes
        // (`plugin.ws.send`) never head-of-line block behind an in-flight `plugin_host.ws_frame` RPC.
        let writer = async {
            loop {
                tokio::select! {
                    biased;
                    () = context.retired.cancelled() => {
                        restart_flag.store(true, Ordering::Release);
                        close_signal.cancel();
                        break;
                    }
                    () = retired.cancelled() => {
                        restart_flag.store(true, Ordering::Release);
                        close_signal.cancel();
                        break;
                    }
                    () = dispatch.route_revoked.cancelled() => {
                        restart_flag.store(true, Ordering::Release);
                        close_signal.cancel();
                        break;
                    }
                    () = close_signal.cancelled() => break,
                    cmd = outbound_rx.recv() => {
                        match cmd {
                            Some(WsServerCommand::Text(text)) => {
                                if ws_sink.send(Message::Text(text.into())).await.is_err() {
                                    close_signal.cancel();
                                    break;
                                }
                            }
                            Some(WsServerCommand::Binary(bytes)) => {
                                if ws_sink.send(Message::Binary(bytes.into())).await.is_err() {
                                    close_signal.cancel();
                                    break;
                                }
                            }
                            Some(WsServerCommand::Close(code, reason)) => {
                                let _ = ws_sink.send(Message::Close(Some(CloseFrame {
                                    code: CloseCode::from(code),
                                    reason: reason.into(),
                                }))).await;
                                close_signal.cancel();
                                break;
                            }
                            None => {
                                close_signal.cancel();
                                break;
                            }
                        }
                    }
                    cmd = reply_rx.recv() => {
                        if let Some(WsServerCommand::Text(text)) = cmd
                            && ws_sink.send(Message::Text(text.into())).await.is_err()
                        {
                            close_signal.cancel();
                            break;
                        }
                    }
                }
            }
        };

        let reader = async {
            loop {
                let msg = tokio::select! {
                    biased;
                    () = close_signal.cancelled() => break,
                    msg = ws_stream.next() => msg,
                };
                let Some(Ok(msg)) = msg else {
                    close_signal.cancel();
                    break;
                };
                match msg {
                    Message::Text(text) => {
                        let stop = close_signal.child_token();
                        let Ok(reply) = self
                            .generation
                            .peer()
                            .request(
                                "plugin_host.ws_frame",
                                json!({
                                    "ws_id": ws_id,
                                    "plugin": dispatch.plugin_slug,
                                    "path": dispatch.subpath,
                                    "text": text.as_str(),
                                }),
                                stop,
                            )
                            .await
                        else {
                            close_signal.cancel();
                            break;
                        };
                        if let Some(reply_text) =
                            reply.get("reply_text").and_then(serde_json::Value::as_str)
                            && reply_tx
                                .send(WsServerCommand::Text(reply_text.to_owned()))
                                .await
                                .is_err()
                        {
                            close_signal.cancel();
                            break;
                        }
                    }
                    Message::Binary(bin) => {
                        let stop = close_signal.child_token();
                        if self
                            .generation
                            .peer()
                            .request(
                                "plugin_host.ws_frame",
                                json!({
                                    "ws_id": ws_id,
                                    "plugin": dispatch.plugin_slug,
                                    "path": dispatch.subpath,
                                    "binary_base64": base64::engine::general_purpose::STANDARD.encode(&bin),
                                }),
                                stop,
                            )
                            .await
                            .is_err()
                        {
                            close_signal.cancel();
                            break;
                        }
                    }
                    Message::Close(_) => {
                        close_signal.cancel();
                        break;
                    }
                    _ => {}
                }
            }
        };

        tokio::join!(writer, reader);

        let restart_close = restart_flag.load(Ordering::Acquire);
        self.ws_hub.unregister(&ws_id);
        if restart_close {
            let _ = ws_sink
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Restart,
                    reason: "service restart".into(),
                })))
                .await;
        }
        let _ = ws_sink.close().await;
        if !retired.is_cancelled() {
            let _ = tokio::time::timeout(
                Duration::from_millis(200),
                self.generation.peer().request(
                    "plugin_host.ws_close",
                    json!({
                        "ws_id": ws_id,
                        "plugin": dispatch.plugin_slug,
                        "path": dispatch.subpath,
                        "restart": restart_close,
                    }),
                    retired.child_token(),
                ),
            )
            .await;
        }
    }
}
