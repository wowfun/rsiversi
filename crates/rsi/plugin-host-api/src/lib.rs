//! Thin versioned wire contract (`rsi-plugin-host-api` v1) enforcing default-deny
//! owner authorization in Rust before dispatching to an active `rsi.plugin.host` generation.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiDispatchContract, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar,
    ApiRegistrarContract, ApiRegistration, ApiResponseCapacity, ApiStream, CallOrigin,
    DeviceAdministration, DeviceAdministrationContract, OperationAccess, OperationClass,
    OperationEffect, OperationId, OperationSpec, ProtocolDescriptor, RequestEncoding, Result,
    RetainedBytes,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, MetaError, PluginFactory, PreparedActivation,
};
use rsi_plugin_host::{
    PluginHostRuntime, PluginHostRuntimeContract, PluginStreamEvent, RequestHandleTable,
    RequestScopedHandle,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Maximum encoded request size accepted by `plugin-host/query/1` and `plugin-host/invoke/1`.
pub const MAXIMUM_PLUGIN_API_REQUEST_BYTES: usize = 256 * 1024;
/// Maximum encoded response size returned by `plugin-host/query/1` and `plugin-host/invoke/1`.
pub const MAXIMUM_PLUGIN_API_RESPONSE_BYTES: usize = 1024 * 1024;
/// Maximum encoded size for a single `plugin-host/observe/1` stream item.
pub const MAXIMUM_PLUGIN_OBSERVE_EVENT_BYTES: usize = 256 * 1024;
/// Default finite RPC timeout for child `plugin_host.api_*` calls.
const API_CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Handshake timeout when opening an observation stream in the child process.
const OBSERVE_OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Best-effort timeout when notifying the child that an observation stream closed.
const OBSERVE_CLOSE_TIMEOUT: Duration = Duration::from_millis(200);

/// Wire contract descriptor (`rsi-plugin-host-api` v1).
#[must_use]
pub fn protocol_descriptor() -> ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

/// Finite query or mutation request forwarded to the active plugin host runtime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostRequest {
    /// Bounded logical endpoint identifier (`1..=128` ASCII `[a-zA-Z0-9._/:-]`, no `..`).
    pub endpoint: String,
    /// Structured JSON payload forwarded to the endpoint.
    #[serde(default)]
    pub payload: Value,
    /// Optional target session identifier for session-scoped endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

impl PluginHostRequest {
    /// Validates request endpoint and optional session bounds.
    pub fn validate(&self) -> Result<()> {
        validate_route_token("endpoint", &self.endpoint)?;
        if let Some(sid) = &self.session_id
            && (sid.is_empty() || sid.len() > 128 || sid.chars().any(char::is_control))
        {
            return Err(ApiError::Invalid("invalid session_id".into()));
        }
        Ok(())
    }
}

/// Pure observation subscription request bound to `(caller, host_generation)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostObserve {
    /// Bounded observation topic identifier (`1..=128` ASCII `[a-zA-Z0-9._/:-]`, no `..`).
    pub topic: String,
    /// Optional structured filter payload.
    #[serde(default)]
    pub payload: Value,
    /// Optional opaque resume cursor (observation resume only; never replays mutations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

impl PluginHostObserve {
    /// Validates topic and optional cursor bounds.
    pub fn validate(&self) -> Result<()> {
        validate_route_token("topic", &self.topic)?;
        if let Some(cursor) = &self.cursor
            && (cursor.len() > 256 || cursor.chars().any(char::is_control))
        {
            return Err(ApiError::Invalid("invalid observe cursor".into()));
        }
        Ok(())
    }
}

/// Finite reply envelope returned by `plugin-host/query/1` and `plugin-host/invoke/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostReply {
    /// Active host generation identifier that processed this request.
    pub host_generation: String,
    /// Endpoint response payload.
    pub result: Value,
}

/// Observation event emitted on `plugin-host/observe/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHostObserveEvent {
    /// Active host generation identifier that emitted this event.
    pub host_generation: String,
    /// Event payload.
    pub event: Value,
}

fn validate_route_token(kind: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || value.contains("..")
        || value.starts_with('/')
        || value.ends_with('/')
        || !value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':')
        })
    {
        return Err(ApiError::Invalid(format!(
            "invalid plugin-host {kind} `{value}`"
        )));
    }
    Ok(())
}

