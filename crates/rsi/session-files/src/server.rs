use crate::display_read::{DisplayHandler, DisplayKind};
use crate::wire::{self, FilesOperation, Input, Reply, Request};
use crate::{
    SessionFilesError,
    resources::{FileOwners, FilesView, execution_error},
    workspace_query::{
        ReferenceCacheKey, ReferenceIndexCache, execute_complete_reference, execute_search,
        execute_tree,
    },
};
use rsi_api_protocol::{
    ApiError, ApiHandler, ApiRegistrar, ApiRegistration, CallOrigin, json_handler,
};
use rsi_execution::ExecutionResolver;
use rsi_files_protocol::{FilesBinding, FilesCaller, FilesError};
use rsi_session_protocol::{SessionError, SessionReads};
use serde::{Serialize, de::DeserializeOwned};
use std::{future::Future, sync::Arc};
use tokio_util::sync::CancellationToken;

const SCRATCH_BYTES: usize =
    4 * rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES + 4 * wire::MAXIMUM_RESPONSE_BYTES;
#[derive(Clone, Debug)]
pub(super) struct Services {
    reads: Arc<dyn SessionReads>,
    resolver: Arc<dyn ExecutionResolver>,
    owners: Arc<FileOwners>,
    reference_cache: Arc<ReferenceIndexCache>,
    caller: FilesCaller,
    pub(super) scratch: Arc<tokio::sync::Semaphore>,
}
impl Services {
    pub(super) async fn access(
        &self,
        origin: &CallOrigin,
        target: &rsi_session_protocol::SessionTarget,
    ) -> Result<
        (
            rsi_session_protocol::SessionReadLease,
            rsi_execution::ExecutionLease,
            FilesBinding,
        ),
        SessionFilesError,
    > {
        target.validate().map_err(session_error)?;
        let lease = self
            .reads
            .acquire(origin.clone(), target.into())
            .await
            .map_err(session_error)?;
        let execution = self
            .resolver
            .lease(origin.clone(), lease.header().coordinates().location())?;
        let binding = FilesBinding::new(
            self.caller.clone(),
            target.session_id.as_str(),
            &target.header_key,
            lease.header().canonical_cwd().into(),
        )?;
        Ok((lease, execution, binding))
    }
}
#[derive(Serialize)]
#[serde(transparent)]
struct Admitted<T> {
    value: T,
    #[serde(skip)]
    _scratch: tokio::sync::OwnedSemaphorePermit,
}
fn session_error(error: SessionError) -> SessionFilesError {
    if let SessionError::Api(error) = error {
        return error.into();
    }
    match error {
        SessionError::Invalid(_) => FilesError::Invalid,
        SessionError::NotFound(_) => FilesError::Unavailable,
        SessionError::Capacity => FilesError::Capacity,
        SessionError::ShuttingDown => FilesError::Cancelled,
        _ => FilesError::Io,
    }
    .into()
}
fn release(owners: Arc<FileOwners>) -> Arc<dyn ApiHandler> {
    json_handler(move |context, request: Request<wire::Release>| {
        let owners = owners.clone();
        async move {
            if matches!(&context.origin, CallOrigin::Device(device) if device.revoked.is_cancelled())
            {
                return Err(ApiError::Unauthorized);
            }
            let result = request
                .target
                .validate()
                .map_err(|_| FilesError::Invalid)
                .and_then(|()| {
                    owners.release(&context.origin, &request.target, &request.input.token)
                });
            Ok(result.map(|()| Reply { request, body: () }))
        }
    })
}
fn finite<I, O, F, Fut>(services: Services, call: F) -> Arc<dyn ApiHandler>
where
    I: Input + Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    O: Serialize + Send + 'static,
    F: Fn(Arc<FilesView>, FilesBinding, I, CancellationToken) -> Fut
        + Clone
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = rsi_files_protocol::Result<O>> + Send + 'static,
{
    json_handler(move |context, request: Request<I>| {
        let services = services.clone();
        let call = call.clone();
        async move {
            let scratch = services
                .scratch
                .clone()
                .acquire_many_owned(u32::try_from(SCRATCH_BYTES).expect("bounded Files scratch"))
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            let operation = async {
                request.input.validate()?;
                let (lease, execution, binding) =
                    services.access(&context.origin, &request.target).await?;
                let lease = Arc::new(lease);
                let files = Arc::new(FilesView::new(
                    services.owners.clone(),
                    execution,
                    request.target.clone(),
                    &context.origin,
                    lease.clone(),
                ));
                let cancellation = context.retiring.child_token();
                let _on_drop = cancellation.clone().drop_guard();
                let result = tokio::select! {
                    biased;
                    () = lease.retiring().cancelled() => Err(FilesError::Cancelled),
                    result = call(files, binding, request.input.clone(), cancellation) => result,
                }?;
                Ok::<_, SessionFilesError>(Reply {
                    request,
                    body: result,
                })
            };
            let revoked = match &context.origin {
                CallOrigin::Device(device) => device.revoked.clone(),
                CallOrigin::Local => CancellationToken::new(),
            };
            tokio::select! {
                biased;
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                value = operation => match value {
                    Ok(value) => Ok(Ok(Admitted { value, _scratch: scratch })),
                    Err(SessionFilesError::Files(error)) => Ok(Err(error)),
                    Err(SessionFilesError::Api(error)) => Err(error),
                },
            }
        }
    })
}

