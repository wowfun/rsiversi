//! Cross-platform verification of Session-authorized `files/{create,write,rename,delete,watch}`:
//! read-only sandbox refusal, symlink/traversal confinement, Local vs SSH same-path isolation,
//! live watch + revocation termination + overflow `rescan_required`, and single-shot delete.
#[allow(dead_code)]
#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
mod metadata;
use async_trait::async_trait;
use base64::Engine as _;
use futures_util::StreamExt as _;
use rsi_agent_session_protocol::{
    AgentPresetId, ExecutionCoordinates, ExecutionTargetId, FrozenAgentSettings, SessionHeader,
    SessionId,
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiClient, ApiDispatch, ApiError, ApiMessage, ApiOutput, AuthenticatedDevice, ByteBudget,
    CallOrigin, ConnectionDescription, DeviceId, EndpointId, HostEpoch, OperationCatalog,
    OperationClass, OperationKey, OperationSpec, RetainedBytes,
};
use rsi_execution::{
    ExecutionAdmission, ExecutionLease, ExecutionLocation, ExecutionOperation, ExecutionProvider,
    ExecutionResolver, ExecutionVisibility,
};
use rsi_files::LocalFiles;
use rsi_sandbox::SandboxMode;
use rsi_session_files::{
    CreateEntryKind, CreateFileRequest, DeleteEntryRequest, DisplayFile, FilesMutationError,
    RenameEntryRequest, SessionFiles as _, SessionFilesApi, SessionFilesClient,
    SessionFilesMutationError, WatchEventKind, WatchFilesFrame, WatchFilesRequest, WatchScope,
    WriteFileRequest,
};
use rsi_session_protocol::{SessionError, SessionLifecycle, SessionReadLease, SessionReads};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct StaticAdmission {
    revoked: CancellationToken,
}

