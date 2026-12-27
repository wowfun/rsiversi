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
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Maximum encoded request size accepted by `plugin-host/query/1` and `plugin-host/invoke/1`.
pub const MAXIMUM_PLUGIN_API_REQUEST_BYTES: usize = 256 * 1024;
/// Maximum encoded response size returned by `plugin-host/query/1` and `plugin-host/invoke/1`.
pub const MAXIMUM_PLUGIN_API_RESPONSE_BYTES: usize = 1024 * 1024;
/// Maximum encoded size for a single `plugin-host/observe/1` stream item.
pub const MAXIMUM_PLUGIN_OBSERVE_EVENT_BYTES: usize = 256 * 1024;
/// Default finite RPC timeout for child `plugin_host.api_*` calls.
const API_CALL_TIMEOUT: Duration = Duration::from_mins(2);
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
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':'))
    {
        return Err(ApiError::Invalid(format!(
            "invalid plugin-host {kind} `{value}`"
        )));
    }
    Ok(())
}

/// Exact operation specs registered by [`PluginHostApi`] (`query`, `invoke`, `observe`).
///
/// # Panics
/// Panics if a built-in operation name violates the API identifier contract.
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

fn observation_snapshot(reply: Value) -> Result<(bool, Vec<Value>)> {
    let invalid = || ApiError::Backend("invalid plugin-host observation reply".into());
    let Value::Object(mut fields) = reply else {
        return Err(invalid());
    };
    let done = match fields.remove("done") {
        Some(Value::Bool(done)) => done,
        None => false,
        _ => return Err(invalid()),
    };
    let events = match fields.remove("initial_events") {
        Some(Value::Array(events)) => events,
        None => Vec::new(),
        _ => return Err(invalid()),
    };
    Ok((done, events))
}

