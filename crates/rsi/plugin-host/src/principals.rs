//! Isolated reverse-call principal handles (`RequestScopedHandle`, `BackgroundOwnerHandle`, `ScopedReaderHandle`).

use futures_util::future::OptionFuture;
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiDispatch, ApiError, ApiInvocation, ApiMessage, ApiOutput, ApiStream, AuthenticatedDevice,
    CallOrigin, CallShape, DeviceId, OperationCall, RequestEncoding, Result,
};
use serde::Deserialize;
use std::{collections::BTreeSet, fmt, sync::Arc};
use tokio_util::sync::CancellationToken;

fn is_owner_only_configuration_mutation(call: &OperationCall) -> bool {
    call.shape == CallShape::Mutation
        && (matches!(
            call.key.protocol.name.as_str(),
            "rsi.configuration.api"
                | "rsi.device.api"
                | "rsi.native.addons"
                | "rsi.native-addons.api"
                | "rsi.settings.api"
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