/// Exact operation specs registered by [`PluginHostApi`] (`query`, `invoke`, `observe`).
#[must_use]
pub fn operations() -> [OperationSpec; 3] {
    let protocol = protocol_descriptor();
    [
        OperationSpec {
            protocol: protocol.clone(),
            id: OperationId::new("plugin-host", "query", 1).expect("constant operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: OperationEffect::Read,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: MAXIMUM_PLUGIN_API_REQUEST_BYTES,
            maximum_response_bytes: MAXIMUM_PLUGIN_API_RESPONSE_BYTES,
        },
        OperationSpec {
            protocol: protocol.clone(),
            id: OperationId::new("plugin-host", "invoke", 1).expect("constant operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: OperationEffect::Mutation,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: MAXIMUM_PLUGIN_API_REQUEST_BYTES,
            maximum_response_bytes: MAXIMUM_PLUGIN_API_RESPONSE_BYTES,
        },
        OperationSpec {
            protocol,
            id: OperationId::new("plugin-host", "observe", 1).expect("constant operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Subscription,
            effect: OperationEffect::Read,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: MAXIMUM_PLUGIN_API_REQUEST_BYTES,
            maximum_response_bytes: MAXIMUM_PLUGIN_OBSERVE_EVENT_BYTES,
        },
    ]
}

fn caller_is_owner(
    administration: &dyn DeviceAdministration,
    browser_slot: &str,
    context: &ApiContext,
) -> Result<bool> {
    let credential = context.credential_origin();
    match &credential {
        CallOrigin::Local => Ok(true),
        CallOrigin::Ingress(_) => Ok(false),
        CallOrigin::Device(device) => {
            if device.revoked.is_cancelled() {
                return Err(ApiError::Unauthorized);
            }
            administration.owns_managed_slot(browser_slot, &credential)
        }
    }
}

struct RequestHandleGuard {
    table: Arc<RequestHandleTable>,
    request_id: String,
    cancel: CancellationToken,
}

impl Drop for RequestHandleGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.table.remove(&self.request_id);
    }
}

struct StreamUnregisterGuard {
    runtime: Arc<PluginHostRuntime>,
    stream_id: String,
    notify_close: bool,
}

impl Drop for StreamUnregisterGuard {
    fn drop(&mut self) {
        self.runtime
            .reverse_router
            .stream_hub()
            .unregister(&self.stream_id);
        let retired = self.runtime.generation.retired_token();
        if self.notify_close
            && !retired.is_cancelled()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let generation = Arc::clone(&self.runtime.generation);
            let stream_id = self.stream_id.clone();
            handle.spawn(async move {
                let _ = tokio::time::timeout(
                    OBSERVE_CLOSE_TIMEOUT,
                    generation.peer().request(
                        "plugin_host.api_observe_close",
                        json!({ "stream_id": stream_id }),
                        retired.child_token(),
                    ),
                )
                .await;
            });
        }
    }
}

fn fresh_request_id(host_generation: &str) -> Result<String> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| ApiError::Backend("request id entropy unavailable".into()))?;
    Ok(format!("phreq-{}-{}", host_generation, hex::encode(nonce)))
}

#[derive(Clone, Copy, Debug)]
enum OpMode {
    Query,
    Invoke,
    Observe,
}

#[derive(Debug)]
enum RuntimeLookup {
    Dynamic(Context),
    #[cfg(test)]
    Static(Arc<PluginHostRuntime>),
}

impl RuntimeLookup {
    fn current(&self) -> Option<Arc<PluginHostRuntime>> {
        match self {
            Self::Dynamic(ctx) => ctx.lookup_local::<PluginHostRuntimeContract>(),
            #[cfg(test)]
            Self::Static(rt) => Some(Arc::clone(rt)),
        }
    }

    fn dispatch(&self) -> Option<Arc<dyn rsi_api_protocol::ApiDispatch>> {
        match self {
            Self::Dynamic(ctx) => ctx.lookup_local::<ApiDispatchContract>(),
            #[cfg(test)]
            Self::Static(_) => None,
        }
    }
}

#[derive(Debug)]
struct PluginHostOpHandler {
    mode: OpMode,
    runtime: RuntimeLookup,
    administration: Arc<dyn DeviceAdministration>,
    browser_slot: &'static str,
    #[cfg(test)]
    explicit_dispatch: Option<Arc<dyn rsi_api_protocol::ApiDispatch>>,
}