impl ExecutionAdmission for StaticAdmission {
    fn admit(
        &self,
        _kind: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_process::Result<ExecutionOperation> {
        if self.revoked.is_cancelled() {
            return Err(rsi_process::ProcessError::ShuttingDown);
        }
        Ok(ExecutionOperation::new(()))
    }
}

#[derive(Debug)]
struct TestResolver {
    local: ExecutionProvider,
    ssh: ExecutionProvider,
}

impl TestResolver {
    fn new() -> Self {
        let local_files = Arc::new(LocalFiles::new().expect("local files"));
        let local = metadata::provider_with_files(ExecutionLocation::Local, local_files.clone(), 0);
        let ssh = metadata::provider_with_files(
            ExecutionLocation::Ssh {
                target: ExecutionTargetId::parse("11111111111111111111111111111111").unwrap(),
            },
            local_files,
            1,
        );
        Self { local, ssh }
    }
}

impl ExecutionResolver for TestResolver {
    fn visibility(&self, _: &CallOrigin) -> rsi_api_protocol::Result<ExecutionVisibility> {
        Ok(ExecutionVisibility::new(
            rsi_execution::ExecutionLocations::all(),
            ExecutionOperation::new(()),
        ))
    }
    fn admit_for(
        &self,
        origin: &CallOrigin,
        _: &ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<ExecutionOperation> {
        if origin.is_revoked() {
            return Err(ApiError::Unauthorized);
        }
        Ok(ExecutionOperation::new(()))
    }
    fn lease(
        &self,
        origin: CallOrigin,
        location: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<ExecutionLease> {
        let _ = self.admit(&origin, location)?;
        let revoked = match origin {
            CallOrigin::Local => CancellationToken::new(),
            CallOrigin::Device(device) => device.revoked,
            CallOrigin::Ingress(ingress) => ingress.revoked,
        };
        let provider = match location {
            ExecutionLocation::Local => &self.local,
            ExecutionLocation::Ssh { .. } => &self.ssh,
        };
        provider
            .lease(Arc::new(StaticAdmission { revoked }))
            .map_err(|_| ApiError::Unauthorized)
    }
}

#[derive(Debug)]
struct SessionEntry {
    header: Arc<SessionHeader>,
    lifecycle: Arc<SessionLifecycle>,
}

#[derive(Debug, Default)]
struct TestReads {
    service: CancellationToken,
    write_admitted: tokio::sync::Notify,
    sessions: Mutex<BTreeMap<SessionId, SessionEntry>>,
}

impl TestReads {
    fn insert(&self, id: &str, cwd: &str, sandbox: SandboxMode, ssh: bool) -> SessionId {
        let sid = SessionId::new(id).unwrap();
        let settings = FrozenAgentSettings::new(
            "test",
            "",
            rsi_ai_protocol::ModelRef::new("test", "model").unwrap(),
            sandbox,
            false,
        )
        .unwrap();
        let header = if ssh {
            let ssh_cwd = if cwd.starts_with('/') {
                cwd.to_owned()
            } else {
                "/remote/workspace".to_owned()
            };
            let coordinates = ExecutionCoordinates::new(
                ExecutionLocation::Ssh {
                    target: ExecutionTargetId::parse("11111111111111111111111111111111").unwrap(),
                },
                ssh_cwd,
            )
            .unwrap();
            SessionHeader::new(
                sid.clone(),
                1,
                coordinates,
                AgentPresetId::new("test").unwrap(),
                settings,
            )
            .unwrap()
        } else {
            SessionHeader::new_local(
                sid.clone(),
                1,
                cwd,
                AgentPresetId::new("test").unwrap(),
                settings,
            )
            .unwrap()
        };
        let lifecycle = Arc::new(SessionLifecycle::default());
        self.sessions.lock().unwrap().insert(
            sid.clone(),
            SessionEntry {
                header: Arc::new(header),
                lifecycle,
            },
        );
        sid
    }
}

#[async_trait]
impl SessionReads for TestReads {
    async fn acquire(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        if origin.is_revoked() {
            return Err(SessionError::Api(ApiError::Unauthorized));
        }
        let entry = self
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .map(|e| (e.header.clone(), e.lifecycle.clone()))
            .ok_or_else(|| SessionError::NotFound("unknown session".into()))?;
        let activity = entry.1.attach()?.read()?;
        let protection = match origin {
            CallOrigin::Device(device) => Some(device.revoked),
            CallOrigin::Ingress(ingress) => Some(ingress.revoked),
            CallOrigin::Local => None,
        };
        Ok(SessionReadLease::new(
            entry.0,
            self.service.clone(),
            protection,
            (),
            activity,
        ))
    }

    async fn acquire_for_workspace_write(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
    ) -> rsi_session_protocol::Result<Option<SessionReadLease>> {
        let lease = self.acquire(origin, session_id).await?;
        self.write_admitted.notify_one();
        Ok((lease.header().settings().sandbox() != SandboxMode::ReadOnly).then_some(lease))
    }
}

#[derive(Debug)]
struct DirectApiClient {
    dispatch: Arc<ApiRegistry>,
    origin: CallOrigin,
    description: Arc<ConnectionDescription>,
}

impl DirectApiClient {
    fn new(dispatch: Arc<ApiRegistry>, origin: CallOrigin) -> Self {
        Self {
            dispatch,
            origin,
            description: Arc::new(ConnectionDescription {
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
                wire_version: 2,
            }),
        }
    }
}

#[async_trait]
impl ApiClient for DirectApiClient {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<OperationCatalog> {
        OperationCatalog::new(self.dispatch.operations()?)
    }
    async fn operation(&self, key: &OperationKey) -> rsi_api_protocol::Result<OperationSpec> {
        self.dispatch.operation(key, &self.origin)
    }
    fn input_budget(&self, class: OperationClass) -> ByteBudget {
        self.dispatch.input_budget(class)
    }
    async fn call(
        &self,
        operation: &OperationSpec,
        input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let invocation = self
            .dispatch
            .admit(&operation.call(), self.origin.clone())?;
        invocation.invoke(input).await
    }
}

fn canonical_root(dir: &tempfile::TempDir) -> String {
    #[cfg(unix)]
    let p = dir.path().canonicalize().unwrap();
    #[cfg(windows)]
    let p = dir.path().to_path_buf();
    p.to_string_lossy().into_owned()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn service() -> (SessionFilesApi, Arc<TestReads>, Arc<ApiRegistry>) {
    let registry = Arc::new(ApiRegistry::new(rsi_meta::Execution::native(
        tokio::runtime::Handle::current(),
    )));
    let reads = Arc::new(TestReads::default());
    let resolver = Arc::new(TestResolver::new());
    let api = SessionFilesApi::register(registry.as_ref(), reads.clone(), resolver).unwrap();

    (api, reads, registry)
}

fn client(registry: Arc<ApiRegistry>, origin: CallOrigin) -> SessionFilesClient {
    SessionFilesClient::new(Arc::new(DirectApiClient::new(registry, origin)))
}

#[tokio::test]
async fn read_only_sessions_reject_all_mutations() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, source, registry) = service();
    let session = source.insert(
        "sess-ro",
        &canonical_root(&workspace),
        SandboxMode::ReadOnly,
        false,
    );
    let client = client(registry, CallOrigin::Local);

    for err in [
        client
            .create_entry(
                session.clone(),
                CreateFileRequest {
                    path: "ro.txt".into(),
                    kind: CreateEntryKind::File,
                    create_parents: false,
                    content_base64: Some(b64(b"denied")),
                },
            )
            .await
            .unwrap_err(),
        client
            .write_file(
                session.clone(),
                WriteFileRequest {
                    path: "ro.txt".into(),
                    content_base64: b64(b"denied"),
                    create_parents: false,
                    expected_version: None,
                },
            )
            .await
            .unwrap_err(),
        client
            .rename_entry(
                session.clone(),
                RenameEntryRequest {
                    from: "a.txt".into(),
                    to: "b.txt".into(),
                    replace: false,
                },
            )
            .await
            .unwrap_err(),
        client
            .delete_entry(
                session.clone(),
                DeleteEntryRequest {
                    path: "ro.txt".into(),
                    recursive: false,
                },
            )
            .await
            .unwrap_err(),
    ] {
        assert_eq!(
            err,
            SessionFilesMutationError::Mutation(FilesMutationError::ReadOnly)
        );
    }
    assert!(!workspace.path().join("ro.txt").exists());

    api.close().await;
}

#[tokio::test]
async fn ssh_sessions_never_mutate_or_watch_the_local_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, source, registry) = service();
    let session = source.insert(
        "sess-ssh",
        &canonical_root(&workspace),
        SandboxMode::WorkspaceWrite,
        true,
    );
    let client = client(registry, CallOrigin::Local);