/// Owns Files API registrations, without owning Session or native reader state.
#[derive(Debug)]
pub struct SessionFilesApi {
    owners: Arc<FileOwners>,
    reference_cache: Arc<ReferenceIndexCache>,
    registrations: Vec<ApiRegistration>,
}
fn finite_workspace_query<I, O, F, Fut>(services: Services, call: F) -> Arc<dyn ApiHandler>
where
    I: Input + Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    O: Serialize + Send + 'static,
    F: Fn(
            Arc<dyn rsi_files_protocol::Files>,
            FilesBinding,
            ReferenceCacheKey,
            Arc<ReferenceIndexCache>,
            I,
            CancellationToken,
        ) -> Fut
        + Clone
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = rsi_files_protocol::Result<O>> + Send + 'static,
{
    json_handler(move |context, request: Request<I>| {
        let services = services.clone();
        let call = call.clone();
        async move {
            let scratch = services
                .scratch
                .clone()
                .acquire_many_owned(u32::try_from(SCRATCH_BYTES).expect("bounded Files scratch"))
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            let operation = async {
                request.input.validate()?;
                // Always verify live SessionReadLease and fresh ExecutionLease (including SSH Use)
                // BEFORE consulting any cache or performing filesystem I/O.
                let (lease, execution, binding) =
                    services.access(&context.origin, &request.target).await?;
                let cache_key = ReferenceCacheKey {
                    location: execution.binding().location().clone(),
                    provider_generation: execution.binding().provider_generation(),
                    canonical_root: lease.header().canonical_cwd().to_owned(),
                };
                let files = execution.files().map_err(|e| execution_error(&e))?;
                let cancellation = context.retiring.child_token();
                let _on_drop = cancellation.clone().drop_guard();
                let result = tokio::select! {
                    biased;
                    () = lease.retiring().cancelled() => Err(FilesError::Cancelled),
                    result = call(
                        files,
                        binding,
                        cache_key,
                        services.reference_cache.clone(),
                        request.input.clone(),
                        cancellation,
                    ) => result,
                }?;
                Ok::<_, SessionFilesError>(Reply {
                    request,
                    body: result,
                })
            };
            let revoked = match &context.origin {
                CallOrigin::Device(device) => device.revoked.clone(),
                CallOrigin::Local => CancellationToken::new(),
            };
            tokio::select! {
                biased;
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                value = operation => match value {
                    Ok(value) => Ok(Ok(Admitted { value, _scratch: scratch })),
                    Err(SessionFilesError::Files(error)) => Ok(Err(error)),
                    Err(SessionFilesError::Api(error)) => Err(error),
                },
            }
        }
    })
}
impl SessionFilesApi {
    /// Register authenticated finite operations against exact owned dependencies.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        reads: Arc<dyn SessionReads>,
        resolver: Arc<dyn ExecutionResolver>,
    ) -> rsi_api_protocol::Result<Self> {
        let services = Services {
            reads,
            resolver,
            owners: Arc::new(FileOwners::default()),
            reference_cache: Arc::new(ReferenceIndexCache::default()),
            caller: FilesCaller::default(),
            scratch: Arc::new(tokio::sync::Semaphore::new(
                rsi_api_protocol::MAXIMUM_API_BYTES,
            )),
        };
        let owners = services.owners.clone();
        let reference_cache = services.reference_cache.clone();
        let handlers = [
            (
                FilesOperation::Open,
                finite(
                    services.clone(),
                    |files, binding, input: wire::Open, cancellation| async move {
                        files
                            .open(binding, input.path, input.kind, cancellation)
                            .await
                    },
                ),
            ),
            (
                FilesOperation::Read,
                finite(
                    services.clone(),
                    |files, binding, input: wire::Read, cancellation| async move {
                        if files.describe(&binding, &input.file.token)? != input.file {
                            return Err(FilesError::Binding);
                        }
                        let page = files
                            .read(
                                binding,
                                input.file.token,
                                input.offset,
                                input.maximum,
                                cancellation,
                            )
                            .await?;
                        if page.total != input.file.length {
                            return Err(FilesError::Changed);
                        }
                        Ok(page)
                    },
                ),
            ),
            (
                FilesOperation::List,
                finite(
                    services.clone(),
                    |files, binding, input: wire::List, cancellation| async move {
                        if files.describe(&binding, &input.file.token)? != input.file {
                            return Err(FilesError::Binding);
                        }
                        let page = files
                            .list(
                                binding,
                                input.file.token,
                                input.offset,
                                input.maximum,
                                cancellation,
                            )
                            .await?;
                        if page.total as u64 != input.file.length {
                            return Err(FilesError::Changed);
                        }
                        Ok(page)
                    },
                ),
            ),
            (
                FilesOperation::Tree,
                finite_workspace_query(
                    services.clone(),
                    |files, binding, _key, _cache, input: crate::TreeOptions, cancellation| async move {
                        execute_tree(files.as_ref(), binding, input, cancellation).await
                    },
                ),
            ),
            (
                FilesOperation::Search,
                finite_workspace_query(
                    services.clone(),
                    |files, binding, _key, _cache, input: crate::SearchOptions, cancellation| async move {
                        execute_search(files.as_ref(), binding, input, cancellation).await
                    },
                ),
            ),
            (
                FilesOperation::CompleteReference,
                finite_workspace_query(
                    services.clone(),
                    |files, binding, key, cache, input: wire::CompleteReference, cancellation| async move {
                        execute_complete_reference(
                            cache.as_ref(),
                            key,
                            files.as_ref(),
                            binding,
                            input.query,
                            cancellation,
                        )
                        .await
                    },
                ),
            ),
            (
                FilesOperation::Image,
                Arc::new(DisplayHandler(services.clone(), DisplayKind::Image))
                    as Arc<dyn ApiHandler>,
            ),
            (
                FilesOperation::Document,
                Arc::new(DisplayHandler(services.clone(), DisplayKind::Document))
                    as Arc<dyn ApiHandler>,
            ),
            (
                FilesOperation::WorkspaceBody,
                Arc::new(DisplayHandler(services.clone(), DisplayKind::WorkspaceBody))
                    as Arc<dyn ApiHandler>,
            ),
            (FilesOperation::Release, release(services.owners)),
        ];
        let mut registrations = Vec::new();
        for (operation, handler) in handlers {
            registrations.push(registrar.register(operation.spec(), handler)?);
        }
        Ok(Self {
            owners,
            reference_cache,
            registrations,
        })
    }
    /// Retire admission and cancel all finite readers before dependencies retire.
    pub async fn close(self) {
        futures_util::future::join_all(self.registrations.into_iter().map(ApiRegistration::close))
            .await;
        self.owners.clear();
        self.reference_cache.clear();
    }
}
