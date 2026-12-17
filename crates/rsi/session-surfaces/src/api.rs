use crate::{SessionSurfaces, SessionSurfacesContract};
use async_trait::async_trait;
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistrarContract,
    ApiRegistration, ApiResponseCapacity, ApiStream, Result, RetainedBytes,
};
use rsi_execution::{
    ExecutionAdmissionKind, ExecutionLocation, ExecutionResolver, ExecutionResolverContract,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_session_protocol::{SessionError, SessionReadContract, SessionReads};
use rsi_session_surfaces_api::{
    MAXIMUM_WORKSPACE_READ_TEXT_BYTES, ReadWorkspaceTextReply, ReadWorkspaceTextRequest,
    SessionSurfacesTargetRequest, SurfaceDomainError, get_operation, observe_operation,
    read_workspace_text_operation,
};
use rsi_workspace_protocol::{WorkspaceIngress, WorkspaceIngressContract};
use std::{
    io::Read as _,
    path::{Component, Path},
    sync::Arc,
};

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
        resolver: Arc<dyn ExecutionResolver>,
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
    resolver: Arc<dyn ExecutionResolver>,
    workspaces: Option<Arc<dyn WorkspaceIngress>>,
}

fn read_confined_workspace_utf8(
    workspace_root: &Path,
    rel_str: String,
) -> std::result::Result<ReadWorkspaceTextReply, SurfaceDomainError> {
    let rel = Path::new(&rel_str);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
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
    let limit = MAXIMUM_WORKSPACE_READ_TEXT_BYTES;
    let size = usize::try_from(meta.len()).unwrap_or(limit).min(limit);
    let mut raw = Vec::with_capacity(size + 1);
    file.take((limit + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| SurfaceDomainError {
            code: "io_error".into(),
            message: format!("cannot read `{rel_str}`: {e}"),
        })?;
    let truncated = raw.len() > limit;
    raw.truncate(limit);
    let text = String::from_utf8(raw)
        .or_else(|error| {
            let invalid = error.utf8_error();
            if truncated && invalid.error_len().is_none() {
                let mut prefix = error.into_bytes();
                prefix.truncate(invalid.valid_up_to());
                String::from_utf8(prefix)
            } else {
                Err(error)
            }
        })
        .map_err(|_| SurfaceDomainError {
            code: "not_utf8".into(),
            message: format!("`{rel_str}` is not valid UTF-8 text"),
        })?;
    #[cfg(windows)]
    let rel_str = rel_str.replace('\\', "/");
    Ok(ReadWorkspaceTextReply {
        path: rel_str,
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
        let coordinates = lease.header().coordinates();
        let location = coordinates.location();
        if !matches!(location, ExecutionLocation::Local) {
            let err = SurfaceDomainError {
                code: "unsupported_location".into(),
                message: "workspace_read_text requires a Local Session workspace".into(),
            };
            return Err(ApiError::Domain(capacity.encode(&err)?));
        }
        if let Some(expected_ws) = &req.expected_workspace_id {
            let ws_rec = self
                .workspaces
                .as_ref()
                .ok_or(ApiError::Unavailable)?
                .scoped(context.origin.clone())
                .get(expected_ws)
                .await
                .map_err(|_| ApiError::Unavailable)?;
            if &ws_rec.coordinates != coordinates {
                let err = SurfaceDomainError {
                    code: "workspace_mismatch".into(),
                    message: "target Session does not belong to expected_workspace_id".into(),
                };
                return Err(ApiError::Domain(capacity.encode(&err)?));
            }
        }
        let operation = self.resolver.admit_for(
            &context.origin,
            location,
            ExecutionAdmissionKind::Operation,
        )?;
        let outcome = tokio::task::spawn_blocking(move || {
            let _permit = operation;
            if lease.is_retiring() {
                return Err(ApiError::Unavailable);
            }
            let result =
                read_confined_workspace_utf8(Path::new(lease.header().canonical_cwd()), req.path);
            if lease.is_retiring() {
                return Err(ApiError::Unavailable);
            }
            Ok(result)
        })
        .await
        .map_err(|_| ApiError::Backend("workspace_read_text worker failed".into()))??;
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
            .requiring_local::<SessionReadContract>()
            .requiring_local::<ExecutionResolverContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let surfaces = plan.local::<SessionSurfacesContract>()?;
        let reads = plan.local::<SessionReadContract>()?;
        let resolver = plan.local::<ExecutionResolverContract>()?;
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