    assert_eq!(
        client
            .create_entry(
                session.clone(),
                CreateFileRequest {
                    path: "ssh-isolated.txt".into(),
                    kind: CreateEntryKind::File,
                    create_parents: false,
                    content_base64: Some(b64(b"remote")),
                },
            )
            .await
            .unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::UnsupportedTarget)
    );
    assert!(!workspace.path().join("ssh-isolated.txt").exists());
    assert!(matches!(
        client
            .watch_files(
                session.clone(),
                WatchFilesRequest {
                    scope: WatchScope::Entry,
                    path: String::new(),
                }
            )
            .await,
        Err(SessionFilesMutationError::Mutation(
            FilesMutationError::UnsupportedTarget
        ))
    ));

    api.close().await;
}

#[tokio::test]
async fn mutations_reject_parent_absolute_and_link_escapes() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, source, registry) = service();
    let session = source.insert(
        "sess-confined",
        &canonical_root(&workspace),
        SandboxMode::WorkspaceWrite,
        false,
    );
    let client = client(registry, CallOrigin::Local);

    let outside = tempfile::tempdir().unwrap();
    let escaped = outside.path().join("escape.txt");
    for path in ["../escape.txt", escaped.to_str().unwrap()] {
        assert_eq!(
            client
                .create_entry(
                    session.clone(),
                    CreateFileRequest {
                        path: path.into(),
                        kind: CreateEntryKind::File,
                        create_parents: false,
                        content_base64: None,
                    },
                )
                .await
                .unwrap_err(),
            SessionFilesMutationError::Mutation(FilesMutationError::OutsideWorkspace)
        );
    }
    assert!(!escaped.exists());
    #[cfg(unix)]
    {
        std::fs::write(outside.path().join("secret.txt"), b"untouched").unwrap();
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("escape-dir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            workspace.path().join("escape-file.txt"),
        )
        .unwrap();
        assert_eq!(
            client
                .write_file(
                    session.clone(),
                    WriteFileRequest {
                        path: "escape-dir/secret.txt".into(),
                        content_base64: b64(b"pwned"),
                        create_parents: false,
                        expected_version: None,
                    },
                )
                .await
                .unwrap_err(),
            SessionFilesMutationError::Mutation(FilesMutationError::SymlinkRejected)
        );
        assert_eq!(
            client
                .delete_entry(
                    session.clone(),
                    DeleteEntryRequest {
                        path: "escape-file.txt".into(),
                        recursive: false,
                    },
                )
                .await
                .unwrap_err(),
            SessionFilesMutationError::Mutation(FilesMutationError::SymlinkRejected)
        );
        assert_eq!(
            std::fs::read(outside.path().join("secret.txt")).unwrap(),
            b"untouched"
        );
    }

    api.close().await;
}

