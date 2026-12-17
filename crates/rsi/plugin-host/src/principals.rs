//! Isolated reverse-call principal handles (`RequestScopedHandle`, `BackgroundOwnerHandle`, `ScopedReaderHandle`).

use futures_util::{StreamExt as _, stream};
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiDispatch, ApiError, ApiMessage, ApiOutput, ApiStream, AuthenticatedDevice, CallOrigin,
    CallShape, DeviceId, OperationAccess, OperationCall, Result, RetainedBytes,
};
use serde_json::Value;
use std::{collections::BTreeSet, fmt, sync::Arc};
use tokio_util::sync::CancellationToken;

fn is_owner_only_configuration_mutation(call: &OperationCall, access: OperationAccess) -> bool {
    if access == OperationAccess::Local {
        return true;
    }
    let protocol = call.key.protocol.name.as_str();
    if matches!(
        protocol,
        "rsi.configuration.api" | "rsi.device.api" | "rsi.native.addons" | "rsi.native-addons.api"
    ) && call.shape == CallShape::Mutation
    {
        return true;
    }
    if protocol == "rsi.settings.api" && call.shape == CallShape::Mutation {
        return true;
    }
    if matches!(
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
    ) && call.shape == CallShape::Mutation
    {
        return true;
    }
    false
}

fn extract_target_session_id(input: &[u8]) -> Option<SessionId> {
    let value: Value = serde_json::from_slice(input).ok()?;
    let obj = value.as_object()?;
    let candidate = obj
        .get("session_id")
        .or_else(|| obj.get("session"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)?;
    SessionId::new(candidate).ok()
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
            (CallOrigin::Device(_), None) => false,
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
        if let CallOrigin::Device(dev) = &self.origin
            && dev.revoked.is_cancelled()
        {
            return Err(ApiError::Unauthorized);
        }
        let spec = self.dispatch.operation(&operation.key, &self.origin)?;
        if !self.is_owner && is_owner_only_configuration_mutation(operation, spec.access) {
            return Err(ApiError::Unauthorized);
        }
        dispatch_with_disconnect_fence(
            self.dispatch.as_ref(),
            operation,
            self.origin.clone(),
            self.browser_owner.clone(),
            payload,
            &self.cancelled,
            peer_disconnected,
        )
        .await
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
            device: AuthenticatedDevice {
                id: background_device_id,
                revoked: host_retired,
            },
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
        let origin = CallOrigin::Device(self.device.clone());
        let spec = self
            .dispatch
            .operation(&operation.key, &origin)
            .map_err(|err| match err {
                ApiError::UnknownOperation => ApiError::Unauthorized,
                other => other,
            })?;
        if is_owner_only_configuration_mutation(operation, spec.access) {
            return Err(ApiError::Unauthorized);
        }
        dispatch_with_disconnect_fence(
            self.dispatch.as_ref(),
            operation,
            origin,
            Some(self.browser_owner.clone()),
            payload,
            &self.device.revoked,
            peer_disconnected,
        )
        .await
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
            device: AuthenticatedDevice {
                id: reader_id,
                revoked,
            },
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
        if self.device.revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        if operation.shape == CallShape::Mutation {
            return Err(ApiError::Unauthorized);
        }
        let Some(target_session) = extract_target_session_id(payload) else {
            return Err(ApiError::Unauthorized);
        };
        if !self.allowed_sessions.contains(&target_session) {
            return Err(ApiError::Unauthorized);
        }
        let origin = CallOrigin::Device(self.device.clone());
        let spec = self
            .dispatch
            .operation(&operation.key, &origin)
            .map_err(|err| match err {
                ApiError::UnknownOperation => ApiError::Unauthorized,
                other => other,
            })?;
        if spec.access == OperationAccess::Local {
            return Err(ApiError::Unauthorized);
        }
        let output = dispatch_with_disconnect_fence(
            self.dispatch.as_ref(),
            operation,
            origin,
            self.browser_owner.clone(),
            payload,
            &self.device.revoked,
            peer_disconnected,
        )
        .await?;
        Ok(match output {
            ApiOutput::Reply(reply) => ApiOutput::Reply(reply),
            ApiOutput::Stream(inner) => {
                let revoked = self.device.revoked.clone();
                let gated = stream::unfold(
                    (inner, revoked, false),
                    |(mut inner, revoked, done)| async move {
                        if done {
                            return None;
                        }
                        if revoked.is_cancelled() {
                            return Some((Err(ApiError::Unauthorized), (inner, revoked, true)));
                        }
                        tokio::select! {
                            biased;
                            () = revoked.cancelled() => Some((Err(ApiError::Unauthorized), (inner, revoked, true))),
                            next = inner.next() => next.map(|item| (item, (inner, revoked, false))),
                        }
                    },
                );
                ApiOutput::Stream(ApiStream::new(gated))
            }
        })
    }
}

async fn dispatch_with_disconnect_fence(
    dispatch: &dyn ApiDispatch,
    operation: &OperationCall,
    origin: CallOrigin,
    browser_owner: Option<DeviceId>,
    payload: &[u8],
    caller_cancel: &CancellationToken,
    peer_disconnected: Option<&CancellationToken>,
) -> Result<ApiOutput> {
    let invocation = dispatch.admit_with_browser_owner(operation, origin, browser_owner)?;
    let is_mutation = operation.shape == CallShape::Mutation;
    let input: RetainedBytes = invocation.input_budget().copy(payload)?;
    let mut fut = invocation.invoke(input);
    let disconnected = async {
        match peer_disconnected {
            Some(token) => token.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        biased;
        result = &mut fut => result,
        () = disconnected => {
            if is_mutation {
                // Mutation has already entered invoke(): keep domain work alive on its own task/owner
                // and surface OutcomeUnknown so callers reconcile rather than replaying side effects.
                tokio::spawn(async move {
                    let _ = fut.await;
                });
                Err(ApiError::Backend("plugin peer disconnected".into()).after_dispatch(true))
            } else {
                Err(ApiError::ShuttingDown)
            }
        }
        () = caller_cancel.cancelled(), if !is_mutation => {
            Err(ApiError::Unauthorized)
        }
    }
}

/// Helper to read all finite JSON bytes from [`ApiOutput::Reply`].
pub fn expect_reply_message(output: ApiOutput) -> Result<ApiMessage> {
    match output {
        ApiOutput::Reply(msg) => Ok(msg),
        ApiOutput::Stream(_) => Err(ApiError::CallShapeMismatch),
    }
}
