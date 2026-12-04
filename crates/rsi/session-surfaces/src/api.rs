use crate::{SessionSurfaces, SessionSurfacesContract, SurfaceError};
use async_trait::async_trait;
use futures_util::Stream;
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistrarContract,
    ApiRegistration, ApiResponseCapacity, CallOrigin, Result, RetainedBytes,
};
use rsi_execution::{ExecutionLocation, ExecutionResolver, ExecutionResolverContract};
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, MetaError, PluginFactory, PreparedActivation,
};
use rsi_session_protocol::{SessionError, SessionReadContract, SessionReads, SessionTarget};
use rsi_session_surfaces_api::{
    ReadWorkspaceTextReply, ReadWorkspaceTextRequest, SessionSurfacesTargetRequest,
    SurfaceDomainError, get_operation, observe_operation, read_workspace_text_operation,
};
use rsi_workspace_protocol::{WorkspaceIngress, WorkspaceIngressContract, WorkspaceKey};
use std::{
    io::Read as _,
    path::{Component, Path},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MAXIMUM_CONCURRENT_OBSERVERS: usize = 32;
const MAXIMUM_WORKSPACE_READ_TEXT_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct ApiState {
    surfaces: Arc<SessionSurfaces>,
    reads: Arc<dyn SessionReads>,
    resolver: Option<Arc<dyn ExecutionResolver>>,
    workspaces: Option<Arc<dyn WorkspaceIngress>>,
    execution: Execution,
    observer_slots: Arc<Semaphore>,
    tasks: TaskTracker,
    stop: CancellationToken,
}

/// Registered API owner for `rsi-session-surfaces-api` v1.
#[derive(Debug)]
pub struct SessionSurfacesApi {
    registrations: Vec<ApiRegistration>,
    state: Arc<ApiState>,
}

impl SessionSurfacesApi {
    /// Registers `session-surfaces/get/1`, `observe/1`, and `read-workspace-text/1`.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        execution: Execution,
        surfaces: Arc<SessionSurfaces>,
        reads: Arc<dyn SessionReads>,
        resolver: Option<Arc<dyn ExecutionResolver>>,
    ) -> Result<Self> {
        Self::register_with_workspaces(registrar, execution, surfaces, reads, resolver, None)
    }

    /// Registers `session-surfaces/get/1`, `observe/1`, and `read-workspace-text/1` with optional workspace verification.
    pub fn register_with_workspaces(
        registrar: &dyn ApiRegistrar,
        execution: Execution,
        surfaces: Arc<SessionSurfaces>,
        reads: Arc<dyn SessionReads>,
        resolver: Option<Arc<dyn ExecutionResolver>>,
        workspaces: Option<Arc<dyn WorkspaceIngress>>,
    ) -> Result<Self> {
        let state = Arc::new(ApiState {
            surfaces,
            reads,
            resolver,
            workspaces,
            execution,
            observer_slots: Arc::new(Semaphore::new(MAXIMUM_CONCURRENT_OBSERVERS)),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
        });
        let registrations = vec![
            registrar.register(
                get_operation(),
                Arc::new(GetHandler {
                    state: state.clone(),
                }),
            )?,
            registrar.register(
                observe_operation(),
                Arc::new(ObserveHandler {
                    state: state.clone(),
                }),
            )?,
            registrar.register(
                read_workspace_text_operation(),
                Arc::new(ReadWorkspaceTextHandler {
                    state: state.clone(),
                }),
            )?,
        ];
        Ok(Self {
            registrations,
            state,
        })
    }

    /// Cancels active observers and drains background tasks.
    pub async fn close(mut self) {
        self.state.stop.cancel();
        for reg in std::mem::take(&mut self.registrations) {
            reg.close().await;
        }
        self.state.tasks.close();
        self.state.tasks.wait().await;
    }
}

impl Drop for SessionSurfacesApi {
    fn drop(&mut self) {
        self.state.stop.cancel();
    }
}