async fn create_and_update(client: &SessionFilesClient, session: &SessionId) {
    let created = client
        .create_entry(
            session.clone(),
            CreateFileRequest {
                path: "nested/hello.txt".into(),
                kind: CreateEntryKind::File,
                create_parents: true,
                content_base64: Some(b64(b"v1")),
            },
        )
        .await
        .unwrap();
    assert_eq!(created.bytes, 2);
    let v1 = created.version.expect("file version");

    // Duplicate create fails closed.
    assert_eq!(
        client
            .create_entry(
                session.clone(),
                CreateFileRequest {
                    path: "nested/hello.txt".into(),
                    kind: CreateEntryKind::File,
                    create_parents: false,
                    content_base64: Some(b64(b"dup")),
                },
            )
            .await
            .unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::AlreadyExists)
    );

    // Wrong expected_version fails closed with VersionMismatch.
    assert!(matches!(
        client
            .write_file(
                session.clone(),
                WriteFileRequest {
                    path: "nested/hello.txt".into(),
                    content_base64: b64(b"v2"),
                    create_parents: false,
                    expected_version: Some("stale-version".into()),
                },
            )
            .await
            .unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::VersionMismatch {
            current_version: Some(_),
        })
    ));

    // Matching expected_version commits atomically.
    let written = client
        .write_file(
            session.clone(),
            WriteFileRequest {
                path: "nested/hello.txt".into(),
                content_base64: b64(b"version-2"),
                create_parents: false,
                expected_version: Some(v1),
            },
        )
        .await
        .unwrap();
    assert_eq!(written.bytes, 9);
}
#[tokio::test]
async fn versioned_edit_rename_without_replacement_and_recursive_delete() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, source, registry) = service();
    let session = source.insert(
        "sess-rw",
        &canonical_root(&workspace),
        SandboxMode::WorkspaceWrite,
        false,
    );
    let client = client(registry, CallOrigin::Local);

    create_and_update(&client, &session).await;
    client
        .create_entry(
            session.clone(),
            CreateFileRequest {
                path: "dest".into(),
                kind: CreateEntryKind::Directory,
                create_parents: false,
                content_base64: None,
            },
        )
        .await
        .unwrap();
    let moved = client
        .rename_entry(
            session.clone(),
            RenameEntryRequest {
                from: "nested/hello.txt".into(),
                to: "dest/moved.txt".into(),
                replace: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(moved.to, "dest/moved.txt");

    let other = workspace.path().join("nested/other.txt");
    std::fs::write(&other, b"other").unwrap();
    assert_eq!(
        client
            .rename_entry(
                session.clone(),
                RenameEntryRequest {
                    from: "nested/other.txt".into(),
                    to: "dest/moved.txt".into(),
                    replace: false,
                },
            )
            .await
            .unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::AlreadyExists)
    );
    assert_eq!(std::fs::read(other).unwrap(), b"other");

    assert_eq!(
        std::fs::read(workspace.path().join("dest/moved.txt")).unwrap(),
        b"version-2"
    );
    assert!(!workspace.path().join("nested/hello.txt").exists());

    // Non-empty directory delete rejected without recursive: true, succeeds with recursive: true.
    assert_eq!(
        client
            .delete_entry(
                session.clone(),
                DeleteEntryRequest {
                    path: "dest".into(),
                    recursive: false,
                },
            )
            .await
            .unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::DirectoryNotEmpty)
    );
    client
        .delete_entry(
            session.clone(),
            DeleteEntryRequest {
                path: "dest".into(),
                recursive: true,
            },
        )
        .await
        .unwrap();
    assert!(!workspace.path().join("dest").exists());

    api.close().await;
}

