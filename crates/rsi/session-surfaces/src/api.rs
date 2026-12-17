use crate::{SessionSurfaces, SessionSurfacesContract};
use async_trait::async_trait;
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistrarContract,
    ApiRegistration, ApiResponseCapacity, ApiStream, Result, RetainedBytes,
};
use rsi_execution::{ExecutionLocation, ExecutionResolver, ExecutionResolverContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_session_protocol::{SessionError, SessionReadContract, SessionReads};
use rsi_session_surfaces_api::{
    ReadWorkspaceTextReply, ReadWorkspaceTextRequest, SessionSurfacesTargetRequest,
    SurfaceDomainError, get_operation, observe_operation, read_workspace_text_operation,
};
use rsi_workspace_protocol::{WorkspaceIngress, WorkspaceIngressContract, WorkspaceKey};
use std::{
    io::Read as _,
    path::{Component, Path},
    sync::Arc,
};

const MAXIMUM_WORKSPACE_READ_TEXT_BYTES: usize = 64 * 1024;

/// Registered API owner for `rsi-session-surfaces-api` v2.
#[derive(Debug)]
pub struct SessionSurfacesApi {
    registrations: [ApiRegistration; 3],
}

impl SessionSurfacesApi {
    /// Registers the Session surface operations against the Host's available workspace services.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        surfaces: Arc<SessionSurfaces>,
        reads: Arc<dyn SessionReads>,
        resolver: Option<Arc<dyn ExecutionResolver>>,
        workspaces: Option<Arc<dyn WorkspaceIngress>>,
    ) -> Result<Self> {
        let snapshots = Arc::new(Snapshots {
            surfaces,
            reads: reads.clone(),
        });
        let registrations = [
            registrar.register(get_operation(), snapshots.clone())?,
            registrar.register(observe_operation(), snapshots)?,
            registrar.register(
                read_workspace_text_operation(),
                Arc::new(ReadWorkspaceTextHandler {
                    reads,
                    resolver,
                    workspaces,
                }),
            )?,
        ];
        Ok(Self { registrations })
    }

    /// Withdraws all three registrations and drains their admitted work.
    pub async fn close(self) {
        let [get, observe, read] = self.registrations;
        tokio::join!(get.close(), observe.close(), read.close());
    }
}

fn parse_session_id(id: String) -> Result<SessionId> {
    SessionId::new(id).map_err(|_| ApiError::Invalid("invalid SessionId".into()))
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
struct Snapshots {
    surfaces: Arc<SessionSurfaces>,
    reads: Arc<dyn SessionReads>,
}

#[async_trait]
impl ApiHandler for Snapshots {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let req: SessionSurfacesTargetRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed Session surface target".into()))?;
        let target = parse_session_id(req.session_id)?;
        let lease = self
            .reads
            .acquire(context.origin, &target)
            .await
            .map_err(map_session_error)?;
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        let (budget, maximum) = match output {
            ApiResponseCapacity::Finite(capacity) => {
                return Ok(ApiOutput::Reply(ApiMessage {
                    json: capacity.encode(&self.surfaces.get(&target))?,
                    binary: None,
                }));
            }
            ApiResponseCapacity::Subscription { budget, maximum } => (budget, maximum),
        };
        let mut sub = self
            .surfaces
            .subscribe(&target)
            .map_err(|_| ApiError::ShuttingDown)?;
        let fence = lease.fence().clone();
        let frames = async_stream::try_stream! {
            while let Some(snapshot) = sub.next_snapshot().await {
                let json = budget.encode(&snapshot, maximum)?;
                drop(snapshot);
                yield ApiMessage { json, binary: None };
            }
        };
        Ok(ApiOutput::Stream(ApiStream::guarded(frames, async move {
            fence.retired().await;
            ApiError::Unavailable
        })))
    }
}

#[derive(Debug)]
struct ReadWorkspaceTextHandler {
    reads: Arc<dyn SessionReads>,
    resolver: Option<Arc<dyn ExecutionResolver>>,
    workspaces: Option<Arc<dyn WorkspaceIngress>>,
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
        let req: ReadWorkspaceTextRequest = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("malformed read-workspace-text request".into()))?;
        req.validate()?;
        let session_id = parse_session_id(req.session_id)?;
        let lease = self
            .reads
            .acquire(context.origin.clone(), &session_id)
            .await
            .map_err(map_session_error)?;
        if lease.is_retiring() {
            return Err(ApiError::Unavailable);
        }
        if let Some(resolver) = &self.resolver {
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
            && let Some(workspaces) = &self.workspaces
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

/// Service-scope API factory registering `rsi-session-surfaces-api` v2 operations.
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
        let api =
            SessionSurfacesApi::register(registrar.as_ref(), surfaces, reads, resolver, workspaces)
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