impl PluginHostOpHandler {
    fn resolve_dispatch(&self) -> Option<Arc<dyn rsi_api_protocol::ApiDispatch>> {
        #[cfg(test)]
        if let Some(dispatch) = &self.explicit_dispatch {
            return Some(Arc::clone(dispatch));
        }
        self.runtime.dispatch()
    }

    fn register_request_handle(
        &self,
        runtime: &PluginHostRuntime,
        context: &ApiContext,
        is_owner: bool,
    ) -> Result<(String, Option<RequestHandleGuard>, CancellationToken)> {
        let request_id = fresh_request_id(runtime.generation.id())?;
        let cancel = runtime.generation.retired_token().child_token();
        let browser_owner = is_owner
            .then(|| match context.credential_origin() {
                CallOrigin::Device(dev) => Some(dev.id),
                CallOrigin::Local | CallOrigin::Ingress(_) => None,
            })
            .flatten();
        let guard = self.resolve_dispatch().map(|dispatch| {
            let handle = RequestScopedHandle::new(
                dispatch,
                context.credential_origin(),
                browser_owner,
                cancel.clone(),
            );
            runtime
                .reverse_router
                .request_handles()
                .insert(request_id.clone(), handle);
            RequestHandleGuard {
                table: Arc::clone(runtime.reverse_router.request_handles()),
                request_id: request_id.clone(),
                cancel: cancel.clone(),
            }
        });
        Ok((request_id, guard, cancel))
    }

    async fn invoke_unary(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
        is_owner: bool,
        is_mutation: bool,
    ) -> Result<ApiOutput> {
        if is_mutation && !is_owner {
            return Err(ApiError::Unauthorized);
        }
        let req: PluginHostRequest = serde_json::from_slice(input.as_bytes()).map_err(|_| {
            ApiError::Invalid(if is_mutation {
                "invalid plugin-host invoke request".into()
            } else {
                "invalid plugin-host query request".into()
            })
        })?;
        req.validate()?;
        let runtime = self.runtime.current().ok_or_else(|| {
            if !is_owner {
                ApiError::Unauthorized
            } else {
                ApiError::Unavailable
            }
        })?;
        if !is_mutation && !is_owner && !runtime.public_read_endpoints.contains(&req.endpoint) {
            return Err(ApiError::Unauthorized);
        }
        let _call_guard = runtime
            .generation
            .enter_fresh_call()
            .map_err(|_| ApiError::ShuttingDown)?;
        let (request_id, _handle_guard, cancel) =
            self.register_request_handle(&runtime, &context, is_owner)?;
        let host_generation = runtime.generation.id().to_owned();
        let rpc_method = if is_mutation {
            "plugin_host.api_invoke"
        } else {
            "plugin_host.api_query"
        };
        let rpc_fut = runtime.generation.peer().request(
            rpc_method,
            json!({
                "request_id": request_id,
                "host_generation": host_generation,
                "endpoint": req.endpoint,
                "payload": req.payload,
                "session_id": req.session_id,
                "is_owner": is_owner,
            }),
            cancel.clone(),
        );
        let rpc_reply = if is_mutation {
            tokio::time::timeout(API_CALL_TIMEOUT, rpc_fut)
                .await
                .map_err(|_| ApiError::OutcomeUnknown)?
                .map_err(|err| ApiError::Backend(err.to_string()))?
        } else {
            let caller_revoked = context.origin.revoked_token().cloned();
            tokio::select! {
                biased;
                () = async {
                    if let Some(tok) = caller_revoked {
                        tok.cancelled().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    cancel.cancel();
                    return Err(ApiError::Unauthorized);
                }
                res = tokio::time::timeout(API_CALL_TIMEOUT, rpc_fut) => {
                    res.map_err(|_| ApiError::Unavailable)?
                        .map_err(|err| ApiError::Backend(err.to_string()))?
                }
            }
        };
        let reservation = output.into_finite()?;
        let reply = PluginHostReply {
            host_generation,
            result: rpc_reply,
        };
        Ok(ApiOutput::Reply(ApiMessage {
            json: reservation.encode(&reply)?,
            binary: None,
        }))
    }
}

#[async_trait]
impl ApiHandler for PluginHostOpHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        if context.origin.is_revoked() {
            return Err(ApiError::Unauthorized);
        }
        let is_owner = caller_is_owner(self.administration.as_ref(), self.browser_slot, &context)?;