fn parse_target(req: &SessionSurfacesTargetRequest) -> Result<SessionTarget> {
    req.validate()?;
    let session_id = SessionId::new(req.session_id.clone())
        .map_err(|_| ApiError::Invalid("invalid SessionId".into()))?;
    let target = SessionTarget {
        session_id,
        header_key: req.header_key.clone(),
    };
    target
        .validate()
        .map_err(|_| ApiError::Invalid("invalid SessionTarget".into()))?;
    Ok(target)
}

fn map_session_error(err: SessionError) -> ApiError {
    match err {
        SessionError::Api(api) => api,
        SessionError::Invalid(msg) => ApiError::Invalid(msg),
        SessionError::NotFound(_) => ApiError::Unavailable,
        SessionError::Capacity => ApiError::Capacity,
        SessionError::ShuttingDown => ApiError::ShuttingDown,
        other => ApiError::Backend(other.to_string()),
    }
}

#[derive(Debug)]
struct GetHandler {
    state: Arc<ApiState>,
}

#[async_trait]
impl ApiHandler for GetHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let capacity = output.into_finite()?;
        if matches!(&context.origin, CallOrigin::Device(dev) if dev.revoked.is_cancelled()) {
            return Err(ApiError::Unauthorized);
        }
        let req: SessionSurfacesTargetRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed session-surfaces/get request".into()))?;
        let target = parse_target(&req)?;
        let lease = self
            .state
            .reads
            .acquire(context.origin, (&target).into())
            .await
            .map_err(map_session_error)?;
        // R23: Tentative `Closing` cancels `lease.is_retiring()` before purge is confirmed (and may reopen!).
        // Confirmed retirement cleans up via `SessionRetirementCleanup`; read/observe handlers only exit with `Unavailable`.
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        let snap = self.state.surfaces.get(&target.session_id);
        Ok(ApiOutput::Reply(ApiMessage {
            json: capacity.encode(&snap)?,
            binary: None,
        }))
    }
}

#[derive(Debug)]
struct ObserveHandler {
    state: Arc<ApiState>,
}

#[async_trait]
impl ApiHandler for ObserveHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        if !matches!(output, ApiResponseCapacity::Subscription { .. }) {
            return Err(ApiError::Unavailable);
        }
        if matches!(&context.origin, CallOrigin::Device(dev) if dev.revoked.is_cancelled()) {
            return Err(ApiError::Unauthorized);
        }
        let req: SessionSurfacesTargetRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed session-surfaces/observe request".into()))?;
        let target = parse_target(&req)?;
        let slot = self
            .state
            .observer_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let lease = self
            .state
            .reads
            .acquire(context.origin.clone(), (&target).into())
            .await
            .map_err(map_session_error)?;
        // R23: Tentative `Closing` cancels `lease.is_retiring()` before purge is confirmed (and may reopen!).
        // Confirmed retirement cleans up via `SessionRetirementCleanup`; read/observe handlers only exit with `Unavailable`.
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        let mut sub = self
            .state
            .surfaces
            .subscribe(&target.session_id)
            .map_err(|e| match e {
                SurfaceError::Closed => ApiError::ShuttingDown,
                _ => ApiError::Unavailable,
            })?;

        let stop = self.state.stop.child_token();
        let (sender, receiver) = mpsc::channel(1);
        let stream = ForwardedStream {
            receiver,
            stop: stop.clone(),
        };
        let token = self.state.tasks.token();
        self.state.execution.spawn(async move {
            let (_slot, _token) = (slot, token);
            let revoked = match context.origin {
                CallOrigin::Local => CancellationToken::new(),
                CallOrigin::Device(device) => device.revoked,
            };
            let fence = lease.fence();
            drop(lease);
            let produce = async {
                let ApiResponseCapacity::Subscription { budget, maximum } = output else {
                    return Err::<(), ApiError>(ApiError::Unavailable);
                };
                let mut first = true;
                loop {
                    if !first {
                        sub.receiver_mut()
                            .changed()
                            .await
                            .map_err(|_| ApiError::ShuttingDown)?;
                    }
                    first = false;
                    if fence.is_retiring() {
                        return Err(ApiError::Unavailable);
                    }
                    let snap = Arc::clone(&*sub.receiver_mut().borrow_and_update());
                    let permit = sender.reserve().await.map_err(|_| ApiError::Unavailable)?;
                    let capacity = budget.reserve(maximum)?;
                    let json = capacity.encode(snap.as_ref())?;
                    permit.send(Ok(ApiMessage { json, binary: None }));
                }
            };
            let result = tokio::select! {
                biased;
                () = stop.cancelled() => Err(ApiError::ShuttingDown),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                () = fence.retiring().cancelled() => Err(ApiError::Unavailable),
                res = produce => res,
            };
            drop(sub);
            if let Err(err) = result {
                let _ = sender.try_send(Err(err));
            }
        });
        Ok(ApiOutput::Stream(Box::pin(stream)))
    }
}