#[tokio::test]
async fn published_file_receipts_fit_even_when_the_upload_exceeds_the_response_limit() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, reads, registry) = service();
    let session = reads.insert(
        "sess-upload",
        &canonical_root(&workspace),
        SandboxMode::WorkspaceWrite,
        false,
    );
    let client = client(registry, CallOrigin::Local);
    let path = "uploaded.bin";
    let original = vec![42; 64 * 1024];
    let created = client
        .create_entry(
            session.clone(),
            CreateFileRequest {
                path: path.into(),
                kind: CreateEntryKind::File,
                create_parents: false,
                content_base64: Some(b64(&original)),
            },
        )
        .await
        .unwrap();
    assert_eq!(created.bytes, original.len() as u64);
    assert_eq!(
        std::fs::read(workspace.path().join(path)).unwrap(),
        original
    );
    let replacement = vec![43; 128 * 1024];
    let written = client
        .write_file(
            session,
            WriteFileRequest {
                path: path.into(),
                content_base64: b64(&replacement),
                create_parents: false,
                expected_version: created.version,
            },
        )
        .await
        .unwrap();
    assert_eq!(written.bytes, replacement.len() as u64);
    assert_eq!(
        std::fs::read(workspace.path().join(path)).unwrap(),
        replacement
    );
    api.close().await;
}

#[test]
fn session_retirement_drains_the_admitted_workspace_worker() {
    queued_mutation(true);
}

#[test]
fn endpoint_retirement_drains_the_admitted_workspace_worker() {
    queued_mutation(false);
}

fn queued_mutation(retire_session: bool) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(drain_workspace_worker(retire_session));
}

async fn drain_workspace_worker(retire_session: bool) {
    let workspace = tempfile::tempdir().unwrap();
    let (api, source, registry) = service();
    let session = source.insert(
        "drain",
        &canonical_root(&workspace),
        SandboxMode::WorkspaceWrite,
        false,
    );
    let lifecycle = source.sessions.lock().unwrap()[&session].lifecycle.clone();
    let client = client(registry, CallOrigin::Local);
    // Occupy the only blocking worker. Admission is synchronous through submission.
    let (release, gate) = tokio::sync::oneshot::channel();
    let held = tokio::task::spawn_blocking(move || {
        let _ = gate.blocking_recv();
    });
    let request = tokio::spawn(async move {
        client
            .create_entry(
                session,
                CreateFileRequest {
                    path: "queued.txt".into(),
                    kind: CreateEntryKind::File,
                    create_parents: false,
                    content_base64: None,
                },
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), source.write_admitted.notified())
        .await
        .unwrap();
    if retire_session {
        let closing = SessionLifecycle::close_many(&[lifecycle]).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), closing[0].drained())
                .await
                .is_err(),
            "session drained while the workspace worker was still queued"
        );
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), closing[0].drained())
            .await
            .unwrap();
        api.close().await;
    } else {
        let mut close = tokio::spawn(api.close());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut close)
                .await
                .is_err(),
            "registration retired while the workspace worker was still queued"
        );
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), close)
            .await
            .unwrap()
            .unwrap();
    }
    held.await.unwrap();
    assert_eq!(
        request.await.unwrap().unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::Cancelled)
    );
    assert!(!workspace.path().join("queued.txt").exists());
}

#[tokio::test]
async fn retiring_a_session_drains_a_watch_with_an_unread_ready_frame() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, source, registry) = service();
    let session = source.insert(
        "unread-ready",
        &canonical_root(&workspace),
        SandboxMode::ReadOnly,
        false,
    );
    let gate = source.sessions.lock().unwrap()[&session].lifecycle.clone();
    let mut stream = client(registry, CallOrigin::Local)
        .watch_files(
            session,
            WatchFilesRequest {
                scope: WatchScope::Subtree,
                path: String::new(),
            },
        )
        .await
        .unwrap();
    let closing = SessionLifecycle::close_many(&[gate]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), closing[0].drained())
        .await
        .expect("an unread Ready frame pinned the Session read lease");
    assert!(matches!(
        stream.next().await,
        Some(Err(SessionFilesMutationError::Api(ApiError::ShuttingDown)))
    ));
    assert!(stream.next().await.is_none());
    api.close().await;
}

