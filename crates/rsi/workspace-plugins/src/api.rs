use crate::{WorkspacePlugins, settings_spec};
use async_trait::async_trait;
use futures_util::Stream;
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistrarContract,
    ApiRegistration, ApiResponseCapacity, CallOrigin, Result, RetainedBytes,
};
use rsi_configuration_access::{ConfigurationAccess, ConfigurationAccessContract};
use rsi_execution::ExecutionLocation;
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, MetaError, PluginFactory, PreparedActivation,
};
use rsi_session_protocol::{SessionError, SessionReadContract, SessionReads, SessionTarget};
use rsi_session_surfaces::{SessionSurfaces, SessionSurfacesContract};
use rsi_settings_protocol::SettingsContract;
use rsi_workspace_plugins_api::{
    GraduateSurfaceRequest, ListWorkspacePluginsRequest, LoadWorkspacePluginRequest,
    SetWorkspacePluginApprovalRequest, WorkspacePluginDomainError, WorkspacePluginsListReply,
    graduate_operation, list_operation, load_operation, observe_operation, set_approval_operation,
};
use rsi_workspace_protocol::{
    WorkspaceError, WorkspaceId, WorkspaceIngress, WorkspaceIngressContract, WorkspaceKey,
};
use std::{
    any::Any,
    fmt,
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MAXIMUM_CONCURRENT_OBSERVERS: usize = 32;

/// Owner-authority admission returning a retained lease guard (`R6`) held across the entire mutation.
pub trait ConfigurationAdmission: fmt::Debug + Send + Sync + 'static {
    /// Admits `origin` (`CallOrigin::Local` or granted `browser_owner` device), returning an opaque
    /// lease guard that keeps configuration gate + concurrency capacity pinned until dropped.
    fn admit_owner(&self, origin: &CallOrigin) -> Result<Box<dyn Any + Send + Sync>>;
}

impl ConfigurationAdmission for ConfigurationAccess {
    fn admit_owner(&self, origin: &CallOrigin) -> Result<Box<dyn Any + Send + Sync>> {
        self.admit(origin)
            .map(|lease| Box::new(lease) as Box<dyn Any + Send + Sync>)
    }
}

#[derive(Debug)]
struct ApiState {
    owner: Arc<WorkspacePlugins>,
    owner_admission: Arc<dyn ConfigurationAdmission>,
    workspaces: Arc<dyn WorkspaceIngress>,
    reads: Arc<dyn SessionReads>,
    surfaces: Arc<SessionSurfaces>,
    execution: Execution,
    observer_slots: Arc<Semaphore>,
    tasks: TaskTracker,
    stop: CancellationToken,
}

/// Registered API owner for `rsi-workspace-plugins-api` v1.
#[derive(Debug)]
pub struct WorkspacePluginsApi {
    registrations: Vec<ApiRegistration>,
    state: Arc<ApiState>,
}