#[derive(Debug)]
struct ReadWorkspaceTextHandler {
    state: Arc<ApiState>,
}

fn read_confined_workspace_utf8(
    workspace_root: &Path,
    rel_str: &str,
) -> std::result::Result<ReadWorkspaceTextReply, SurfaceDomainError> {
    let rel = Path::new(rel_str);
    if rel.as_os_str().is_empty()
        || rel.is_absolute()
        || rel.components().any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(SurfaceDomainError {
            code: "invalid_path".into(),
            message: "workspace_read_text requires a normalized relative path".into(),
        });
    }
    let root_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(workspace_root).map_err(|e| {
            SurfaceDomainError {
                code: "workspace_unavailable".into(),
                message: format!("cannot open workspace root no-follow: {e}"),
            }
        })?;
    let file = rsi_files_native_fs::open_relative_file_no_follow(&root_dir, rel).map_err(|e| {
        let code = if rsi_files_native_fs::is_link_rejection(&e) {
            "symlink_rejected"
        } else if e.kind() == std::io::ErrorKind::NotFound {
            "not_found"
        } else {
            "io_error"
        };
        SurfaceDomainError {
            code: code.into(),
            message: format!("cannot open `{rel_str}`: {e}"),
        }
    })?;
    let meta = file.metadata().map_err(|e| SurfaceDomainError {
        code: "io_error".into(),
        message: format!("cannot stat `{rel_str}`: {e}"),
    })?;
    if !meta.is_file() {
        return Err(SurfaceDomainError {
            code: "not_regular_file".into(),
            message: format!("`{rel_str}` is not a regular file"),
        });
    }
    let mut raw = Vec::with_capacity(MAXIMUM_WORKSPACE_READ_TEXT_BYTES + 1);
    file.take((MAXIMUM_WORKSPACE_READ_TEXT_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| SurfaceDomainError {
            code: "io_error".into(),
            message: format!("cannot read `{rel_str}`: {e}"),
        })?;
    let truncated = raw.len() > MAXIMUM_WORKSPACE_READ_TEXT_BYTES;
    if truncated {
        raw.truncate(MAXIMUM_WORKSPACE_READ_TEXT_BYTES);
    }
    let text = match std::str::from_utf8(&raw) {
        Ok(valid) => valid.to_owned(),
        Err(err) if truncated && err.error_len().is_none() => {
            std::str::from_utf8(&raw[..err.valid_up_to()])
                .map_err(|_| SurfaceDomainError {
                    code: "not_utf8".into(),
                    message: format!("`{rel_str}` is not valid UTF-8 text"),
                })?
                .to_owned()
        }
        Err(_) => {
            return Err(SurfaceDomainError {
                code: "not_utf8".into(),
                message: format!("`{rel_str}` is not valid UTF-8 text"),
            });
        }
    };
    Ok(ReadWorkspaceTextReply {
        path: rel_str.replace('\\', "/"),
        text,
        truncated,
    })
}

