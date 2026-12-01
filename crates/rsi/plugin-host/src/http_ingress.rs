//! Authenticated HTTP, Webhook, and WebSocket ingress under `/plugins-http/<host_id>/<plugin_slug>`.

use crate::drain::HostGeneration;
use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderName, HeaderValue, Response, StatusCode};
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationWebSocket, application_body_bytes,
};
use rsi_api_protocol::{ApiError, Result};
use rsi_extension::{Error as ExtensionError, Handler};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;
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
    /// Public webhook route: `Cookie` stripped, `1 MiB` body cap, `16 req/min` per IP.
    PublicWebhook,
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

/// Bounded `/plugins-http/<host_id>/<plugin_slug>` handler forwarding to a [`HostGeneration`].
#[derive(Debug)]
pub struct PluginHttpIngress {
    host_id: String,
    generation: Arc<HostGeneration>,
    body_store: Arc<PluginBodyStore>,
    routes: BTreeMap<String, PluginRouteAccess>,
    http_slots: Arc<Semaphore>,
    ws_slots: Arc<Semaphore>,
    webhook_limiter: WebhookRateLimiter,
}

impl PluginHttpIngress {
    /// Creates an ingress handler for `host_id` with static per-slug route access policies.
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

    /// Creates an ingress handler sharing `body_store` with the underlying `rsi_extension::Connection`.
    #[must_use]
    pub fn with_body_store(
        host_id: impl Into<String>,
        generation: Arc<HostGeneration>,
        body_store: Arc<PluginBodyStore>,
        routes: BTreeMap<String, PluginRouteAccess>,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            generation,
            body_store,
            routes,
            http_slots: Arc::new(Semaphore::new(MAXIMUM_PLUGIN_HTTP_CONCURRENCY)),
            ws_slots: Arc::new(Semaphore::new(MAXIMUM_PLUGIN_WS_CONCURRENCY)),
            webhook_limiter: WebhookRateLimiter::default(),
        }
    }

    /// Borrows the request-scoped [`PluginBodyStore`] backing `plugin.body.read`.
    #[must_use]
    pub fn body_store(&self) -> &Arc<PluginBodyStore> {
        &self.body_store
    }

    /// Returns `true` only when `path` resolves to an active `PublicWebhook` route on this host.
    #[must_use]
    pub fn is_public_webhook(&self, path: &str) -> bool {
        matches!(
            self.resolve_route(path),
            Ok((_, _, PluginRouteAccess::PublicWebhook))
        )
    }

    fn resolve_route<'a>(&self, path: &'a str) -> Result<(&'a str, &'a str, PluginRouteAccess)> {
        let prefix = format!("/plugins-http/{}/", self.host_id);
        let rest = path
            .strip_prefix(&prefix)
            .ok_or_else(|| ApiError::Invalid("unknown plugin HTTP prefix".into()))?;
        let (slug, tail) = match rest.split_once('/') {
            Some((slug, tail)) => (slug, tail),
            None => (rest, ""),
        };
        if slug.is_empty() {
            return Err(ApiError::Invalid("missing plugin slug".into()));
        }
        let access = self
            .routes
            .get(slug)
            .copied()
            .ok_or(ApiError::UnknownOperation)?;
        Ok((slug, tail, access))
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

    /// Forwards one pre-collected HTTP request, enforcing access policy, `Cookie` stripping, body caps, and rate limits.
    #[allow(clippy::too_many_lines)]
    pub async fn forward_http(
        &self,
        is_owner: bool,
        peer: Option<SocketAddr>,
        parts: &http::request::Parts,
        raw_body: Bytes,
        retired: &CancellationToken,
    ) -> Result<Response<ApplicationBody>> {
        let (slug, tail, access) = self.resolve_route(parts.uri.path())?;
        let _http_permit = self
            .http_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let _drain_guard = self
            .generation
            .enter_stream_or_upgrade()
            .map_err(|_| ApiError::ShuttingDown)?;

        match access {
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

        let max_body = if access == PluginRouteAccess::PublicWebhook {
            MAXIMUM_WEBHOOK_BODY_BYTES
        } else {
            MAXIMUM_PLUGIN_HTTP_BODY_BYTES
        };
        if raw_body.len() > max_body {
            return Err(ApiError::Invalid(
                "plugin HTTP body exceeds route ceiling".into(),
            ));
        }

        let mut headers = Vec::new();
        for (name, val) in &parts.headers {
            if access == PluginRouteAccess::PublicWebhook && name == http::header::COOKIE {
                continue;
            }
            if let Ok(s) = val.to_str() {
                headers.push((name.as_str().to_owned(), s.to_owned()));
            }
        }

        let mut staged_guard: Option<StagedPluginBody> = None;
        let payload = if raw_body.len() <= INLINE_PLUGIN_HTTP_BODY_BYTES {
            json!({
                "plugin": slug,
                "method": parts.method.as_str(),
                "path": format!("/{tail}"),
                "query": parts.uri.query(),
                "headers": headers,
                "is_owner": is_owner && access != PluginRouteAccess::PublicWebhook,
                "body_base64": base64::engine::general_purpose::STANDARD.encode(&raw_body),
            })
        } else {
            let staged = self.body_store.stage(raw_body);
            let descriptor = json!({
                "token": staged.token(),
                "bytes": staged.bytes(),
            });
            staged_guard = Some(staged);
            json!({
                "plugin": slug,
                "method": parts.method.as_str(),
                "path": format!("/{tail}"),
                "query": parts.uri.query(),
                "headers": headers,
                "is_owner": is_owner && access != PluginRouteAccess::PublicWebhook,
                "body_paged": descriptor,
            })
        };

        let stop = retired.child_token();
        let reply = self
            .generation
            .peer()
            .request("plugin_host.http_request", payload, stop.clone())
            .await
            .map_err(|e| ApiError::Backend(e.to_string()));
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
}

#[async_trait]
impl ApplicationHandler for PluginHttpIngress {
    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>> {
        let (_slug, _tail, access) = self.resolve_route(parts.uri.path())?;
        let max_body = if access == PluginRouteAccess::PublicWebhook {
            MAXIMUM_WEBHOOK_BODY_BYTES
        } else {
            MAXIMUM_PLUGIN_HTTP_BODY_BYTES
        };
        let raw_body = body.collect_bytes(max_body).await?;
        self.forward_http(
            context.is_owner,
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
        parts: &http::request::Parts,
    ) -> Result<HeaderMap> {
        let (_slug, _tail, access) = self.resolve_route(parts.uri.path())?;
        if access == PluginRouteAccess::PublicWebhook {
            return Err(ApiError::Invalid(
                "public webhook routes cannot upgrade to WebSocket".into(),
            ));
        }
        if access == PluginRouteAccess::OwnerOnly && !context.is_owner {
            return Err(ApiError::Unauthorized);
        }
        if !self.generation.is_desired_active() {
            return Err(ApiError::ShuttingDown);
        }
        Ok(HeaderMap::new())
    }

    async fn handle_websocket(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        mut socket: ApplicationWebSocket,
    ) {
        let Ok((slug, tail, _access)) = self.resolve_route(parts.uri.path()) else {
            return;
        };
        let Ok(_ws_permit) = self.ws_slots.clone().try_acquire_owned() else {
            let _ = socket.close().await;
            return;
        };
        let Ok(_drain_guard) = self.generation.enter_stream_or_upgrade() else {
            let _ = socket.close().await;
            return;
        };
        let retired = self.generation.retired_token();
        loop {
            tokio::select! {
                biased;
                () = context.retired.cancelled() => break,
                () = retired.cancelled() => break,
                msg = socket.next() => {
                    let Some(Ok(msg)) = msg else { break };
                    match msg {
                        Message::Text(text) => {
                            let stop = retired.child_token();
                            let Ok(reply) = self.generation.peer().request(
                                "plugin_host.ws_frame",
                                json!({
                                    "plugin": slug,
                                    "path": format!("/{tail}"),
                                    "text": text.as_str(),
                                }),
                                stop,
                            ).await else { break };
                            if let Some(reply_text) = reply.get("reply_text").and_then(serde_json::Value::as_str)
                                && socket.send(Message::Text(reply_text.to_owned().into())).await.is_err()
                            {
                                break;
                            }
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
            }
        }
        let _ = socket.close().await;
    }
}