impl Drop for StreamUnregisterGuard {
    fn drop(&mut self) {
        self.runtime
            .reverse_router
            .stream_hub()
            .unregister(&self.stream_id);
        let draining = self.runtime.generation.draining_token();
        if self.notify_close
            && !draining.is_cancelled()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let generation = Arc::clone(&self.runtime.generation);
            let stream_id = std::mem::take(&mut self.stream_id);
            handle.spawn(async move {
                let _ = tokio::time::timeout(
                    OBSERVE_CLOSE_TIMEOUT,
                    generation.peer().request(
                        "plugin_host.api_observe_close",
                        Value::from_iter([("stream_id", stream_id)]),
                        draining.child_token(),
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

#[derive(Clone, Debug)]
enum RuntimeLookup {
    Dynamic(Context),
    #[cfg(test)]
    Static {
        runtime: Arc<PluginHostRuntime>,
        dispatch: Arc<dyn rsi_api_protocol::ApiDispatch>,
    },
}

impl RuntimeLookup {
    fn current(&self, is_owner: bool) -> Result<Arc<PluginHostRuntime>> {
        match self {
            Self::Dynamic(ctx) => ctx.lookup_local::<PluginHostRuntimeContract>(),
            #[cfg(test)]
            Self::Static { runtime, .. } => Some(Arc::clone(runtime)),
        }
        .ok_or(if is_owner {
            ApiError::Unavailable
        } else {
            ApiError::Unauthorized
        })
    }

    fn dispatch(&self) -> Option<Arc<dyn rsi_api_protocol::ApiDispatch>> {
        match self {
            Self::Dynamic(ctx) => ctx.lookup_local::<ApiDispatchContract>(),
            #[cfg(test)]
            Self::Static { dispatch, .. } => Some(Arc::clone(dispatch)),
        }
    }
}

#[derive(Debug)]
struct PluginHostOpHandler {
    mode: OpMode,
    runtime: RuntimeLookup,
    administration: Arc<dyn DeviceAdministration>,
    browser_slot: &'static str,
}

impl PluginHostOpHandler {
    fn register_request_handle(
        &self,
        runtime: &PluginHostRuntime,
        credential: CallOrigin,
        is_owner: bool,
    ) -> Result<(String, Option<RequestHandleGuard>, CancellationToken)> {
        let request_id = fresh_request_id(runtime.generation.id())?;
        let cancel = runtime.generation.retired_token().child_token();
        let guard = self.runtime.dispatch().map(|dispatch| {
            let browser_owner = match &credential {
                CallOrigin::Device(device) if is_owner => Some(device.id.clone()),
                _ => None,
            };
            let handle =
                RequestScopedHandle::new(dispatch, credential, browser_owner, cancel.clone());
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
        credential: CallOrigin,
        input: RetainedBytes,
        output: ApiResponseCapacity,
        is_owner: bool,
    ) -> Result<ApiOutput> {
        let is_mutation = matches!(self.mode, OpMode::Invoke);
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
        let runtime = self.runtime.current(is_owner)?;
        if !is_owner && !runtime.public_read_endpoints.contains(&req.endpoint) {
            return Err(ApiError::Unauthorized);
        }
        let _call_guard = runtime
            .generation
            .enter_fresh_call()
            .map_err(|_| ApiError::ShuttingDown)?;
        let (request_id, _handle_guard, cancel) =
            self.register_request_handle(&runtime, credential, is_owner)?;
        let host_generation = runtime.generation.id().to_owned();
        let rpc_method = if is_mutation {
            "plugin_host.api_invoke"
        } else {
            "plugin_host.api_query"
        };
        let rpc_fut = runtime.generation.peer().request(
            rpc_method,
            Value::from_iter([
                ("request_id", Value::from(request_id)),
                ("host_generation", Value::from(host_generation.as_str())),
                ("endpoint", Value::from(req.endpoint)),
                ("payload", req.payload),
                ("session_id", Value::from(req.session_id)),
                ("is_owner", Value::from(is_owner)),
            ]),
            cancel,
        );
        let rpc_reply = tokio::time::timeout(API_CALL_TIMEOUT, rpc_fut)
            .await
            .map_err(|_| {
                if is_mutation {
                    ApiError::OutcomeUnknown
                } else {
                    ApiError::Unavailable
                }
            })?
            .map_err(|err| ApiError::Backend(err.to_string()))?;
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

    async fn observe(
        &self,
        input: RetainedBytes,
        output: ApiResponseCapacity,
        is_owner: bool,
    ) -> Result<ApiOutput> {
        let req: PluginHostObserve = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid plugin-host observe request".into()))?;
        req.validate()?;
        let runtime = self.runtime.current(is_owner)?;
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
            // The peer can start producing before its open reply reaches us.
            notify_close: true,
        };
        let host_generation = runtime.generation.id().to_owned();
        let draining = runtime.generation.draining_token();
        let open_reply = tokio::time::timeout(
            OBSERVE_OPEN_TIMEOUT,
            runtime.generation.peer().request(
                "plugin_host.api_observe_open",
                Value::from_iter([
                    ("stream_id", Value::from(stream_id)),
                    ("host_generation", Value::from(host_generation.as_str())),
                    ("topic", Value::from(req.topic)),
                    ("payload", req.payload),
                    ("cursor", Value::from(req.cursor)),
                    ("is_owner", Value::from(is_owner)),
                ]),
                draining.child_token(),
            ),
        )
        .await
        .map_err(|_| ApiError::Unavailable)?
        .map_err(|err| ApiError::Backend(err.to_string()))?;

        let (closed_on_open, initial_events) = observation_snapshot(open_reply)?;
        unregister.notify_close = !closed_on_open;
        let stream = async_stream::try_stream! {
            let _drain = drain_guard;
            let _unreg = unregister;
            let mut initial = initial_events.into_iter();
            let mut envelope = PluginHostObserveEvent { host_generation, event: Value::Null };
            loop {
                envelope.event = match initial.next() {
                    Some(event) => event,
                    None if closed_on_open => break,
                    None => match rx.recv().await {
                        Some(PluginStreamEvent::Item(event)) => event,
                        Some(PluginStreamEvent::End) | None => break,
                    },
                };
                let json = budget.encode(&envelope, maximum)?;
                envelope.event = Value::Null;
                yield ApiMessage { json, binary: None };
            }
        };
        Ok(ApiOutput::Stream(ApiStream::guarded(stream, async move {
            draining.cancelled().await;
            ApiError::ShuttingDown
        })))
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
        let credential = context.credential_origin();
        let is_owner = self
            .administration
            .owns_managed_slot(self.browser_slot, &credential)?;
        match self.mode {
            OpMode::Invoke | OpMode::Query => {
                self.invoke_unary(credential, input, output, is_owner).await
            }
            OpMode::Observe => self.observe(input, output, is_owner).await,
        }
    }
}

/// Active `rsi-plugin-host-api` v1 registrations.
#[derive(Debug)]
pub struct PluginHostApi {
    registrations: [ApiRegistration; 3],
}

impl PluginHostApi {
    fn register(
        registrar: &dyn ApiRegistrar,
        administration: &Arc<dyn DeviceAdministration>,
        browser_slot: &'static str,
        runtime: &RuntimeLookup,
    ) -> Result<Self> {
        let [query_spec, invoke_spec, observe_spec] = operations();
        let make = |mode| {
            Arc::new(PluginHostOpHandler {
                mode,
                runtime: runtime.clone(),
                administration: Arc::clone(administration),
                browser_slot,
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
        let api = PluginHostApi::register(
            registrar.as_ref(),
            &administration,
            self.browser_slot,
            &RuntimeLookup::Dynamic(plan.context().clone()),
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
        ApiDispatch as _, AuthenticatedDevice, CallShape, DeviceId, DeviceRecord, IngressPrincipal,
        OperationCall, OperationKey, RegisteredDevice,
    };
    use rsi_credentials_protocol::{
        CredentialRef, CredentialSource, CredentialsResolve, ResolvedCredential, SecretValue,
    };
    use rsi_extension::{Handler as _, RequestFailure};
    use rsi_plugin_host::{
        HostGeneration, HostPeer, HostReverseRouter, PluginBodyStore, PluginWsHub,
    };
    use serde_json::json;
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
        calls: AtomicUsize,
        opening: tokio::sync::Notify,
        closed: tokio::sync::Notify,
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
                    let req_id = payload["request_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let active = self.router.request_handles().get(&req_id).is_some();
                    Ok(json!({
                        "endpoint": payload["endpoint"],
                        "is_owner": payload["is_owner"],
                        "request_id": req_id,
                        "handle_active_during_call": active,
                        "payload": payload["payload"],
                        "session_id": payload["session_id"],
                    }))
                }
                "plugin_host.api_observe_open" => {
                    match payload["topic"].as_str() {
                        Some("pluginManager/opening") => {
                            self.opening.notify_one();
                            return std::future::pending().await;
                        }
                        Some("pluginManager/badDone") => {
                            return Ok(json!({"done":"true", "initial_events":[1]}));
                        }
                        Some("pluginManager/badSnapshot") => {
                            return Ok(json!({"initial_events":null}));
                        }
                        _ => {}
                    }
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
                    self.closed.notify_one();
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

    struct Fixture {
        _api: PluginHostApi,
        registry: Arc<ApiRegistry>,
        peer: Arc<CountingPeer>,
        generation: Arc<HostGeneration>,
        owner: DeviceId,
        _runtime: rsi_meta::Runtime,
    }

    fn device(id: DeviceId) -> CallOrigin {
        CallOrigin::Device(AuthenticatedDevice::new(id, CancellationToken::new()))
    }

    fn fixture() -> Fixture {
        let rt = rsi_meta::Runtime::default();
        let registry = Arc::new(ApiRegistry::new(rt.execution().clone()));
        let owner = DeviceId::from_bytes([1; 16]);
        let admin: Arc<dyn DeviceAdministration> = Arc::new(StubAdmin {
            owner_id: owner.clone(),
        });
        let router = Arc::new(HostReverseRouter::with_credentials(
            Arc::new(PluginBodyStore::default()),
            Arc::new(PluginWsHub::default()),
            Some(Arc::new(StubCreds)),
            BTreeSet::from([CredentialRef::new("ext.allowed", "api-key").unwrap()]),
        ));
        let peer = Arc::new(CountingPeer {
            calls: AtomicUsize::new(0),
            opening: tokio::sync::Notify::new(),
            closed: tokio::sync::Notify::new(),
            router: Arc::clone(&router),
        });
        let generation = HostGeneration::new("gen-api-1", peer.clone(), 1, vec![]);
        let runtime = Arc::new(PluginHostRuntime {
            generation: Arc::clone(&generation),
            reverse_router: router,
            public_read_endpoints: BTreeSet::from(["catalog/list".to_owned()]),
            public_observe_topics: BTreeSet::new(),
        });
        let api = PluginHostApi::register(
            registry.as_ref(),
            &admin,
            "browser",
            &RuntimeLookup::Static {
                runtime,
                dispatch: registry.clone(),
            },
        )
        .unwrap();
        Fixture {
            _runtime: rt,
            _api: api,
            registry,
            peer,
            generation,
            owner,
        }
    }

    #[tokio::test]
    async fn deny_unlisted_calls_before_dispatch_even_with_shared_owner_identity() {
        let host = fixture();
        let registry = host.registry;
        let owner_id = host.owner;
        let paired_origin = device(DeviceId::from_bytes([2; 16]));
        let ingress_origin = CallOrigin::Ingress(IngressPrincipal {
            host_id: "default".into(),
            ingress_id: "webhook-1".into(),
            route_generation: 1,
            revoked: CancellationToken::new(),
        });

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
            assert!(
                matches!(err, ApiError::Unauthorized),
                "paired invoke `{endpoint}` must fail with Unauthorized, got {err:?}"
            );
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

        assert_eq!(host.peer.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn public_query_and_owner_mutation_bind_only_their_own_live_request() {
        let host = fixture();
        let registry = host.registry;
        let owner_id = host.owner;
        let paired_origin = device(DeviceId::from_bytes([2; 16]));
        let owner_origin = device(owner_id.clone());
        let router = &host.peer.router;
        let ApiOutput::Reply(pub_reply) = call_op(
            &registry,
            "query",
            CallShape::Read,
            paired_origin,
            Some(owner_id.clone()),
            json!({ "endpoint": "catalog/list", "payload": {} }),
        )
        .await
        .unwrap() else {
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

        let ApiOutput::Reply(owner_reply) = call_op(
            &registry,
            "invoke",
            CallShape::Mutation,
            owner_origin,
            Some(owner_id),
            json!({ "endpoint": "pluginManager/installBundle", "payload": { "spec": "demo@1.0.0" }, "session_id": "test-session" }),
        )
        .await
        .unwrap()
        else {
            panic!("expected finite reply");
        };
        let owner_json: PluginHostReply =
            serde_json::from_slice(owner_reply.json.as_bytes()).unwrap();
        assert_eq!(owner_json.result["is_owner"], true);
        assert_eq!(owner_json.result["handle_active_during_call"], true);
        assert_eq!(owner_json.result["payload"]["spec"], "demo@1.0.0");
        assert_eq!(owner_json.result["session_id"], "test-session");
        let owner_req_id = owner_json.result["request_id"].as_str().unwrap();
        assert!(router.request_handles().get(owner_req_id).is_none());
    }

    async fn observe(host: &Fixture, topic: &str) -> ApiStream {
        let ApiOutput::Stream(stream) = call_op(
            &host.registry,
            "observe",
            CallShape::Stream,
            device(host.owner.clone()),
            Some(host.owner.clone()),
            json!({ "topic":topic }),
        )
        .await
        .unwrap() else {
            panic!("expected stream output");
        };
        stream
    }

    #[tokio::test]
    async fn observation_yields_snapshot_before_pushed_items() {
        let host = fixture();
        let mut stream = observe(&host, "pluginManager/installStream").await;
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
    }

    #[tokio::test]
    async fn dropping_a_live_stream_notifies_the_child() {
        let host = fixture();
        let mut early_stream = observe(&host, "pluginManager/holdOpen").await;
        let first_msg = early_stream.try_next().await.unwrap().unwrap();
        let first_ev: PluginHostObserveEvent =
            serde_json::from_slice(first_msg.json.as_bytes()).unwrap();
        assert_eq!(first_ev.event, json!({ "seq": 1, "kind": "snapshot" }));
        drop(early_stream);
        assert_observation_closed(&host).await;
    }

    async fn assert_observation_closed(host: &Fixture) {
        tokio::time::timeout(Duration::from_secs(3), host.peer.closed.notified())
            .await
            .expect("notify plugin_host.api_observe_close");
    }

    #[tokio::test]
    async fn dropping_an_open_in_progress_notifies_the_child() {
        let host = fixture();
        tokio::select! {
            () = host.peer.opening.notified() => {}
            _ = observe(&host, "pluginManager/opening") => panic!("child never replied"),
        }
        assert_observation_closed(&host).await;
    }

    #[tokio::test]
    async fn invalid_open_replies_fail_before_delivering_events_and_release_the_child() {
        let host = fixture();
        for topic in ["pluginManager/badDone", "pluginManager/badSnapshot"] {
            let result = call_op(
                &host.registry,
                "observe",
                CallShape::Stream,
                device(host.owner.clone()),
                Some(host.owner.clone()),
                json!({ "topic":topic }),
            )
            .await;
            assert!(matches!(result, Err(ApiError::Backend(_))));
            assert_observation_closed(&host).await;
        }
    }

    #[tokio::test]
    async fn draining_releases_a_backpressured_observer_without_polling_its_snapshot() {
        let host = fixture();
        let mut stream = observe(&host, "pluginManager/holdOpen").await;
        assert_eq!(host.generation.snapshot().2.active_streams_and_upgrades, 1);
        let drained = tokio::time::timeout(
            Duration::from_secs(3),
            host.generation.drain_and_retire(Duration::ZERO),
        )
        .await
        .expect("an unpolled observer must not block generation retirement");
        assert!(drained);
        assert_eq!(host.generation.snapshot().2.active_streams_and_upgrades, 0);
        assert!(matches!(
            stream.try_next().await,
            Err(ApiError::ShuttingDown)
        ));
    }

    #[tokio::test]
    async fn credentials_require_a_live_owner_handle_and_an_allowed_key() {
        let host = fixture();
        let owner_id = host.owner;
        let paired_origin = device(DeviceId::from_bytes([2; 16]));
        let router = &host.peer.router;
        let registry = host.registry;
        let missing_req = router
            .call(
                "plugin.credentials.read",
                json!({ "owner": "ext.allowed", "slot": "api-key" }),
                CancellationToken::new(),
            )
            .await;
        assert!(missing_req.is_err(), "omitting request_id must be rejected");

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

        let owner_handle = RequestScopedHandle::new(
            registry.clone(),
            device(owner_id.clone()),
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
        assert!(
            denied_cred.is_err(),
            "unauthorized credential key must be rejected"
        );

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