#[async_trait]
impl ApiHandler for ReadWorkspaceTextHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let capacity = output.into_finite()?;
        if matches!(&context.origin, CallOrigin::Device(dev) if dev.revoked.is_cancelled()) {
            return Err(ApiError::Unauthorized);
        }
        let req: ReadWorkspaceTextRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed read-workspace-text request".into()))?;
        req.validate()?;
        let session_id = SessionId::new(req.session_id.clone())
            .map_err(|_| ApiError::Invalid("invalid SessionId".into()))?;
        let target = SessionTarget {
            session_id,
            header_key: req.header_key.clone(),
        };
        target
            .validate()
            .map_err(|_| ApiError::Invalid("invalid SessionTarget".into()))?;
        let lease = self
            .state
            .reads
            .acquire(context.origin.clone(), (&target).into())
            .await
            .map_err(map_session_error)?;
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        if let Some(resolver) = &self.state.resolver {
            let _exec_lease = resolver
                .lease(
                    context.origin.clone(),
                    lease.header().coordinates().location(),
                )
                .map_err(|_| ApiError::Unauthorized)?;
        }
        // R7: If the caller supplies `expected_workspace_id` (e.g. a workspace-scoped plugin),
        // enforce that the target Session's coordinates match that exact registered WorkspaceId!
        if let Some(expected_ws) = &req.expected_workspace_id
            && let Some(workspaces) = &self.state.workspaces
        {
            let ws_rec = workspaces
                .scoped(context.origin)
                .get(expected_ws)
                .await
                .map_err(|_| ApiError::Unavailable)?;
            if WorkspaceKey::from_coordinates(&ws_rec.coordinates)
                != WorkspaceKey::from_coordinates(lease.header().coordinates())
            {
                let err = SurfaceDomainError {
                    code: "workspace_mismatch".into(),
                    message: "target Session does not belong to expected_workspace_id".into(),
                };
                return Err(ApiError::Domain(capacity.encode(&err)?));
            }
        }
        if !matches!(
            lease.header().coordinates().location(),
            ExecutionLocation::Local
        ) {
            let err = SurfaceDomainError {
                code: "unsupported_location".into(),
                message: "workspace_read_text requires a Local Session workspace".into(),
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        }
        let cwd = std::path::PathBuf::from(lease.header().canonical_cwd());
        let rel = req.path;
        let outcome = tokio::task::spawn_blocking(move || read_confined_workspace_utf8(&cwd, &rel))
            .await
            .map_err(|_| ApiError::Backend("workspace_read_text worker failed".into()))?;
        match outcome {
            Ok(reply) => Ok(ApiOutput::Reply(ApiMessage {
                json: capacity.encode(&reply)?,
                binary: None,
            })),
            Err(domain_err) => Err(ApiError::Domain(capacity.encode(&domain_err)?)),
        }
    }
}

struct ForwardedStream {
    receiver: mpsc::Receiver<Result<ApiMessage>>,
    stop: CancellationToken,
}
impl Stream for ForwardedStream {
    type Item = Result<ApiMessage>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.receiver.poll_recv(cx)
    }
}
impl Drop for ForwardedStream {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Service-scope API factory registering `rsi-session-surfaces-api` v1 operations.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionSurfacesApiFactory;

#[async_trait]
impl PluginFactory for SessionSurfacesApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "SessionSurfacesApi configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<SessionSurfacesContract>()
            .requiring_local::<SessionReadContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let surfaces = plan.local::<SessionSurfacesContract>()?;
        let reads = plan.local::<SessionReadContract>()?;
        let resolver = plan.context().lookup_local::<ExecutionResolverContract>();
        let workspaces = plan.context().lookup_local::<WorkspaceIngressContract>();
        let api = SessionSurfacesApi::register_with_workspaces(
            registrar.as_ref(),
            plan.context().runtime().execution().clone(),
            surfaces,
            reads,
            resolver,
            workspaces,
        )
        .map_err(|e| MetaError::Activation(e.to_string()))?;
        plan.defer(
            "close Session surfaces API",
            Box::new(move || {
                Box::pin(async move {
                    api.close().await;
                    Ok(())
                })
            }),
        )
    }
}
