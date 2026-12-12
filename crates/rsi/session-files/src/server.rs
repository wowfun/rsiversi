use crate::display_read::{DisplayHandler, DisplayKind};
use crate::mutations::{
    FileMutationReceipt, FilesMutationError, SessionFilesMutationError, execute_create,
    execute_delete, execute_rename, execute_write,
};
use crate::wire::{self, FilesOperation, Input, Reply, Request};
use crate::workspace_watch::{
    WatchEventKind, WatchFileEvent, WatchFilesFrame, WatchFilesRequest, WatchHub,
    validate_watch_request,
};
use crate::{
    SessionFilesError,
    resources::{FileOwners, FilesView, execution_error},
    workspace_query::{
        ReferenceCacheKey, ReferenceIndexCache, execute_complete_reference, execute_search,
        execute_tree,
    },
};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistration,
    ApiResponseCapacity, CallOrigin, RetainedBytes, json_handler,
};
use rsi_execution::{ExecutionLocation, ExecutionResolver};
use rsi_files_protocol::{FilesBinding, FilesCaller, FilesError};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{SessionError, SessionReads};
use serde::{Serialize, de::DeserializeOwned};
use std::{future::Future, path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const MAXIMUM_MUTATION_JOBS: usize = 4;
const WATCH_SCAN_INTERVAL: Duration = Duration::from_millis(150);

const SCRATCH_BYTES: usize =
    4 * rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES + 4 * wire::MAXIMUM_RESPONSE_BYTES;
#[derive(Clone, Debug)]
pub(super) struct Services {
    reads: Arc<dyn SessionReads>,
    resolver: Arc<dyn ExecutionResolver>,
    owners: Arc<FileOwners>,
    reference_cache: Arc<ReferenceIndexCache>,
    watch_hub: Arc<WatchHub>,
    mutation_jobs: Arc<tokio::sync::Semaphore>,
    caller: FilesCaller,
    pub(super) scratch: Arc<tokio::sync::Semaphore>,
}
impl Services {
    pub(super) async fn access(
        &self,
        origin: &CallOrigin,
        target: &rsi_session_protocol::SessionId,
    ) -> Result<
        (
            rsi_session_protocol::SessionReadLease,
            rsi_execution::ExecutionLease,
            FilesBinding,
        ),
        SessionFilesError,
    > {
        let lease = self
            .reads
            .acquire(origin.clone(), target)
            .await
            .map_err(session_error)?;
        let execution = self
            .resolver
            .lease(origin.clone(), lease.header().coordinates().location())?;
        let binding = FilesBinding::new(
            self.caller.clone(),
            target.as_str(),
            "",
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
            let result = owners.release(&context.origin, &request.target, &request.input.token);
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
                    () = lease.fence().retired() => Err(FilesError::Cancelled),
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
    watch_hub: Arc<WatchHub>,
    registrations: Vec<ApiRegistration>,
}

fn map_files_error_to_mutation(error: FilesError) -> FilesMutationError {
    match error {
        FilesError::Invalid | FilesError::Binding => FilesMutationError::Invalid {
            message: error.to_string(),
        },
        FilesError::Missing => FilesMutationError::NotFound,
        FilesError::Unavailable => FilesMutationError::NotFound,
        FilesError::Changed => FilesMutationError::VersionMismatch {
            current_version: None,
        },
        FilesError::Capacity => FilesMutationError::Capacity,
        FilesError::Cancelled => FilesMutationError::Cancelled,
        FilesError::Unsupported => FilesMutationError::UnsupportedTarget,
        FilesError::OutcomeUnknown => FilesMutationError::OutcomeUnknown,
        FilesError::Io => FilesMutationError::Io {
            message: error.to_string(),
        },
    }
}

fn map_access_error(error: SessionFilesError) -> SessionFilesMutationError {
    match error {
        SessionFilesError::Files(err) => map_files_error_to_mutation(err).into(),
        SessionFilesError::Api(err) => err.into(),
    }
}

fn changed(receipt: &FileMutationReceipt) -> [WatchFileEvent; 1] {
    [WatchFileEvent {
        path: receipt.path.clone(),
        kind: WatchEventKind::Changed,
        version: receipt.version.clone(),
    }]
}

fn finite_mutation<I, O, F, N, const CHANGES: usize>(
    services: Services,
    work: F,
    notify: N,
) -> Arc<dyn ApiHandler>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(&std::path::Path, I, &CancellationToken) -> std::result::Result<O, FilesMutationError>
        + Clone
        + Send
        + Sync
        + 'static,
    N: Fn(&O) -> [WatchFileEvent; CHANGES] + Clone + Send + Sync + 'static,
{
    json_handler(move |context, request: Request<I>| {
        let services = services.clone();
        let work = work.clone();
        let notify = notify.clone();
        async move {
            let revoked = match &context.origin {
                CallOrigin::Device(device) => device.revoked.clone(),
                CallOrigin::Local => CancellationToken::new(),
            };
            let operation = async {
                let scratch = services
                    .scratch
                    .clone()
                    .acquire_many_owned(
                        u32::try_from(SCRATCH_BYTES).expect("bounded Files scratch"),
                    )
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let (lease, execution, _binding) = services
                    .access(&context.origin, &request.target)
                    .await
                    .map_err(map_access_error)?;
                if lease.header().settings().sandbox() == SandboxMode::ReadOnly {
                    return Err(FilesMutationError::ReadOnly.into());
                }
                if *execution.binding().location() != ExecutionLocation::Local {
                    return Err(FilesMutationError::UnsupportedTarget.into());
                }
                let job = services
                    .mutation_jobs
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| {
                        SessionFilesMutationError::Mutation(FilesMutationError::Cancelled)
                    })?;
                let root_path = PathBuf::from(lease.header().canonical_cwd());
                let cancellation = context.retiring.child_token();
                let _on_drop = cancellation.clone().drop_guard();
                let blocking = tokio::task::spawn_blocking(move || {
                    let _job = job;
                    work(&root_path, request.input, &cancellation)
                });
                let result = tokio::select! {
                    biased;
                    () = lease.fence().retired() => return Err(FilesMutationError::Cancelled.into()),
                    joined = blocking => joined.map_err(|_| FilesMutationError::OutcomeUnknown)??,
                };
                services
                    .watch_hub
                    .notify_local(lease.header().canonical_cwd(), || notify(&result));
                Ok::<_, SessionFilesMutationError>(Admitted {
                    value: wire::MutationReply {
                        target: request.target,
                        body: result,
                    },
                    _scratch: scratch,
                })
            };
            tokio::select! {
                biased;
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                value = operation => match value {
                    Ok(value) => Ok(Ok(value)),
                    Err(SessionFilesMutationError::Mutation(error)) => Ok(Err(error)),
                    Err(SessionFilesMutationError::Api(error)) => Err(error),
                },
            }
        }
    })
}

#[derive(Debug)]
struct WatchHandler(Services);

#[async_trait]
impl ApiHandler for WatchHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Backend(
                "Files watch subscription admission required".into(),
            ));
        };
        let revoked = match &context.origin {
            CallOrigin::Device(device) => device.revoked.clone(),
            CallOrigin::Local => CancellationToken::new(),
        };
        if revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        let request: Request<WatchFilesRequest> = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid workspace watch request".into()))?;
        if let Err(err) = validate_watch_request(&request.input) {
            return Err(ApiError::Domain(budget.encode(&err, maximum)?));
        }
        let (lease, execution, _binding) = match self
            .0
            .access(&context.origin, &request.target)
            .await
            .map_err(map_access_error)
        {
            Ok(access) => access,
            Err(SessionFilesMutationError::Mutation(err)) => {
                return Err(ApiError::Domain(budget.encode(&err, maximum)?));
            }
            Err(SessionFilesMutationError::Api(err)) => return Err(err),
        };
        if *execution.binding().location() != ExecutionLocation::Local {
            return Err(ApiError::Domain(
                budget.encode(&FilesMutationError::UnsupportedTarget, maximum)?,
            ));
        }

        let mut registration = self
            .0
            .watch_hub
            .subscribe(lease.header().canonical_cwd(), request.input.path);
        let jobs = self.0.mutation_jobs.clone();
        let retiring = context.retiring.clone();
        let fence = lease.fence().clone();
        let initial = async {
            let job = jobs
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            match registration
                .scan(job)
                .await
                .map_err(|_| ApiError::Backend("workspace watch scan task panicked".into()))?
            {
                Ok(snapshot) => Ok(snapshot),
                Err(err) => Err(ApiError::Domain(budget.encode(&err, maximum)?)),
            }
        };
        let mut baseline = tokio::select! {
            biased;
            () = revoked.cancelled() => return Err(ApiError::Unauthorized),
            () = fence.retired() => return Err(ApiError::ShuttingDown),
            () = retiring.cancelled() => return Err(ApiError::ShuttingDown),
            result = initial => result?,
        };
        Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
            let _lease = lease;
            let _execution = execution;
            let mut ticks = tokio::time::interval(WATCH_SCAN_INTERVAL);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticks.tick().await;
            let mut ready = Some(registration.ready(&baseline));
            let mut incomplete = baseline.truncated;
            loop {
                let next = async {
                    if let Some(frame) = ready.take() { return Some(frame); }
                    if std::mem::take(&mut incomplete) { return Some(WatchFilesFrame::rescan()); }
                    registration.changes(&mut baseline, &jobs, &mut ticks).await
                };
                let frame = tokio::select! {
                    biased;
                    () = revoked.cancelled() => break,
                    () = fence.retired() => break,
                    () = retiring.cancelled() => break,
                    frame = next => frame,
                };
                let Some(frame) = frame else { break };
                yield ApiMessage {
                    json: match budget.encode(&frame, maximum) {
                        Err(ApiError::Invalid(_)) if matches!(frame, WatchFilesFrame::Changes { .. }) =>
                            budget.encode(&WatchFilesFrame::rescan(), maximum)?,
                        result => result?,
                    },
                    binary: None,
                };
            }
        })))
    }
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
                    () = lease.fence().retired() => Err(FilesError::Cancelled),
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
            watch_hub: Arc::new(WatchHub::default()),
            mutation_jobs: Arc::new(tokio::sync::Semaphore::new(MAXIMUM_MUTATION_JOBS)),
            caller: FilesCaller::default(),
            scratch: Arc::new(tokio::sync::Semaphore::new(
                rsi_api_protocol::MAXIMUM_API_BYTES,
            )),
        };
        let owners = services.owners.clone();
        let reference_cache = services.reference_cache.clone();
        let watch_hub = services.watch_hub.clone();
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
                FilesOperation::WorkspaceImage,
                Arc::new(DisplayHandler(
                    services.clone(),
                    DisplayKind::WorkspaceImage,
                )) as Arc<dyn ApiHandler>,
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
            (
                FilesOperation::Create,
                finite_mutation(services.clone(), execute_create, changed),
            ),
            (
                FilesOperation::Write,
                finite_mutation(services.clone(), execute_write, changed),
            ),
            (
                FilesOperation::Rename,
                finite_mutation(services.clone(), execute_rename, |receipt| {
                    [
                        WatchFileEvent {
                            path: receipt.from.clone(),
                            kind: WatchEventKind::Removed,
                            version: None,
                        },
                        WatchFileEvent {
                            path: receipt.to.clone(),
                            kind: WatchEventKind::Changed,
                            version: receipt.version.clone(),
                        },
                    ]
                }),
            ),
            (
                FilesOperation::Delete,
                finite_mutation(services.clone(), execute_delete, |receipt| {
                    [WatchFileEvent {
                        path: receipt.path.clone(),
                        kind: WatchEventKind::Removed,
                        version: None,
                    }]
                }),
            ),
            (
                FilesOperation::Watch,
                Arc::new(WatchHandler(services.clone())) as Arc<dyn ApiHandler>,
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
            watch_hub,
            registrations,
        })
    }
    /// Retire admission and cancel all finite readers before dependencies retire.
    pub async fn close(self) {
        futures_util::future::join_all(self.registrations.into_iter().map(ApiRegistration::close))
            .await;
        self.owners.clear();
        self.reference_cache.clear();
        self.watch_hub.clear();
    }
}
