use crate::display_read::{DisplayHandler, DisplayKind};
use crate::mutations::{
    FileMutationReceipt, FilesMutationError, SessionFilesMutationError, execute_create,
    execute_delete, execute_rename, execute_write,
};
use crate::wire::{self, FilesOperation, Input, Reply, Request};
use crate::workspace_watch::{
    LocalChange, WatchFilesFrame, WatchFilesRequest, WatchHub, validate_watch_request,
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
    ApiResponseCapacity, ApiStream, CallOrigin, RetainedBytes, json_handler,
};
use rsi_execution::{ExecutionLocation, ExecutionResolver};
use rsi_files_protocol::{FilesBinding, FilesCaller, FilesError, Result as FilesResult};
use rsi_session_protocol::{SessionError, SessionReads};
use serde::{Serialize, de::DeserializeOwned};
use std::{future::Future, path::Path, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const MAXIMUM_MUTATION_JOBS: usize = 4;
const WATCH_SCAN_INTERVAL: Duration = Duration::from_millis(150);

const SCRATCH_BYTES: usize =
    4 * rsi_agent_session_protocol::MAXIMUM_SESSION_HEADER_BYTES + 4 * wire::MAXIMUM_RESPONSE_BYTES;
#[derive(Debug)]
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
    async fn admit(
        &self,
        origin: &CallOrigin,
        target: &rsi_session_protocol::SessionId,
    ) -> Result<
        (
            rsi_session_protocol::SessionReadLease,
            rsi_execution::ExecutionLease,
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
        Ok((lease, execution))
    }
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
        let (lease, execution) = self.admit(origin, target).await?;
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
pub(super) async fn revoked(origin: &CallOrigin) {
    match origin {
        CallOrigin::Device(device) => device.revoked.cancelled().await,
        CallOrigin::Local => std::future::pending().await,
    }
}

struct Read<'a> {
    services: &'a Services,
    origin: &'a CallOrigin,
    target: &'a rsi_session_protocol::SessionId,
    lease: &'a Arc<rsi_session_protocol::SessionReadLease>,
    execution: rsi_execution::ExecutionLease,
    binding: FilesBinding,
    cancellation: CancellationToken,
}

impl Read<'_> {
    fn into_view(self) -> (FilesView, FilesBinding, CancellationToken) {
        let view = FilesView::new(
            self.services.owners.clone(),
            self.execution,
            self.target.clone(),
            self.origin,
            self.lease.clone(),
        );
        (view, self.binding, self.cancellation)
    }

    fn workspace(&self) -> FilesResult<impl rsi_files_protocol::Files + use<>> {
        self.execution
            .guarded_files(self.lease.clone())
            .map_err(|e| execution_error(&e))
    }
}

trait FiniteRead: Input + Serialize + DeserializeOwned + Send + Sync + 'static {
    type Body: Serialize + Send + 'static;
    fn run(&self, read: Read<'_>) -> impl Future<Output = FilesResult<Self::Body>> + Send;
}

impl FiniteRead for wire::Open {
    type Body = rsi_files_protocol::OpenedFile;
    async fn run(&self, read: Read<'_>) -> FilesResult<Self::Body> {
        let (view, binding, cancellation) = read.into_view();
        view.open(binding, self.path.clone(), self.kind, cancellation)
            .await
    }
}

impl FiniteRead for wire::Read {
    type Body = rsi_files_protocol::FilePage;
    async fn run(&self, read: Read<'_>) -> FilesResult<Self::Body> {
        let (view, binding, cancellation) = read.into_view();
        if view.describe(&binding, &self.file.token)? != self.file {
            return Err(FilesError::Binding);
        }
        let page = view
            .read(
                binding,
                self.file.token,
                self.offset,
                self.maximum,
                cancellation,
            )
            .await?;
        if page.total != self.file.length {
            return Err(FilesError::Changed);
        }
        Ok(page)
    }
}

