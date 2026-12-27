//! Isolated reverse-call principal handles (`RequestScopedHandle`, `BackgroundOwnerHandle`, `ScopedReaderHandle`).

use futures_util::future::OptionFuture;
use rsi_agent_session_protocol::{AgentPresetId, SessionId};
use rsi_agent_turn_protocol::MessageReceipt;
use rsi_api_protocol::{
    ApiDispatch, ApiError, ApiInvocation, ApiMessage, ApiOutput, ApiStream, AuthenticatedDevice,
    CallOrigin, CallShape, DeviceId, IngressPrincipal, OperationCall, RequestEncoding, Result,
};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{
    IngressTurnPolicy, IngressTurnSubmission, SessionError, SessionTurnIngress,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

fn is_owner_only_configuration_mutation(call: &OperationCall) -> bool {
    call.shape == CallShape::Mutation
        && (matches!(
            call.key.protocol.name.as_str(),
            "rsi-configuration-api"
                | "rsi-api-device-api"
                | "rsi-native-addons-api"
                | "rsi-settings-api"
                | "rsi-plugin-host-api"
                | "rsi-workspace-plugins-api"
                | "rsi-workspace-default-api"
        ) || matches!(
            call.key.id.domain(),
            "provider-credentials"
                | "providers"
                | "profile-leaf"
                | "host-profiles"
                | "mcp"
                | "mcp-ssh"
                | "ssh-targets"
                | "exa"
                | "agent-presets"
                | "device"
                | "native-addons"
        ))
}

#[derive(Deserialize)]
struct SessionTarget {
    session_id: SessionId,
}

fn restricted_error(error: ApiError) -> ApiError {
    match error {
        ApiError::UnknownOperation => ApiError::Unauthorized,
        other => other,
    }
}

/// Request-scoped reverse-call handle bound to an incoming caller's authentic identity.
#[derive(Clone, Debug)]
pub struct RequestScopedHandle {
    dispatch: Arc<dyn ApiDispatch>,
    origin: CallOrigin,
    browser_owner: Option<DeviceId>,
    is_owner: bool,
    cancelled: CancellationToken,
}

impl RequestScopedHandle {
    /// Constructs a handle for an incoming request context.
    #[must_use]
    pub fn new(
        dispatch: Arc<dyn ApiDispatch>,
        origin: CallOrigin,
        browser_owner: Option<DeviceId>,
        cancelled: CancellationToken,
    ) -> Self {
        let is_owner = match (&origin, &browser_owner) {
            (CallOrigin::Local, _) => true,
            (CallOrigin::Device(device), Some(owner)) => device.id == *owner,
            (CallOrigin::Device(_), None) | (CallOrigin::Ingress(_), _) => false,
        };
        Self {
            dispatch,
            origin,
            browser_owner,
            is_owner,
            cancelled,
        }
    }

    /// Whether this handle represents the Host owner (`Local` or `browser_owner` device).
    #[must_use]
    pub const fn is_owner(&self) -> bool {
        self.is_owner
    }

    pub(crate) async fn revoked(&self) {
        read_cancelled(&self.cancelled, self.origin.revoked_token()).await;
    }

    /// Invokes a reverse-call operation, enforcing owner-only configuration write fences.
    pub async fn invoke(
        &self,
        operation: &OperationCall,
        payload: &[u8],
        peer_disconnected: Option<&CancellationToken>,
    ) -> Result<ApiOutput> {
        if self.cancelled.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        if !self.is_owner && is_owner_only_configuration_mutation(operation) {
            // A local route is hidden from devices even when the write would also be forbidden.
            self.dispatch.operation(&operation.key, &self.origin)?;
            return Err(ApiError::Unauthorized);
        }
        let invocation = self
            .dispatch
            .admit_with_browser_owner(operation, self.origin.clone(), self.browser_owner.clone())
            .map_err(|error| match (&self.origin, error) {
                (CallOrigin::Device(dev), ApiError::Unauthorized)
                    if !dev.revoked.is_cancelled() =>
                {
                    ApiError::UnknownOperation
                }
                (_, error) => error,
            })?;
        invoke(invocation, payload, &self.cancelled, peer_disconnected).await
    }
}

/// Background plugin handle sharing `browser_owner` session access without `Local` or config-write authority.
#[derive(Clone, Debug)]
pub struct BackgroundOwnerHandle {
    dispatch: Arc<dyn ApiDispatch>,
    device: AuthenticatedDevice,
    browser_owner: DeviceId,
}

impl BackgroundOwnerHandle {
    /// Creates a non-`Local` background handle fenced by `host_retired`.
    #[must_use]
    pub fn new(
        dispatch: Arc<dyn ApiDispatch>,
        background_device_id: DeviceId,
        browser_owner: DeviceId,
        host_retired: CancellationToken,
    ) -> Self {
        Self {
            dispatch,
            device: AuthenticatedDevice::new(background_device_id, host_retired),
            browser_owner,
        }
    }

    /// Invokes a reverse-call operation, unconditionally denying configuration/credential mutations.
    pub async fn invoke(
        &self,
        operation: &OperationCall,
        payload: &[u8],
        peer_disconnected: Option<&CancellationToken>,
    ) -> Result<ApiOutput> {
        if self.device.revoked.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        if is_owner_only_configuration_mutation(operation) {
            return Err(ApiError::Unauthorized);
        }
        let invocation = self
            .dispatch
            .admit_with_browser_owner(
                operation,
                CallOrigin::Device(self.device.clone()),
                Some(self.browser_owner.clone()),
            )
            .map_err(restricted_error)?;
        invoke(invocation, payload, &self.device.revoked, peer_disconnected).await
    }
}

/// Read/stream-only handle restricted to an explicit session set and independent revocation token.
#[derive(Clone)]
pub struct ScopedReaderHandle {
    dispatch: Arc<dyn ApiDispatch>,
    device: AuthenticatedDevice,
    browser_owner: Option<DeviceId>,
    allowed_sessions: Arc<BTreeSet<SessionId>>,
}

impl fmt::Debug for ScopedReaderHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopedReaderHandle")
            .field("reader_id", &self.device.id)
            .field("allowed_sessions", &self.allowed_sessions.len())
            .finish_non_exhaustive()
    }
}