#[tokio::test]
async fn watch_streams_live_updates_stops_on_revocation_and_marks_rescan_on_overflow() {
    let workspace = tempfile::tempdir().unwrap();
    let root = canonical_root(&workspace);

    let (api, source, registry) = service();
    let writer = source.insert("sess-watch", &root, SandboxMode::WorkspaceWrite, false);
    let reader = source.insert("sess-watch-ro", &root, SandboxMode::ReadOnly, false);

    let revoked = CancellationToken::new();
    let device_origin = CallOrigin::Device(AuthenticatedDevice::new(
        DeviceId::from_bytes([7; 16]),
        revoked.clone(),
    ));
    let watcher_client = client(registry.clone(), device_origin);
    let writer_client = client(registry, CallOrigin::Local);

    // Read-only Session is allowed to watch.
    tokio::time::pause();
    let mut stream = watcher_client
        .watch_files(
            reader,
            WatchFilesRequest {
                scope: WatchScope::Subtree,
                path: String::new(),
            },
        )
        .await
        .unwrap();
    let subscribed = tokio::time::Instant::now();
    let ready = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(ready, WatchFilesFrame::Ready { ref path, .. } if path.is_empty()));
    assert_eq!(
        subscribed.elapsed(),
        Duration::ZERO,
        "Ready waited for a tick"
    );
    tokio::time::resume();

    // In-process mutation wakes the watch stream immediately.
    writer_client
        .create_entry(
            writer,
            CreateFileRequest {
                path: "live.txt".into(),
                kind: CreateEntryKind::File,
                create_parents: false,
                content_base64: Some(b64(b"live")),
            },
        )
        .await
        .unwrap();
    let change = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WatchFilesFrame::Changes {
        events,
        rescan_required,
    } = change
    else {
        panic!("expected Changes frame, got {change:?}")
    };
    assert!(!rescan_required);
    assert!(
        events
            .iter()
            .any(|e| e.path == "live.txt" && e.kind == WatchEventKind::Changed)
    );

    // Burst > MAXIMUM_WATCH_QUEUE_EVENTS (128) external files before polling -> rescan_required: true.
    for idx in 0..140 {
        std::fs::write(workspace.path().join(format!("burst-{idx:03}.txt")), b"x").unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(frame) = stream.next().await {
            if matches!(
                frame.unwrap(),
                WatchFilesFrame::Changes {
                    rescan_required: true,
                    ..
                }
            ) {
                return;
            }
        }
        panic!("watch ended before rescan");
    })
    .await
    .expect("expected rescan after the burst");

    revoked.cancel();
    tokio::time::timeout(Duration::from_secs(2), async {
        let terminal = stream.next().await;
        assert!(
            matches!(
                terminal,
                Some(Err(SessionFilesMutationError::Api(ApiError::Unauthorized)))
            ),
            "unexpected frame after revocation: {terminal:?}"
        );
        assert!(stream.next().await.is_none());
    })
    .await
    .expect("watch stream must terminate promptly on revocation");

    api.close().await;
}

#[derive(Debug)]
struct DeleteReceiptApi {
    wrong_path: bool,
    calls: Arc<AtomicUsize>,
    description: Arc<ConnectionDescription>,
    budget: ByteBudget,
}

#[async_trait]
impl ApiClient for DeleteReceiptApi {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<OperationCatalog> {
        OperationCatalog::new(Vec::new())
    }
    async fn operation(&self, _: &OperationKey) -> rsi_api_protocol::Result<OperationSpec> {
        Err(ApiError::Unavailable)
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        self.budget.clone()
    }
    async fn call(
        &self,
        _operation: &OperationSpec,
        _input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.wrong_path {
            return Ok(ApiOutput::Reply(ApiMessage {
                json: self.budget.encode(
                    &serde_json::json!({
                        "target":"sess-del","body":{"path":"other.txt"}
                    }),
                    4096,
                )?,
                binary: None,
            }));
        }
        Err(ApiError::OutcomeUnknown)
    }
}