impl FiniteRead for wire::List {
    type Body = rsi_files_protocol::DirectoryPage;
    async fn run(&self, read: Read<'_>) -> FilesResult<Self::Body> {
        let (view, binding, cancellation) = read.into_view();
        if view.describe(&binding, &self.file.token)? != self.file {
            return Err(FilesError::Binding);
        }
        let page = view
            .list(
                binding,
                self.file.token,
                self.offset,
                self.maximum,
                cancellation,
            )
            .await?;
        if page.total as u64 != self.file.length {
            return Err(FilesError::Changed);
        }
        Ok(page)
    }
}

impl FiniteRead for crate::TreeOptions {
    type Body = crate::TreePage;
    async fn run(&self, read: Read<'_>) -> FilesResult<Self::Body> {
        execute_tree(&read.workspace()?, read.binding, self, read.cancellation).await
    }
}

impl FiniteRead for crate::SearchOptions {
    type Body = crate::SearchPage;
    async fn run(&self, read: Read<'_>) -> FilesResult<Self::Body> {
        execute_search(
            &read.workspace()?,
            read.binding,
            self.clone(),
            read.cancellation,
        )
        .await
    }
}

impl FiniteRead for wire::CompleteReference {
    type Body = crate::ReferenceCompletionPage;
    async fn run(&self, read: Read<'_>) -> FilesResult<Self::Body> {
        let files = read.workspace()?;
        execute_complete_reference(
            &read.services.reference_cache,
            || ReferenceCacheKey {
                location: read.execution.binding().location().clone(),
                provider_generation: read.execution.binding().provider_generation(),
                canonical_root: read.lease.header().canonical_cwd().to_owned(),
            },
            &files,
            read.binding,
            &self.query,
            read.cancellation,
        )
        .await
    }
}