impl ScopedReaderHandle {
    /// Creates a scoped reader handle with its own revocation token and session allowlist.
    #[must_use]
    pub fn new(
        dispatch: Arc<dyn ApiDispatch>,
        reader_id: DeviceId,
        revoked: CancellationToken,
        browser_owner: Option<DeviceId>,
        allowed_sessions: impl IntoIterator<Item = SessionId>,
    ) -> Self {
        Self {
            dispatch,
            device: AuthenticatedDevice::new(reader_id, revoked),
            browser_owner,
            allowed_sessions: Arc::new(allowed_sessions.into_iter().collect()),
        }
    }

    /// Immediately revokes this reader, terminating active streams within `< 50ms`.
    pub fn revoke(&self) {
        self.device.revoked.cancel();
    }

    /// Invokes a read or subscription operation within the authorized session allowlist.
    pub async fn invoke(
        &self,
        operation: &OperationCall,
        payload: &[u8],
        peer_disconnected: Option<&CancellationToken>,
    ) -> Result<ApiOutput> {
        if self.device.revoked.is_cancelled() || operation.shape == CallShape::Mutation {
            return Err(ApiError::Unauthorized);
        }
        let origin = CallOrigin::Device(self.device.clone());
        let spec = self
            .dispatch
            .operation(&operation.key, &origin)
            .map_err(restricted_error)?;
        // Serde also decodes a struct from a positional array. Only a named field grants access.
        if spec.encoding != RequestEncoding::Json
            || payload.len() > spec.maximum_request_bytes
            || !payload.trim_ascii_start().starts_with(b"{")
        {
            return Err(ApiError::Unauthorized);
        }
        let target: SessionTarget =
            serde_json::from_slice(payload).map_err(|_| ApiError::Unauthorized)?;
        if !self.allowed_sessions.contains(&target.session_id) {
            return Err(ApiError::Unauthorized);
        }
        let invocation = self.dispatch.admit_with_browser_owner(
            operation,
            origin,
            self.browser_owner.clone(),
        )?;
        invoke(invocation, payload, &self.device.revoked, peer_disconnected).await
    }
}

async fn read_cancelled(caller: &CancellationToken, peer: Option<&CancellationToken>) -> ApiError {
    tokio::select! {
        biased;
        () = caller.cancelled() => ApiError::Unauthorized,
        Some(()) = OptionFuture::from(peer.map(CancellationToken::cancelled)) => ApiError::ShuttingDown,
    }
}