#[tokio::test]
async fn delete_entry_never_replays_when_receipt_is_lost_or_mismatched() {
    for wrong_path in [true, false] {
        let calls = Arc::new(AtomicUsize::new(0));
        let client = SessionFilesClient::new(Arc::new(DeleteReceiptApi {
            wrong_path,
            calls: calls.clone(),
            description: Arc::new(ConnectionDescription {
                endpoint_id: EndpointId::from_bytes([3; 16]),
                host_epoch: HostEpoch::from_bytes([4; 16]),
                wire_version: 2,
            }),
            budget: ByteBudget::new(1024 * 1024).unwrap(),
        }));
        let err = client
            .delete_entry(
                SessionId::new("sess-del").unwrap(),
                DeleteEntryRequest {
                    path: "important.txt".into(),
                    recursive: false,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            err,
            SessionFilesMutationError::Mutation(FilesMutationError::OutcomeUnknown)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn entry_watch_observes_writes_and_recovers_after_parent_replacement() {
    use std::fs;
    let workspace = tempfile::tempdir().unwrap();
    let folder = workspace.path().join("dir");
    fs::create_dir(&folder).unwrap();
    let file = folder.join("note");
    let start = br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
    fs::write(&file, start).unwrap();
    let (api, reads, registry) = service();
    let session = reads.insert(
        "entry",
        &canonical_root(&workspace),
        SandboxMode::ReadOnly,
        false,
    );
    let viewer = client(registry, CallOrigin::Local);
    let mut stream = viewer
        .watch_files(
            session.clone(),
            WatchFilesRequest {
                scope: WatchScope::Entry,
                path: "dir/note".into(),
            },
        )
        .await
        .unwrap();
    let Some(Ok(WatchFilesFrame::Ready {
        version: Some(mut version),
        ..
    })) = stream.next().await
    else {
        panic!("missing initial file version");
    };
    let relative = rsi_files_protocol::RelativePath::new(b"dir/note").unwrap();
    for request in [
        DisplayFile::Document {
            location: ExecutionLocation::Local,
            path: relative.clone(),
        },
        DisplayFile::WorkspaceBody {
            location: ExecutionLocation::Local,
            path: relative.clone(),
        },
        DisplayFile::WorkspaceImage(relative),
    ] {
        let body = viewer.display(session.clone(), request).await.unwrap();
        assert_eq!(body.version.as_ref(), Some(&version));
        assert_eq!(body.bytes.as_bytes(), start);
    }
    for update in ["written", "removed", "recreated", "updated again"] {
        let removed = update == "removed";
        if removed {
            fs::rename(&folder, workspace.path().join("saved")).unwrap();
        } else {
            if update == "recreated" {
                fs::create_dir(&folder).unwrap();
            }
            fs::write(&file, update).unwrap();
        }
        let next = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap();
        let Some(Ok(WatchFilesFrame::Changes {
            events,
            rescan_required: false,
        })) = next
        else {
            panic!("missing {update} notification");
        };
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.path, "dir/note");
        if removed {
            assert_eq!(event.kind, WatchEventKind::Removed);
            assert!(event.version.is_none());
        } else {
            assert_eq!(event.kind, WatchEventKind::Changed);
            let current = event.version.as_ref().unwrap();
            assert_ne!(current, &version);
            version.clone_from(current);
        }
    }
    drop(stream);
    api.close().await;
}

#[tokio::test]
async fn watch_reports_loss_of_the_workspace_once_then_ends() {
    let workspace = tempfile::tempdir().unwrap();
    let (api, reads, registry) = service();
    let session = reads.insert(
        "watch-root",
        &canonical_root(&workspace),
        SandboxMode::ReadOnly,
        false,
    );
    let client = client(registry, CallOrigin::Local);
    let mut stream = client
        .watch_files(
            session,
            WatchFilesRequest {
                scope: WatchScope::Entry,
                path: String::new(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        stream.next().await,
        Some(Ok(WatchFilesFrame::Ready { .. }))
    ));
    workspace.close().unwrap();
    let (first, second) = tokio::time::timeout(Duration::from_secs(3), async {
        (stream.next().await, stream.next().await)
    })
    .await
    .unwrap();
    assert!(
        matches!(first, Some(Err(SessionFilesMutationError::Mutation(_)))) && second.is_none(),
        "lost root should end the observation: {first:?}, {second:?}"
    );
    api.close().await;
}