fn finite<I: FiniteRead>(services: &Arc<Services>) -> Arc<dyn ApiHandler> {
    let services = services.clone();
    json_handler(move |context, request: Request<I>| {
        let services = services.clone();
        async move {
            let operation = async {
                request.input.validate()?;
                let scratch = services
                    .scratch
                    .clone()
                    .acquire_many_owned(
                        u32::try_from(SCRATCH_BYTES).expect("bounded Files scratch"),
                    )
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let (lease, execution, binding) =
                    services.access(&context.origin, &request.target).await?;
                let lease = Arc::new(lease);
                let cancellation = context.retiring.child_token();
                let _on_drop = cancellation.clone().drop_guard();
                let read = Read {
                    services: &services,
                    origin: &context.origin,
                    target: &request.target,
                    lease: &lease,
                    execution,
                    binding,
                    cancellation,
                };
                let body = tokio::select! {
                    biased;
                    () = lease.fence().retired() => Err(FilesError::Cancelled),
                    result = request.input.run(read) => result,
                }?;
                Ok::<_, SessionFilesError>(Admitted {
                    value: Reply { request, body },
                    _scratch: scratch,
                })
            };
            tokio::select! {
                biased;
                () = revoked(&context.origin) => Err(ApiError::Unauthorized),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                value = operation => match value {
                    Ok(value) => Ok(Ok(value)),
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

fn map_files_error_to_mutation(error: &FilesError) -> FilesMutationError {
    match error {
        FilesError::Invalid | FilesError::Binding => FilesMutationError::Invalid {
            message: error.to_string(),
        },
        FilesError::Missing | FilesError::Unavailable => FilesMutationError::NotFound,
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
        SessionFilesError::Files(err) => map_files_error_to_mutation(&err).into(),
        SessionFilesError::Api(err) => err.into(),
    }
}

fn changed(receipt: &FileMutationReceipt) -> [LocalChange<'_>; 1] {
    [LocalChange::Changed(
        &receipt.path,
        receipt.version.as_deref(),
    )]
}

fn finite_mutation<I, O, const CHANGES: usize>(
    services: Arc<Services>,
    work: fn(&std::path::Path, I, &CancellationToken) -> std::result::Result<O, FilesMutationError>,
    notify: fn(&O) -> [LocalChange<'_>; CHANGES],
) -> Arc<dyn ApiHandler>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
{
    json_handler(move |context, request: Request<I>| {
        let services = services.clone();
        async move {
            let admission = async {
                let scratch = services
                    .scratch
                    .clone()
                    .acquire_many_owned(
                        u32::try_from(SCRATCH_BYTES).expect("bounded Files scratch"),
                    )
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let job = services
                    .mutation_jobs
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let lease = services
                    .reads
                    .acquire_for_workspace_write(context.origin.clone(), &request.target)
                    .await
                    .map_err(|error| map_access_error(session_error(error)))?
                    .ok_or(FilesMutationError::ReadOnly)?;
                let execution = services
                    .resolver
                    .lease(
                        context.origin.clone(),
                        lease.header().coordinates().location(),
                    )
                    .map_err(|error| map_access_error(error.into()))?;
                if *execution.binding().location() != ExecutionLocation::Local {
                    return Err(FilesMutationError::UnsupportedTarget.into());
                }
                Ok::<_, SessionFilesMutationError>((scratch, job, lease, execution))
            };
            let (scratch, job, lease, execution) = tokio::select! {
                biased;
                () = revoked(&context.origin) => return Err(ApiError::Unauthorized),
                () = context.retiring.cancelled() => return Err(ApiError::ShuttingDown),
                result = admission => match result {
                    Ok(admitted) => admitted,
                    Err(SessionFilesMutationError::Mutation(error)) => return Ok(Err(error)),
                    Err(SessionFilesMutationError::Api(error)) => return Err(error),
                },
            };
            let fence = lease.fence().clone();
            let cancellation = context.retiring.child_token();
            let cancel = cancellation.clone().drop_guard();
            let mut blocking = tokio::task::spawn_blocking(move || {
                let _scope = (job, execution);
                if cancellation.is_cancelled() || lease.fence().is_retiring() {
                    return Err(FilesMutationError::Cancelled);
                }
                let root = lease.header().canonical_cwd();
                let result = work(Path::new(root), request.input, &cancellation)?;
                services.watch_hub.notify_local(root, &notify(&result));
                Ok(result)
            });
            // A cancellation request cannot establish whether publication already won.
            let joined = tokio::select! {
                biased;
                () = revoked(&context.origin) => {
                    drop(cancel);
                    let _ = blocking.await;
                    return Err(ApiError::Unauthorized);
                }
                () = fence.retired() => {
                    drop(cancel);
                    blocking.await
                }
                result = &mut blocking => result,
            };
            Ok(joined
                .unwrap_or(Err(FilesMutationError::OutcomeUnknown))
                .map(|body| Admitted {
                    value: wire::MutationReply {
                        target: request.target,
                        body,
                    },
                    _scratch: scratch,
                }))
        }
    })
}

#[derive(Debug)]
struct WatchHandler(Arc<Services>);

fn watch_result<T>(
    result: Result<T, SessionFilesMutationError>,
    budget: &rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<T> {
    match result {
        Ok(value) => Ok(value),
        Err(SessionFilesMutationError::Mutation(err)) => {
            Err(ApiError::Domain(budget.encode(&err, maximum)?))
        }
        Err(SessionFilesMutationError::Api(err)) => Err(err),
    }
}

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
        if matches!(&context.origin,CallOrigin::Device(device) if device.revoked.is_cancelled()) {
            return Err(ApiError::Unauthorized);
        }
        let request: Request<WatchFilesRequest> = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid workspace watch request".into()))?;
        if let Err(err) = validate_watch_request(&request.input) {
            return Err(ApiError::Domain(budget.encode(&err, maximum)?));
        }
        let access = self
            .0
            .admit(&context.origin, &request.target)
            .await
            .map_err(map_access_error);
        let (lease, execution) = watch_result(access, &budget, maximum)?;
        if *execution.binding().location() != ExecutionLocation::Local {
            return Err(ApiError::Domain(
                budget.encode(&FilesMutationError::UnsupportedTarget, maximum)?,
            ));
        }

        let mut registration = self
            .0
            .watch_hub
            .subscribe(lease.header().canonical_cwd(), request.input);
        let jobs = self.0.mutation_jobs.clone();
        let retiring = context.retiring;
        let fence = lease.fence().clone();
        let initial = async {
            let job = jobs
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            watch_result(registration.scan(job).await, &budget, maximum)
        };
        let mut baseline = tokio::select! {
            biased;
            () = revoked(&context.origin) => return Err(ApiError::Unauthorized),
            () = fence.retired() => return Err(ApiError::ShuttingDown),
            () = retiring.cancelled() => return Err(ApiError::ShuttingDown),
            result = initial => result?,
        };
        Ok(ApiOutput::Stream(ApiStream::new(
            async_stream::try_stream! {
                let _lease = lease;
                let _execution = execution;
                let first_scan = tokio::time::Instant::now() + WATCH_SCAN_INTERVAL;
                let mut ticks = tokio::time::interval_at(first_scan, WATCH_SCAN_INTERVAL);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let mut ready = Some(registration.ready(&baseline));
                let mut incomplete = baseline.truncated;
                loop {
                    let next = async {
                        if let Some(frame) = ready.take() { return Ok(Some(frame)); }
                        if std::mem::take(&mut incomplete) { return Ok(Some(WatchFilesFrame::rescan())); }
                        registration.changes(&mut baseline, &jobs, &mut ticks).await
                    };
                    let frame = tokio::select! {
                        biased;
                        () = revoked(&context.origin) => break,
                        () = fence.retired() => break,
                        () = retiring.cancelled() => break,
                        frame = next => frame,
                    };
                    let Some(frame) = watch_result(frame, &budget, maximum)? else { break };
                    yield ApiMessage {
                        json: match budget.encode(&frame, maximum) {
                            Err(ApiError::Invalid(_)) if matches!(frame, WatchFilesFrame::Changes { .. }) =>
                                budget.encode(&WatchFilesFrame::rescan(), maximum)?,
                            result => result?,
                        },
                        binary: None,
                    };
                }
            },
        )))
    }
}

impl SessionFilesApi {
    /// Register authenticated finite operations against exact owned dependencies.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        reads: Arc<dyn SessionReads>,
        resolver: Arc<dyn ExecutionResolver>,
    ) -> rsi_api_protocol::Result<Self> {
        let services = Arc::new(Services {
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
        });
        let owners = services.owners.clone();
        let reference_cache = services.reference_cache.clone();
        let watch_hub = services.watch_hub.clone();
        let handlers = [
            (FilesOperation::Open, finite::<wire::Open>(&services)),
            (FilesOperation::Read, finite::<wire::Read>(&services)),
            (FilesOperation::List, finite::<wire::List>(&services)),
            (
                FilesOperation::Tree,
                finite::<crate::TreeOptions>(&services),
            ),
            (
                FilesOperation::Search,
                finite::<crate::SearchOptions>(&services),
            ),
            (
                FilesOperation::CompleteReference,
                finite::<wire::CompleteReference>(&services),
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
                        LocalChange::Removed(&receipt.from),
                        LocalChange::Changed(&receipt.to, receipt.version.as_deref()),
                    ]
                }),
            ),
            (
                FilesOperation::Delete,
                finite_mutation(services.clone(), execute_delete, |receipt| {
                    [LocalChange::Removed(&receipt.path)]
                }),
            ),
            (
                FilesOperation::Watch,
                Arc::new(WatchHandler(services.clone())) as Arc<dyn ApiHandler>,
            ),
            (FilesOperation::Release, release(owners.clone())),
        ];
        let mut registrations = Vec::with_capacity(handlers.len());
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