        match self.mode {
            OpMode::Invoke => {
                self.invoke_unary(context, input, output, is_owner, true)
                    .await
            }
            OpMode::Query => {
                self.invoke_unary(context, input, output, is_owner, false)
                    .await
            }
            OpMode::Observe => {
                let req: PluginHostObserve = serde_json::from_slice(input.as_bytes())
                    .map_err(|_| ApiError::Invalid("invalid plugin-host observe request".into()))?;
                req.validate()?;
                let runtime = self.runtime.current().ok_or_else(|| {
                    if !is_owner {
                        ApiError::Unauthorized
                    } else {
                        ApiError::Unavailable
                    }
                })?;
                // Default-deny: management / install-log topics require owner BEFORE touching child!
                if !is_owner && !runtime.public_observe_topics.contains(&req.topic) {
                    return Err(ApiError::Unauthorized);
                }
                let ApiResponseCapacity::Subscription { budget, maximum } = output else {
                    return Err(ApiError::Invalid(
                        "plugin-host observe requires subscription capacity".into(),
                    ));
                };
                let drain_guard = runtime
                    .generation
                    .enter_stream_or_upgrade()
                    .map_err(|_| ApiError::ShuttingDown)?;
                let (stream_id, mut rx) = runtime.reverse_router.stream_hub().register()?;
                let mut unregister = StreamUnregisterGuard {
                    runtime: Arc::clone(&runtime),
                    stream_id: stream_id.clone(),
                    notify_close: false,
                };
                let host_generation = runtime.generation.id().to_owned();
                let retired = runtime.generation.retired_token();
                let mut open_reply = tokio::time::timeout(
                    OBSERVE_OPEN_TIMEOUT,
                    runtime.generation.peer().request(
                        "plugin_host.api_observe_open",
                        json!({
                            "stream_id": stream_id,
                            "host_generation": host_generation,
                            "topic": req.topic,
                            "payload": req.payload,
                            "cursor": req.cursor,
                            "is_owner": is_owner,
                        }),
                        retired.child_token(),
                    ),
                )
                .await
                .map_err(|_| ApiError::Unavailable)?
                .map_err(|err| ApiError::Backend(err.to_string()))?;

                let closed_on_open = open_reply
                    .get("done")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                // Once opened without `done: true`, dropping the stream (including early client
                // disconnect or oversized initial event) always notifies `plugin_host.api_observe_close`.
                unregister.notify_close = !closed_on_open;
                let initial_events: Vec<Value> = open_reply
                    .get_mut("initial_events")
                    .and_then(Value::as_array_mut)
                    .map(std::mem::take)
                    .unwrap_or_default();
                let caller_revoked = context.origin.revoked_token().cloned();
                let retiring = context.retiring.clone();

                let stream = async_stream::stream! {
                    let _drain = drain_guard;
                    let _unreg = unregister;
                    for ev in initial_events {
                        let envelope = PluginHostObserveEvent {
                            host_generation: host_generation.clone(),
                            event: ev,
                        };
                        match budget.encode(&envelope, maximum) {
                            Ok(encoded) => yield Ok(ApiMessage { json: encoded, binary: None }),
                            Err(err) => {
                                yield Err(err);
                                return;
                            }
                        }
                    }
                    if closed_on_open {
                        return;
                    }
                    loop {
                        let item = tokio::select! {
                            biased;
                            () = retiring.cancelled() => {
                                yield Err(ApiError::ShuttingDown);
                                break;
                            }
                            () = retired.cancelled() => {
                                yield Err(ApiError::ShuttingDown);
                                break;
                            }
                            () = async {
                                if let Some(tok) = &caller_revoked {
                                    tok.cancelled().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => {
                                yield Err(ApiError::Unauthorized);
                                break;
                            }
                            next = rx.recv() => next,
                        };
                        match item {
                            Some(PluginStreamEvent::Item(ev)) => {
                                let envelope = PluginHostObserveEvent {
                                    host_generation: host_generation.clone(),
                                    event: ev,
                                };
                                match budget.encode(&envelope, maximum) {
                                    Ok(encoded) => yield Ok(ApiMessage { json: encoded, binary: None }),
                                    Err(err) => {
                                        yield Err(err);
                                        break;
                                    }
                                }
                            }
                            Some(PluginStreamEvent::End) | None => break,
                        }
                    }
                };
                Ok(ApiOutput::Stream(ApiStream::new(stream)))
            }
        }
    }
}

/// Active `rsi-plugin-host-api` v1 registrations.
#[derive(Debug)]
pub struct PluginHostApi {
    registrations: [ApiRegistration; 3],
}

impl PluginHostApi {
    #[cfg(test)]
    fn register_static(
        registrar: &dyn ApiRegistrar,
        administration: Arc<dyn DeviceAdministration>,
        browser_slot: &'static str,
        runtime: Arc<PluginHostRuntime>,
        dispatch: Option<Arc<dyn rsi_api_protocol::ApiDispatch>>,
    ) -> Result<Self> {
        let [query_spec, invoke_spec, observe_spec] = operations();
        let make = |mode| {
            Arc::new(PluginHostOpHandler {
                mode,
                runtime: RuntimeLookup::Static(Arc::clone(&runtime)),
                administration: Arc::clone(&administration),
                browser_slot,
                explicit_dispatch: dispatch.clone(),
            })
        };
        Ok(Self {
            registrations: [
                registrar.register(query_spec, make(OpMode::Query))?,
                registrar.register(invoke_spec, make(OpMode::Invoke))?,
                registrar.register(observe_spec, make(OpMode::Observe))?,
            ],
        })
    }