async fn invoke(
    invocation: Box<dyn ApiInvocation>,
    payload: &[u8],
    caller_cancel: &CancellationToken,
    peer_disconnected: Option<&CancellationToken>,
) -> Result<ApiOutput> {
    if peer_disconnected.is_some_and(CancellationToken::is_cancelled) {
        return Err(ApiError::ShuttingDown);
    }
    if payload.len() > invocation.spec().maximum_request_bytes {
        return Err(ApiError::Invalid("request exceeds registered bound".into()));
    }
    let mutation = invocation.spec().shape() == CallShape::Mutation;
    let input = invocation.input_budget().copy(payload)?;
    let reply = invocation.invoke(input);
    if mutation {
        return tokio::select! {
            biased;
            result = reply => result,
            Some(()) = OptionFuture::from(peer_disconnected.map(CancellationToken::cancelled)) =>
                Err(ApiError::OutcomeUnknown),
        };
    }
    let output = tokio::select! {
        biased;
        error = read_cancelled(caller_cancel, peer_disconnected) => return Err(error),
        result = reply => result?,
    };
    let ApiOutput::Stream(stream) = output else {
        return Ok(output);
    };
    let caller = caller_cancel.clone();
    let peer = peer_disconnected.cloned();
    Ok(ApiOutput::Stream(ApiStream::guarded(stream, async move {
        read_cancelled(&caller, peer.as_ref()).await
    })))
}

/// Helper to read all finite JSON bytes from [`ApiOutput::Reply`].
pub fn expect_reply_message(output: ApiOutput) -> Result<ApiMessage> {
    match output {
        ApiOutput::Reply(msg) => Ok(msg),
        ApiOutput::Stream(_) => Err(ApiError::CallShapeMismatch),
    }
}

const fn default_ingress_max_turns_per_hour() -> u32 {
    60
}

const fn default_ingress_max_sandbox() -> SandboxMode {
    SandboxMode::WorkspaceWrite
}

/// Closed admission-time grant permitting bounded native session input submission from a public route.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitIngressTurnGrant {
    /// Operator-chosen identifier attributed in `CallOrigin::Ingress` provenance.
    pub ingress_id: String,
    /// Exact registered `WorkspaceId`s or canonical local workspace paths admitted for this route
    /// (must be non-empty).
    pub allowed_workspaces: BTreeSet<String>,
    /// Maximum admitted turns per sliding 60-minute window (`>= 1`).
    #[serde(default = "default_ingress_max_turns_per_hour")]
    pub max_turns_per_hour: u32,
    /// Optional required Agent preset enforced on ingress turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_preset: Option<String>,
    /// Maximum permitted Session sandbox mode (defaults to `workspace-write`; `danger-full-access` is always rejected).
    #[serde(default = "default_ingress_max_sandbox")]
    pub max_sandbox: SandboxMode,
}

/// One operator-admitted unauthenticated public route declared on `PluginHostConfig`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedPublicRoute {
    /// Route slug exposed under `/plugins-http/<host_id>/<slug>`.
    pub slug: String,
    /// Closed admission-time turn-submission grant bound to `(host_generation_id, route_generation, bound_route_id, ingress_id)`.
    pub grant: SubmitIngressTurnGrant,
}

/// Admission-time capability handle for an admitted public webhook route.
///
/// Bound to `(host_generation_id, route_generation, bound_route_id, ingress_id)` rather than
/// a single HTTP response lifetime so post-`202` asynchronous input submissions succeed while
/// still revoking immediately on route removal/swap or host generation retirement.
#[derive(Clone)]
pub struct IngressCapabilityHandle {
    session_ingress: Arc<dyn SessionTurnIngress>,
    host_id: String,
    host_generation_id: String,
    route_generation: u64,
    bound_route_id: u64,
    grant: SubmitIngressTurnGrant,
    route_revoked: CancellationToken,
    host_retired: CancellationToken,
    hourly_hits: Arc<Mutex<VecDeque<Instant>>>,
}

impl fmt::Debug for IngressCapabilityHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IngressCapabilityHandle")
            .field("host_id", &self.host_id)
            .field("host_generation_id", &self.host_generation_id)
            .field("route_generation", &self.route_generation)
            .field("bound_route_id", &self.bound_route_id)
            .field("ingress_id", &self.grant.ingress_id)
            .finish_non_exhaustive()
    }
}

fn map_session_ingress_error(error: SessionError) -> ApiError {
    match error {
        SessionError::Api(api) => api,
        SessionError::Invalid(msg) => ApiError::Invalid(msg),
        SessionError::NotFound(_) => ApiError::Unavailable,
        SessionError::Capacity => ApiError::Capacity,
        SessionError::ShuttingDown => ApiError::ShuttingDown,
        SessionError::MessageOutcomeUnknown { .. }
        | SessionError::CommandOutcomeUnknown { .. }
        | SessionError::QueueOutcomeUnknown { .. } => ApiError::OutcomeUnknown,
        other => ApiError::Backend(other.to_string()),
    }
}