impl WorkspacePluginsApi {
    /// Registers `list/1`, `observe/1`, `load/1`, `set-approval/1`, and `graduate/1`.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        execution: Execution,
        owner: Arc<WorkspacePlugins>,
        owner_admission: Arc<dyn ConfigurationAdmission>,
        workspaces: Arc<dyn WorkspaceIngress>,
        reads: Arc<dyn SessionReads>,
        surfaces: Arc<SessionSurfaces>,
    ) -> Result<Self> {
        let state = Arc::new(ApiState {
            owner,
            owner_admission,
            workspaces,
            reads,
            surfaces,
            execution,
            observer_slots: Arc::new(Semaphore::new(MAXIMUM_CONCURRENT_OBSERVERS)),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
        });
        let registrations = vec![
            registrar.register(
                list_operation(),
                Arc::new(ListHandler {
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
                load_operation(),
                Arc::new(LoadHandler {
                    state: state.clone(),
                }),
            )?,
            registrar.register(
                set_approval_operation(),
                Arc::new(SetApprovalHandler {
                    state: state.clone(),
                }),
            )?,
            registrar.register(
                graduate_operation(),
                Arc::new(GraduateHandler {
                    state: state.clone(),
                }),
            )?,
        ];
        Ok(Self {
            registrations,
            state,
        })
    }

    /// Withdraws API registrations and drains active observer streams cleanly.
    pub async fn close(mut self) {
        self.state.stop.cancel();
        for reg in std::mem::take(&mut self.registrations) {
            reg.close().await;
        }
        self.state.tasks.close();
        self.state.tasks.wait().await;
    }
}

impl Drop for WorkspacePluginsApi {
    fn drop(&mut self) {
        self.state.stop.cancel();
    }
}

fn map_workspace_error(err: WorkspaceError) -> ApiError {
    match err {
        WorkspaceError::Api(api) => api,
        WorkspaceError::Capacity => ApiError::Capacity,
        WorkspaceError::ShuttingDown => ApiError::ShuttingDown,
        WorkspaceError::Unknown(_) => ApiError::Unavailable,
        WorkspaceError::InvalidInput(msg) => ApiError::Invalid(msg),
        other => ApiError::Backend(other.to_string()),
    }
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

async fn resolve_workspace_local_root(
    workspaces: &dyn WorkspaceIngress,
    origin: CallOrigin,
    workspace_id: &WorkspaceId,
) -> Result<Option<PathBuf>> {
    let record = workspaces
        .scoped(origin)
        .get(workspace_id)
        .await
        .map_err(map_workspace_error)?;
    match record.coordinates.location() {
        ExecutionLocation::Local => Ok(Some(PathBuf::from(record.coordinates.path()))),
        ExecutionLocation::Ssh { .. } => Ok(None),
    }
}

#[derive(Debug)]
struct ListHandler {
    state: Arc<ApiState>,
}

#[async_trait]
impl ApiHandler for ListHandler {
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
        let req: ListWorkspacePluginsRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed workspace-plugins/list request".into()))?;
        let Some(root_path) = resolve_workspace_local_root(
            self.state.workspaces.as_ref(),
            context.origin,
            &req.workspace_id,
        )
        .await?
        else {
            let unsupported = WorkspacePluginsListReply {
                workspace_id: req.workspace_id,
                supported_location: false,
                truncated: false,
                plugins: Vec::new(),
            };
            return Ok(ApiOutput::Reply(ApiMessage {
                json: capacity.encode(&unsupported)?,
                binary: None,
            }));
        };
        let owner = self.state.owner.clone();
        let ws_id = req.workspace_id;
        let outcome =
            tokio::task::spawn_blocking(move || owner.list_local_sync(&ws_id, &root_path))
                .await
                .map_err(|_| ApiError::Backend("workspace-plugins/list worker failed".into()))?;
        match outcome {
            Ok(reply) => Ok(ApiOutput::Reply(ApiMessage {
                json: capacity.encode(&reply)?,
                binary: None,
            })),
            Err(domain_err) => Err(ApiError::Domain(capacity.encode(&domain_err)?)),
        }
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
        let req: ListWorkspacePluginsRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed workspace-plugins/observe request".into()))?;
        let slot = self
            .state
            .observer_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let root_opt = resolve_workspace_local_root(
            self.state.workspaces.as_ref(),
            context.origin.clone(),
            &req.workspace_id,
        )
        .await?;

        let stop = self.state.stop.child_token();
        let (sender, receiver) = mpsc::channel(1);
        let stream = ForwardedStream {
            receiver,
            stop: stop.clone(),
        };
        let state = self.state.clone();
        let ws_id = req.workspace_id;
        let token = self.state.tasks.token();
        self.state.execution.spawn(async move {
            let (_slot, _token) = (slot, token);
            let revoked = match context.origin {
                CallOrigin::Local => CancellationToken::new(),
                CallOrigin::Device(device) => device.revoked,
            };
            let mut change_rx = state.owner.subscribe_changes();
            let mut last_settings_rev = state.owner.settings_revision();

            let produce = async {
                let ApiResponseCapacity::Subscription { budget, maximum } = output else {
                    return Err::<(), ApiError>(ApiError::Unavailable);
                };
                let mut first = true;
                loop {
                    if !first {
                        loop {
                            tokio::select! {
                                res = change_rx.changed() => {
                                    res.map_err(|_| ApiError::ShuttingDown)?;
                                    break;
                                }
                                () = tokio::time::sleep(Duration::from_secs(2)) => {
                                    if state.owner.settings_revision() != last_settings_rev {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    first = false;
                    let _ = *change_rx.borrow_and_update();
                    last_settings_rev = state.owner.settings_revision();

                    let reply = match &root_opt {
                        Some(root_path) => {
                            let owner = state.owner.clone();
                            let ws = ws_id.clone();
                            let root = root_path.clone();
                            let outcome = tokio::task::spawn_blocking(move || {
                                owner.list_local_sync(&ws, &root)
                            })
                            .await
                            .map_err(|_| {
                                ApiError::Backend("workspace-plugins/observe worker failed".into())
                            })?;
                            match outcome {
                                Ok(rep) => rep,
                                Err(domain_err) => {
                                    let cap = budget.reserve(maximum)?;
                                    return Err(ApiError::Domain(cap.encode(&domain_err)?));
                                }
                            }
                        }
                        None => WorkspacePluginsListReply {
                            workspace_id: ws_id.clone(),
                            supported_location: false,
                            truncated: false,
                            plugins: Vec::new(),
                        },
                    };
                    let permit = sender.reserve().await.map_err(|_| ApiError::Unavailable)?;
                    let capacity = budget.reserve(maximum)?;
                    let json = capacity.encode(&reply)?;
                    permit.send(Ok(ApiMessage { json, binary: None }));
                }
            };

            let result = tokio::select! {
                biased;
                () = stop.cancelled() => Err(ApiError::ShuttingDown),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                res = produce => res,
            };
            if let Err(err) = result {
                let _ = sender.try_send(Err(err));
            }
        });
        Ok(ApiOutput::Stream(Box::pin(stream)))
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

#[derive(Debug)]
struct LoadHandler {
    state: Arc<ApiState>,
}

#[async_trait]
impl ApiHandler for LoadHandler {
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
        let req: LoadWorkspacePluginRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed workspace-plugins/load request".into()))?;
        req.validate()?;
        let Some(root_path) = resolve_workspace_local_root(
            self.state.workspaces.as_ref(),
            context.origin,
            &req.workspace_id,
        )
        .await?
        else {
            let err = WorkspacePluginDomainError {
                code: "unsupported_location".into(),
                message: "workspace plugins are supported only on Local workspaces".into(),
                content_sha256: None,
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        };
        let owner = self.state.owner.clone();
        let ws_id = req.workspace_id;
        let pid = req.plugin_id;
        let outcome =
            tokio::task::spawn_blocking(move || owner.load_verified_sync(&ws_id, &root_path, &pid))
                .await
                .map_err(|_| ApiError::Backend("workspace-plugins/load worker failed".into()))?;
        match outcome {
            Ok(loaded) => Ok(ApiOutput::Reply(ApiMessage {
                json: capacity.encode(&loaded)?,
                binary: None,
            })),
            Err(domain_err) => Err(ApiError::Domain(capacity.encode(&domain_err)?)),
        }
    }
}

#[derive(Debug)]
struct SetApprovalHandler {
    state: Arc<ApiState>,
}

#[async_trait]
impl ApiHandler for SetApprovalHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let capacity = output.into_finite()?;
        let cred_origin = context.credential_origin();
        // R6: Acquire AND retain owner lease across the entire async mutation!
        let _owner_lease = self.state.owner_admission.admit_owner(&cred_origin)?;
        let req: SetWorkspacePluginApprovalRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| {
                ApiError::Invalid("malformed workspace-plugins/set-approval request".into())
            })?;
        req.validate()?;
        let Some(root_path) = resolve_workspace_local_root(
            self.state.workspaces.as_ref(),
            context.origin,
            &req.workspace_id,
        )
        .await?
        else {
            let err = WorkspacePluginDomainError {
                code: "unsupported_location".into(),
                message: "workspace plugins are supported only on Local workspaces".into(),
                content_sha256: None,
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        };
        if matches!(&cred_origin, CallOrigin::Device(dev) if dev.revoked.is_cancelled()) {
            return Err(ApiError::Unauthorized);
        }
        match self
            .state
            .owner
            .set_approval(&req.workspace_id, &root_path, &req)
            .await
        {
            Ok(receipt) => Ok(ApiOutput::Reply(ApiMessage {
                json: capacity.encode(&receipt)?,
                binary: None,
            })),
            Err(domain_err) => Err(ApiError::Domain(capacity.encode(&domain_err)?)),
        }
    }
}

#[derive(Debug)]
struct GraduateHandler {
    state: Arc<ApiState>,
}

#[async_trait]
impl ApiHandler for GraduateHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let capacity = output.into_finite()?;
        let cred_origin = context.credential_origin();
        // R6: Acquire AND retain owner lease across the entire async graduation!
        let _owner_lease = self.state.owner_admission.admit_owner(&cred_origin)?;
        let req: GraduateSurfaceRequest =
            serde_json::from_slice(input.as_bytes()).map_err(|_| {
                ApiError::Invalid("malformed workspace-plugins/graduate request".into())
            })?;
        req.validate()?;

        let session_id = SessionId::new(req.session_id.clone())
            .map_err(|_| ApiError::Invalid("invalid SessionId".into()))?;
        let target = SessionTarget {
            session_id: session_id.clone(),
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
        if !matches!(
            lease.header().coordinates().location(),
            ExecutionLocation::Local
        ) {
            let err = WorkspacePluginDomainError {
                code: "unsupported_location".into(),
                message: "workspace plugin graduation requires a Local Session workspace".into(),
                content_sha256: None,
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        }

        let Some(live_surface) = self
            .state
            .surfaces
            .get_surface(&session_id, &req.surface_id)
        else {
            let err = WorkspacePluginDomainError {
                code: "surface_not_found".into(),
                message: format!(
                    "live surface `{}` is not mounted in Session `{}`",
                    req.surface_id,
                    session_id.as_str()
                ),
                content_sha256: None,
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        };
        // R5: Enforce optimistic concurrency revision fence on graduation!
        if live_surface.revision != req.expected_revision {
            let err = WorkspacePluginDomainError {
                code: "stale_surface_revision".into(),
                message: format!(
                    "expected surface `{}` revision {}, actual is {}",
                    req.surface_id, req.expected_revision, live_surface.revision
                ),
                content_sha256: None,
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        }

        let ws_key = WorkspaceKey::from_coordinates(lease.header().coordinates());
        let registry = self.state.workspaces.scoped(context.origin);
        let ws_record = match registry.find(&ws_key).await.map_err(map_workspace_error)? {
            Some(rec) => rec,
            None => registry
                .get_or_create(std::path::Path::new(lease.header().canonical_cwd()))
                .await
                .map_err(map_workspace_error)?,
        };
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        if matches!(&cred_origin, CallOrigin::Device(dev) if dev.revoked.is_cancelled()) {
            return Err(ApiError::Unauthorized);
        }
        let root_path = PathBuf::from(ws_record.coordinates.path());

        match self
            .state
            .owner
            .graduate_surface(
                &ws_record.id,
                &root_path,
                &req.plugin_id,
                live_surface,
                req.overwrite,
            )
            .await
        {
            Ok(receipt) => Ok(ApiOutput::Reply(ApiMessage {
                json: capacity.encode(&receipt)?,
                binary: None,
            })),
            Err(domain_err) => Err(ApiError::Domain(capacity.encode(&domain_err)?)),
        }
    }
}

/// Service-scope plugin factory registering `rsi.workspace-plugins` in Settings and exposing `rsi-workspace-plugins-api` v1.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkspacePluginsFactory;

#[async_trait]
impl PluginFactory for WorkspacePluginsFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "workspace-plugins configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<SettingsContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<WorkspaceIngressContract>()
            .requiring_local::<SessionReadContract>()
            .requiring_local::<SessionSurfacesContract>()
            .requiring_local::<ApiRegistrarContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let settings = plan.local::<SettingsContract>()?;
        let registration = settings
            .register(settings_spec())
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        let owner = Arc::new(WorkspacePlugins::new(registration.scope));
        let settings_lease = registration.lease;

        let configuration = plan.local::<ConfigurationAccessContract>()?;
        let workspaces = plan.local::<WorkspaceIngressContract>()?;
        let reads = plan.local::<SessionReadContract>()?;
        let surfaces = plan.local::<SessionSurfacesContract>()?;
        let registrar = plan.local::<ApiRegistrarContract>()?;

        let api = WorkspacePluginsApi::register(
            registrar.as_ref(),
            plan.context().runtime().execution().clone(),
            owner,
            configuration,
            workspaces,
            reads,
            surfaces,
        )
        .map_err(|e| MetaError::Activation(e.to_string()))?;

        plan.defer(
            "close workspace-plugins API and release Settings namespace",
            Box::new(move || {
                Box::pin(async move {
                    api.close().await;
                    drop(settings_lease);
                    Ok(())
                })
            }),
        )
    }
}