    fn register_dynamic(
        registrar: &dyn ApiRegistrar,
        administration: Arc<dyn DeviceAdministration>,
        browser_slot: &'static str,
        context: Context,
    ) -> Result<Self> {
        let [query_spec, invoke_spec, observe_spec] = operations();
        let make = |mode| {
            Arc::new(PluginHostOpHandler {
                mode,
                runtime: RuntimeLookup::Dynamic(context.clone()),
                administration: Arc::clone(&administration),
                browser_slot,
                #[cfg(test)]
                explicit_dispatch: None,
            })
        };
        Ok(Self {
            registrations: [
                registrar.register(query_spec, make(OpMode::Query))?,
                registrar.register(invoke_spec, make(OpMode::Invoke))?,
                registrar.register(observe_spec, make(OpMode::Observe))?,
            ],
        })
    }

    /// Withdraws all three registrations and drains active calls/streams.
    pub async fn close(self) {
        let [query, invoke, observe] = self.registrations;
        tokio::join!(query.close(), invoke.close(), observe.close());
    }
}

/// Standard Service-scope plugin factory registering `rsi-plugin-host-api` v1.
#[derive(Clone, Debug)]
pub struct PluginHostApiFactory {
    /// Managed browser slot name used by `DeviceAdministration::owns_managed_slot`.
    pub browser_slot: &'static str,
}

#[async_trait]
impl PluginFactory for PluginHostApiFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "rsi.plugin.host.api accepts null configuration".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<DeviceAdministrationContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let administration = plan.local::<DeviceAdministrationContract>()?;
        let api = PluginHostApi::register_dynamic(
            registrar.as_ref(),
            administration,
            self.browser_slot,
            plan.context().clone(),
        )
        .map_err(|err| MetaError::Activation(err.to_string()))?;
        plan.defer(
            "close rsi-plugin-host-api registrations",
            Box::new(move || {
                Box::pin(async move {
                    api.close().await;
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::TryStreamExt as _;
    use rsi_api::ApiRegistry;
    use rsi_api_protocol::{
        ApiDispatch as _, AuthenticatedDevice, CallShape, DeviceId, DeviceRecord,
        IngressPrincipal, OperationCall, OperationKey, RegisteredDevice,
    };
    use rsi_credentials_protocol::{
        CredentialRef, CredentialSource, CredentialsResolve, ResolvedCredential, SecretValue,
    };
    use rsi_extension::{Handler as _, RequestFailure};
    use rsi_plugin_host::{
        HostGeneration, HostPeer, HostReverseRouter, PluginBodyStore, PluginWsHub,
    };
    use std::{
        collections::BTreeSet,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[derive(Debug)]
    struct StubAdmin {
        owner_id: DeviceId,
    }

    #[async_trait]
    impl DeviceAdministration for StubAdmin {
        async fn register(&self, _label: &str) -> Result<RegisteredDevice> {
            Err(ApiError::Unavailable)
        }
        fn managed_device(&self, slot: &str) -> Result<Option<DeviceId>> {
            Ok((slot == "browser").then(|| self.owner_id.clone()))
        }
        async fn revoke(&self, _id: &DeviceId) -> Result<bool> {
            Ok(false)
        }
        fn contains(&self, id: &DeviceId) -> Result<bool> {
            Ok(*id == self.owner_id)
        }
        fn list(&self, _omit_slot: Option<&str>) -> Result<Vec<DeviceRecord>> {
            Ok(Vec::new())
        }
    }

    #[derive(Debug)]
    struct CountingPeer {
        calls: Arc<AtomicUsize>,
        close_calls: Arc<AtomicUsize>,
        router: Arc<HostReverseRouter>,
    }

    #[async_trait]
    impl HostPeer for CountingPeer {
        async fn request(
            &self,
            method: &str,
            payload: Value,
            _cancellation: CancellationToken,
        ) -> std::result::Result<Value, RequestFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match method {
                "plugin_host.api_invoke" | "plugin_host.api_query" => {
                    let req_id = payload["request_id"].as_str().unwrap_or_default().to_owned();
                    let active = self.router.request_handles().get(&req_id).is_some();
                    Ok(json!({
                        "endpoint": payload["endpoint"],
                        "is_owner": payload["is_owner"],
                        "request_id": req_id,
                        "handle_active_during_call": active,
                    }))
                }
                "plugin_host.api_observe_open" => {
                    let sid = payload["stream_id"].as_str().unwrap().to_owned();
                    if payload["topic"] == "pluginManager/holdOpen" {
                        return Ok(json!({
                            "initial_events": [{ "seq": 1, "kind": "snapshot" }],
                            "done": false,
                        }));
                    }
                    let router = Arc::clone(&self.router);
                    tokio::spawn(async move {
                        let _ = router
                            .call(
                                "plugin.stream.emit",
                                json!({ "stream_id": sid, "event": { "seq": 2, "kind": "log" } }),
                                CancellationToken::new(),
                            )
                            .await;
                        let _ = router
                            .call(
                                "plugin.stream.end",
                                json!({ "stream_id": sid }),
                                CancellationToken::new(),
                            )
                            .await;
                    });
                    Ok(json!({
                        "initial_events": [{ "seq": 1, "kind": "snapshot" }],
                        "done": false,
                    }))
                }
                "plugin_host.api_observe_close" => {
                    self.close_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "ok": true }))
                }
                _ => Ok(json!({ "ok": true })),
            }
        }

        async fn shutdown(&self) -> rsi_extension::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct StubCreds;
    #[async_trait]
    impl CredentialsResolve for StubCreds {
        async fn resolve(
            &self,
            reference: &CredentialRef,
        ) -> rsi_credentials_protocol::Result<ResolvedCredential> {
            Ok(ResolvedCredential {
                secret: SecretValue::new(format!("secret-for-{}", reference.account())).unwrap(),
                source: CredentialSource::File,
            })
        }
    }

    async fn call_op(
        registry: &Arc<ApiRegistry>,
        op_name: &str,
        shape: CallShape,
        origin: CallOrigin,
        browser_owner: Option<DeviceId>,
        body: Value,
    ) -> Result<ApiOutput> {
        let call = OperationCall {
            key: OperationKey {
                protocol: protocol_descriptor(),
                id: OperationId::new("plugin-host", op_name, 1).unwrap(),
            },
            shape,
        };
        let invocation = registry.admit_with_browser_owner(&call, origin, browser_owner)?;
        let raw = serde_json::to_vec(&body).unwrap();
        let bytes = invocation.input_budget().copy(&raw)?;
        invocation.invoke(bytes).await
    }

    #[tokio::test]
    async fn default_deny_blocks_paired_non_owner_and_ingress_before_child_and_fences_credentials() {
        let rt = rsi_meta::Runtime::default();
        let registry = Arc::new(ApiRegistry::new(rt.execution().clone()));
        let owner_id = DeviceId::from_bytes([1; 16]);
        let paired_id = DeviceId::from_bytes([2; 16]);
        let admin: Arc<dyn DeviceAdministration> = Arc::new(StubAdmin {
            owner_id: owner_id.clone(),
        });

        let router = Arc::new(HostReverseRouter::with_credentials(
            Arc::new(PluginBodyStore::default()),
            Arc::new(PluginWsHub::default()),
            Some(Arc::new(StubCreds)),
            BTreeSet::from([CredentialRef::new("ext.allowed", "api-key").unwrap()]),
        ));
        let child_calls = Arc::new(AtomicUsize::new(0));
        let close_calls = Arc::new(AtomicUsize::new(0));
        let peer = Arc::new(CountingPeer {
            calls: Arc::clone(&child_calls),
            close_calls: Arc::clone(&close_calls),
            router: Arc::clone(&router),
        });
        let generation = HostGeneration::new("gen-api-1", peer, 1, vec![]);
        let host_runtime = Arc::new(PluginHostRuntime {
            generation,
            reverse_router: Arc::clone(&router),
            public_read_endpoints: BTreeSet::from(["catalog/list".to_owned()]),
            public_observe_topics: BTreeSet::new(),
        });

        let _api = PluginHostApi::register_static(
            registry.as_ref(),
            admin,
            "browser",
            host_runtime,
            Some(registry.clone()),
        )
        .unwrap();

        let owner_origin = CallOrigin::Device(AuthenticatedDevice {
            id: owner_id.clone(),
            revoked: CancellationToken::new(),
        });
        let paired_origin = CallOrigin::Device(AuthenticatedDevice {
            id: paired_id.clone(),
            revoked: CancellationToken::new(),
        });
        let ingress_origin = CallOrigin::Ingress(IngressPrincipal {
            host_id: "default".into(),
            ingress_id: "webhook-1".into(),
            route_generation: 1,
            revoked: CancellationToken::new(),
        });

        // 1. Paired non-owner device (even sharing `browser_owner` domain principal!) is DENIED BEFORE touching Node
        //    on invoke (install, build-approval, exemption, unlisted endpoint), unlisted query, and management observe!
        for endpoint in [
            "pluginManager/installBundle",
            "pluginManager/approveBuilds",
            "pluginManager/exemptVersion",
            "unknown/unlisted",
        ] {
            let err = call_op(
                &registry,
                "invoke",
                CallShape::Mutation,
                paired_origin.clone(),
                Some(owner_id.clone()),
                json!({ "endpoint": endpoint, "payload": {} }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ApiError::Unauthorized), "paired invoke `{endpoint}` must fail with Unauthorized, got {err:?}");
        }
        let err_unlisted_query = call_op(
            &registry,
            "query",
            CallShape::Read,
            paired_origin.clone(),
            Some(owner_id.clone()),
            json!({ "endpoint": "pluginManager/installLogs", "payload": {} }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err_unlisted_query, ApiError::Unauthorized));

        let err_observe = call_op(
            &registry,
            "observe",
            CallShape::Stream,
            paired_origin.clone(),
            Some(owner_id.clone()),
            json!({ "topic": "pluginManager/installStream", "payload": {} }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err_observe, ApiError::Unauthorized));

        // Ingress principal is also denied by `OperationAccess::Credential`!
        let err_ingress = call_op(
            &registry,
            "query",
            CallShape::Read,
            ingress_origin,
            None,
            json!({ "endpoint": "catalog/list", "payload": {} }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err_ingress, ApiError::Unauthorized));

        assert_eq!(
            child_calls.load(Ordering::SeqCst),
            0,
            "denied paired-device and ingress calls MUST NEVER reach the Node child process!"
        );

        // 2. Explicitly listed `public_read_endpoints` IS allowed for paired non-owner on `query`!
        let ApiOutput::Reply(pub_reply) = call_op(
            &registry,
            "query",
            CallShape::Read,
            paired_origin.clone(),
            Some(owner_id.clone()),
            json!({ "endpoint": "catalog/list", "payload": {} }),
        )
        .await
        .unwrap()
        else {
            panic!("expected finite reply");
        };
        let pub_json: PluginHostReply = serde_json::from_slice(pub_reply.json.as_bytes()).unwrap();
        assert_eq!(pub_json.result["is_owner"], false);
        assert_eq!(pub_json.result["handle_active_during_call"], true);
        let pub_req_id = pub_json.result["request_id"].as_str().unwrap();
        assert!(
            router.request_handles().get(pub_req_id).is_none(),
            "request handle must be revoked & removed immediately after call finishes"
        );

        // 3. Real browser owner succeeds on `invoke` and `observe`, receiving pushed events with zero polling!
        let ApiOutput::Reply(owner_reply) = call_op(
            &registry,
            "invoke",
            CallShape::Mutation,
            owner_origin.clone(),
            Some(owner_id.clone()),
            json!({ "endpoint": "pluginManager/installBundle", "payload": { "spec": "demo@1.0.0" } }),
        )
        .await
        .unwrap()
        else {
            panic!("expected finite reply");
        };
        let owner_json: PluginHostReply = serde_json::from_slice(owner_reply.json.as_bytes()).unwrap();
        assert_eq!(owner_json.result["is_owner"], true);
        assert_eq!(owner_json.result["handle_active_during_call"], true);

        let ApiOutput::Stream(mut stream) = call_op(
            &registry,
            "observe",
            CallShape::Stream,
            owner_origin,
            Some(owner_id.clone()),
            json!({ "topic": "pluginManager/installStream", "payload": {} }),
        )
        .await
        .unwrap()
        else {
            panic!("expected stream output");
        };
        let mut received = Vec::new();
        while let Some(msg) = stream.try_next().await.unwrap() {
            let ev: PluginHostObserveEvent = serde_json::from_slice(msg.json.as_bytes()).unwrap();
            received.push(ev.event);
        }
        assert_eq!(
            received,
            vec![
                json!({ "seq": 1, "kind": "snapshot" }),
                json!({ "seq": 2, "kind": "log" }),
            ]
        );

        // 4. Early stream drop still triggers `plugin_host.api_observe_close` via `StreamUnregisterGuard::drop`!
        let before_drops = close_calls.load(Ordering::SeqCst);
        let ApiOutput::Stream(mut early_stream) = call_op(
            &registry,
            "observe",
            CallShape::Stream,
            CallOrigin::Device(AuthenticatedDevice {
                id: owner_id.clone(),
                revoked: CancellationToken::new(),
            }),
            Some(owner_id.clone()),
            json!({ "topic": "pluginManager/holdOpen", "payload": {} }),
        )
        .await
        .unwrap()
        else {
            panic!("expected stream output");
        };
        let first_msg = early_stream.try_next().await.unwrap().unwrap();
        let first_ev: PluginHostObserveEvent =
            serde_json::from_slice(first_msg.json.as_bytes()).unwrap();
        assert_eq!(first_ev.event, json!({ "seq": 1, "kind": "snapshot" }));
        drop(early_stream);
        tokio::time::timeout(Duration::from_secs(1), async {
            while close_calls.load(Ordering::SeqCst) == before_drops {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping active observe stream must send plugin_host.api_observe_close");

        // 5. Host-mediated credential API requires an active owner `request_id` AND authorized credential key!
        // Missing `request_id` is rejected as protocol error!
        let missing_req = router
            .call(
                "plugin.credentials.read",
                json!({ "owner": "ext.allowed", "slot": "api-key" }),
                CancellationToken::new(),
            )
            .await;
        assert!(missing_req.is_err(), "omitting request_id must be rejected");

        // Non-owner `request_id` is rejected!
        let non_owner_handle = RequestScopedHandle::new(
            registry.clone(),
            paired_origin,
            Some(owner_id.clone()),
            CancellationToken::new(),
        );
        router
            .request_handles()
            .insert("req-non-owner".into(), non_owner_handle);
        let denied_non_owner = router
            .call(
                "plugin.credentials.read",
                json!({ "owner": "ext.allowed", "slot": "api-key", "request_id": "req-non-owner" }),
                CancellationToken::new(),
            )
            .await;
        assert!(
            denied_non_owner.is_err(),
            "non-owner request_id must not read host credentials"
        );
        router.request_handles().remove("req-non-owner");

        // Owner `request_id` rejects unauthorized credential key and permits explicitly authorized key!
        let owner_handle = RequestScopedHandle::new(
            registry.clone(),
            CallOrigin::Device(AuthenticatedDevice {
                id: owner_id.clone(),
                revoked: CancellationToken::new(),
            }),
            Some(owner_id),
            CancellationToken::new(),
        );
        router
            .request_handles()
            .insert("req-owner".into(), owner_handle);
        let denied_cred = router
            .call(
                "plugin.credentials.read",
                json!({ "owner": "rsi.ai.deepseek", "slot": "api-key", "request_id": "req-owner" }),
                CancellationToken::new(),
            )
            .await;
        assert!(denied_cred.is_err(), "unauthorized credential key must be rejected");

        let allowed_cred = router
            .call(
                "plugin.credentials.read",
                json!({ "owner": "ext.allowed", "slot": "api-key", "request_id": "req-owner" }),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(allowed_cred["secret"], "secret-for-ext.allowed/api-key");
        router.request_handles().remove("req-owner");
    }
}