impl IngressCapabilityHandle {
    /// Creates an admission-bound ingress capability handle backed by the Session owner.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        session_ingress: Arc<dyn SessionTurnIngress>,
        host_id: impl Into<String>,
        host_generation_id: impl Into<String>,
        route_generation: u64,
        bound_route_id: u64,
        grant: SubmitIngressTurnGrant,
        route_revoked: CancellationToken,
        host_retired: CancellationToken,
    ) -> Self {
        Self {
            session_ingress,
            host_id: host_id.into(),
            host_generation_id: host_generation_id.into(),
            route_generation,
            bound_route_id,
            grant,
            route_revoked,
            host_retired,
            hourly_hits: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Exact `CallOrigin::Ingress` principal attributed to accepted submissions.
    #[must_use]
    pub fn origin(&self) -> CallOrigin {
        CallOrigin::Ingress(IngressPrincipal {
            host_id: self.host_id.clone(),
            ingress_id: self.grant.ingress_id.clone(),
            route_generation: self.route_generation,
            revoked: self.route_revoked.clone(),
        })
    }

    /// Checks whether this handle matches the exact bound route identity and is still live.
    #[must_use]
    pub fn matches_binding(
        &self,
        host_generation_id: &str,
        route_generation: u64,
        bound_route_id: u64,
        ingress_id: &str,
    ) -> bool {
        !self.host_retired.is_cancelled()
            && !self.route_revoked.is_cancelled()
            && self.host_generation_id == host_generation_id
            && self.route_generation == route_generation
            && self.bound_route_id == bound_route_id
            && self.grant.ingress_id == ingress_id
    }

    /// Submits one bounded native Session turn input under `CallOrigin::Ingress`.
    ///
    /// Strictly enforces at the Rust host + Session boundaries:
    /// - route & generation liveness (`route_revoked`, `host_retired`)
    /// - non-empty workspace allowlist and non-`DangerFullAccess` sandbox policy
    /// - per-hour sliding-window rate cap (`max_turns_per_hour`)
    /// - direct dispatch into `SessionTurnIngress` (never through general `ApiDispatch`)
    pub async fn submit_turn(
        &self,
        submission: IngressTurnSubmission,
        peer_disconnected: Option<&CancellationToken>,
    ) -> Result<MessageReceipt> {
        if self.host_retired.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        if self.route_revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        if peer_disconnected.is_some_and(CancellationToken::is_cancelled) {
            return Err(ApiError::ShuttingDown);
        }
        if self.grant.allowed_workspaces.is_empty()
            || self.grant.max_sandbox == SandboxMode::DangerFullAccess
        {
            return Err(ApiError::Unauthorized);
        }
        let required_preset = self
            .grant
            .agent_preset
            .as_deref()
            .map(|preset| AgentPresetId::new(preset).map_err(|_| ApiError::Unauthorized))
            .transpose()?;
        if let (Some(required), Some(requested)) = (&required_preset, &submission.agent_preset_id)
            && required != requested
        {
            return Err(ApiError::Unauthorized);
        }
        let hit_ts = Instant::now();
        {
            let mut hits = self
                .hourly_hits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while hits
                .front()
                .is_some_and(|ts| hit_ts.duration_since(*ts) >= Duration::from_hours(1))
            {
                hits.pop_front();
            }
            if hits.len() >= self.grant.max_turns_per_hour as usize {
                return Err(ApiError::Capacity);
            }
            hits.push_back(hit_ts);
        }
        let policy = IngressTurnPolicy {
            allowed_workspaces: self.grant.allowed_workspaces.clone(),
            required_preset,
            max_sandbox: self.grant.max_sandbox,
        };
        let origin = self.origin();
        let fut = self
            .session_ingress
            .submit_ingress_turn(origin, &policy, submission);
        let result = tokio::select! {
            biased;
            result = fut => result.map_err(map_session_ingress_error),
            Some(()) = OptionFuture::from(peer_disconnected.map(CancellationToken::cancelled)) => {
                Err(ApiError::OutcomeUnknown)
            }
        };
        if matches!(result, Err(ApiError::Unauthorized | ApiError::Invalid(_))) {
            let mut hits = self
                .hourly_hits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(pos) = hits.iter().rposition(|ts| *ts == hit_ts) {
                hits.remove(pos);
            }
        }
        result
    }
}

/// Host-owned registry of active request-scoped handles (keyed by opaque `(host_gen, request_id)`).
#[derive(Debug, Default)]
pub struct RequestHandleTable {
    handles: Mutex<BTreeMap<String, RequestScopedHandle>>,
}

impl RequestHandleTable {
    /// Registers an active host-issued request handle until dropped.
    pub fn insert(&self, request_id: String, handle: RequestScopedHandle) {
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(request_id, handle);
    }

    /// Removes a completed or cancelled request handle.
    pub fn remove(&self, request_id: &str) {
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(request_id);
    }

    /// Looks up an active request handle (returns `None` after revocation/completion).
    #[must_use]
    pub fn get(&self, request_id: &str) -> Option<RequestScopedHandle> {
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(request_id)
            .cloned()
    }
}
