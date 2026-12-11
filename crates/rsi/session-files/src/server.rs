use crate::display_read::{DisplayHandler, DisplayKind};
use crate::mutations::{
    CreateFileRequest, DeleteEntryRequest, FilesMutationError, RenameEntryRequest,
    SessionFilesMutationError, WriteFileRequest, execute_create, execute_delete, execute_rename,
    execute_write, validate_create_request, validate_delete_request, validate_rename_request,
    validate_write_request,
};
use crate::wire::{self, FilesOperation, Input, Reply, Request};
use crate::workspace_watch::{
    MAXIMUM_WATCH_QUEUE_EVENTS, WatchEventKind, WatchFileEvent, WatchFilesFrame,
    WatchFilesRequest, WatchHub, diff_snapshots, scan_watched_snapshot, validate_watch_request,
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
use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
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

fn finite_mutation<I, O, V, F, N>(
    services: Services,
    validate: V,
    work: F,
    notify: N,
) -> Arc<dyn ApiHandler>
where
    I: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    O: Clone + Serialize + Send + 'static,
    V: Fn(&I) -> std::result::Result<(), FilesMutationError> + Clone + Send + Sync + 'static,
    F: Fn(&std::path::Path, &I, &CancellationToken) -> std::result::Result<O, FilesMutationError>
        + Clone
        + Send
        + Sync
        + 'static,
    N: Fn(&O) -> Vec<WatchFileEvent> + Clone + Send + Sync + 'static,
{
    json_handler(move |context, request: Request<I>| {
        let services = services.clone();
        let validate = validate.clone();
        let work = work.clone();
        let notify = notify.clone();
        async move {
            let scratch = services
                .scratch
                .clone()
                .acquire_many_owned(u32::try_from(SCRATCH_BYTES).expect("bounded Files scratch"))
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            let revoked = match &context.origin {
                CallOrigin::Device(device) => device.revoked.clone(),
                CallOrigin::Local => CancellationToken::new(),
            };
            let operation = async {
                validate(&request.input)?;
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
                let _job = services
                    .mutation_jobs
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| SessionFilesMutationError::Mutation(FilesMutationError::Cancelled))?;
                let root_path = PathBuf::from(lease.header().canonical_cwd());
                let canonical_cwd = lease.header().canonical_cwd().to_owned();
                let cancellation = context.retiring.child_token();
                let _on_drop = cancellation.clone().drop_guard();
                let input = request.input.clone();
                let worker_cancel = cancellation.clone();
                let work_fn = work.clone();
                let mut blocking = tokio::task::spawn_blocking(move || {
                    work_fn(&root_path, &input, &worker_cancel)
                });
                let result = tokio::select! {
                    biased;
                    () = revoked.cancelled() => {
                        cancellation.cancel();
                        return Err(SessionFilesMutationError::Api(ApiError::Unauthorized));
                    }
                    () = lease.fence().retired() => {
                        cancellation.cancel();
                        return Err(FilesMutationError::Cancelled.into());
                    }
                    joined = &mut blocking => {
                        joined.map_err(|_| FilesMutationError::OutcomeUnknown)??
                    }
                };
                let events = notify(&result);
                services.watch_hub.notify_local(&canonical_cwd, &events);
                Ok::<_, SessionFilesMutationError>(Reply {
                    request,
                    body: result,
                })
            };
            tokio::select! {
                biased;
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                value = operation => match value {
                    Ok(value) => Ok(Ok(Admitted { value, _scratch: scratch })),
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

        let canonical_cwd = lease.header().canonical_cwd().to_owned();
        let watch_path = request.input.path.clone();
        let mut registration = self
            .0
            .watch_hub
            .subscribe(&canonical_cwd, watch_path.clone());

        let initial = {
            let root = PathBuf::from(&canonical_cwd);
            let wp = watch_path.clone();
            let _job = self
                .0
                .mutation_jobs
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            match tokio::task::spawn_blocking(move || scan_watched_snapshot(&root, &wp))
                .await
                .map_err(|_| ApiError::Backend("workspace watch scan task panicked".into()))?
            {
                Ok(snapshot) => snapshot,
                Err(err) => return Err(ApiError::Domain(budget.encode(&err, maximum)?)),
            }
        };

        let jobs = self.0.mutation_jobs.clone();
        let retiring = context.retiring.clone();
        let fence = lease.fence().clone();
        Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
            let _lease = lease;
            let _execution = execution;
            let mut prev_entries = initial.entries;
            let ready = WatchFilesFrame::Ready {
                path: watch_path.clone(),
                version: initial.target_version,
            };
            yield ApiMessage {
                json: budget.encode(&ready, maximum)?,
                binary: None,
            };
            if initial.truncated {
                let overflow_frame = WatchFilesFrame::Changes {
                    events: Vec::new(),
                    rescan_required: true,
                };
                yield ApiMessage {
                    json: budget.encode(&overflow_frame, maximum)?,
                    binary: None,
                };
            }
            let mut interval = tokio::time::interval(WATCH_SCAN_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;

            loop {
                tokio::select! {
                    biased;
                    () = revoked.cancelled() => {
                        break;
                    }
                    () = fence.retired() => {
                        break;
                    }
                    () = retiring.cancelled() => {
                        break;
                    }
                    () = registration.overflow_notify.notified() => {
                        let mut events = Vec::new();
                        while events.len() < MAXIMUM_WATCH_QUEUE_EVENTS {
                            match registration.rx.try_recv() {
                                Ok(ev) => {
                                    apply_event_to_snapshot(&mut prev_entries, &ev);
                                    events.push(ev);
                                }
                                Err(_) => break,
                            }
                        }
                        let rescan_required = registration.overflowed.swap(false, Ordering::AcqRel);
                        if !events.is_empty() || rescan_required {
                            let frame = WatchFilesFrame::Changes {
                                events,
                                rescan_required,
                            };
                            yield ApiMessage {
                                json: budget.encode(&frame, maximum)?,
                                binary: None,
                            };
                        }
                    }
                    maybe_event = registration.rx.recv() => {
                        let Some(first) = maybe_event else {
                            break;
                        };
                        let mut events = Vec::with_capacity(8);
                        apply_event_to_snapshot(&mut prev_entries, &first);
                        events.push(first);
                        while events.len() < MAXIMUM_WATCH_QUEUE_EVENTS {
                            match registration.rx.try_recv() {
                                Ok(ev) => {
                                    apply_event_to_snapshot(&mut prev_entries, &ev);
                                    events.push(ev);
                                }
                                Err(_) => break,
                            }
                        }
                        let rescan_required = registration.overflowed.swap(false, Ordering::AcqRel);
                        let frame = WatchFilesFrame::Changes {
                            events,
                            rescan_required,
                        };
                        yield ApiMessage {
                            json: budget.encode(&frame, maximum)?,
                            binary: None,
                        };
                    }
                    _ = interval.tick() => {
                        let Ok(_permit) = jobs.clone().try_acquire_owned() else {
                            continue;
                        };
                        let root = PathBuf::from(&canonical_cwd);
                        let wp = watch_path.clone();
                        let scanned = tokio::task::spawn_blocking(move || scan_watched_snapshot(&root, &wp)).await;
                        let Ok(Ok(next)) = scanned else {
                            let frame = WatchFilesFrame::Changes {
                                events: Vec::new(),
                                rescan_required: true,
                            };
                            yield ApiMessage {
                                json: budget.encode(&frame, maximum)?,
                                binary: None,
                            };
                            continue;
                        };
                        let (events, diff_overflow) = diff_snapshots(&prev_entries, &next.entries);
                        prev_entries = next.entries;
                        let hub_overflow = registration.overflowed.swap(false, Ordering::AcqRel);
                        let rescan_required = diff_overflow || next.truncated || hub_overflow;
                        if !events.is_empty() || rescan_required {
                            let frame = WatchFilesFrame::Changes {
                                events,
                                rescan_required,
                            };
                            yield ApiMessage {
                                json: budget.encode(&frame, maximum)?,
                                binary: None,
                            };
                        }
                    }
                }
            }
        })))
    }
}

fn apply_event_to_snapshot(
    entries: &mut std::collections::BTreeMap<String, String>,
    event: &WatchFileEvent,
) {
    match event.kind {
        WatchEventKind::Changed => {
            entries.insert(
                event.path.clone(),
                event.version.clone().unwrap_or_else(|| "dir".into()),
            );
        }
        WatchEventKind::Removed => {
            entries.remove(&event.path);
            let prefix = format!("{}/", event.path);
            entries.retain(|key, _| !key.starts_with(&prefix));
        }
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
                finite_mutation(
                    services.clone(),
                    validate_create_request,
                    |root, req: &CreateFileRequest, cancel| execute_create(root, req, cancel),
                    |receipt| {
                        vec![WatchFileEvent {
                            path: receipt.path.clone(),
                            kind: WatchEventKind::Changed,
                            version: receipt.version.clone(),
                        }]
                    },
                ),
            ),
            (
                FilesOperation::Write,
                finite_mutation(
                    services.clone(),
                    validate_write_request,
                    |root, req: &WriteFileRequest, cancel| execute_write(root, req, cancel),
                    |receipt| {
                        vec![WatchFileEvent {
                            path: receipt.path.clone(),
                            kind: WatchEventKind::Changed,
                            version: receipt.version.clone(),
                        }]
                    },
                ),
            ),
            (
                FilesOperation::Rename,
                finite_mutation(
                    services.clone(),
                    validate_rename_request,
                    |root, req: &RenameEntryRequest, cancel| execute_rename(root, req, cancel),
                    |receipt| {
                        vec![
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
                    },
                ),
            ),
            (
                FilesOperation::Delete,
                finite_mutation(
                    services.clone(),
                    validate_delete_request,
                    |root, req: &DeleteEntryRequest, cancel| execute_delete(root, req, cancel),
                    |receipt| {
                        vec![WatchFileEvent {
                            path: receipt.path.clone(),
                            kind: WatchEventKind::Removed,
                            version: None,
                        }]
                    },
                ),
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
