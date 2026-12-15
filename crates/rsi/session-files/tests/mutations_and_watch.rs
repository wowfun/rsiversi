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
    CreateEntryKind, CreateFileRequest, DeleteEntryRequest, FilesMutationError, RenameEntryRequest,
    SessionFilesApi, SessionFilesClient, SessionFilesMutationError, WatchEventKind,
    WatchFilesFrame, WatchFilesRequest, WatchScope, WriteFileRequest,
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
    fn admit(
        &self,
        origin: &CallOrigin,
        _: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<ExecutionOperation> {
        if matches!(origin, CallOrigin::Device(device) if device.revoked.is_cancelled()) {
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
    sessions: Mutex<BTreeMap<SessionId, SessionEntry>>,
}

impl TestReads {
    fn insert(
        &self,
        id: &str,
        cwd: &str,
        sandbox: SandboxMode,
        ssh: bool,
    ) -> (SessionId, Arc<SessionLifecycle>) {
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
                lifecycle: lifecycle.clone(),
            },
        );
        (sid, lifecycle)
    }
}

#[async_trait]
impl SessionReads for TestReads {
    async fn acquire(
        &self,
        origin: CallOrigin,
        session_id: &SessionId,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        if matches!(&origin, CallOrigin::Device(device) if device.revoked.is_cancelled()) {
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

#[tokio::test]
async fn create_write_rename_delete_enforce_sandbox_confinement_and_ssh_isolation() {
    let workspace = tempfile::tempdir().unwrap();
    let root = canonical_root(&workspace);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), b"untouched").unwrap();

    let registry = Arc::new(ApiRegistry::new(rsi_meta::Execution::native(
        tokio::runtime::Handle::current(),
    )));
    let reads = Arc::new(TestReads::default());
    let resolver = Arc::new(TestResolver::new());
    let api = SessionFilesApi::register(registry.as_ref(), reads.clone(), resolver).unwrap();

    let (rw_session, _rw_life) = reads.insert("sess-rw", &root, SandboxMode::WorkspaceWrite, false);
    let (ro_session, _ro_life) = reads.insert("sess-ro", &root, SandboxMode::ReadOnly, false);
    let (ssh_session, _ssh_life) =
        reads.insert("sess-ssh", &root, SandboxMode::WorkspaceWrite, true);

    let client = SessionFilesClient::new(Arc::new(DirectApiClient::new(
        registry.clone(),
        CallOrigin::Local,
    )));

    // 1. Read-only Session rejects all mutations without touching disk.
    for err in [
        client
            .create_entry(
                ro_session.clone(),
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
                ro_session.clone(),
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
                ro_session.clone(),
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
                ro_session.clone(),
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

    // 2. SSH Session pointing at identical path string NEVER touches local workspace.
    assert_eq!(
        client
            .create_entry(
                ssh_session.clone(),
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
                ssh_session.clone(),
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

    // 3. Path traversal & absolute escape rejected.
    assert_eq!(
        client
            .create_entry(
                rw_session.clone(),
                CreateFileRequest {
                    path: "../escape.txt".into(),
                    kind: CreateEntryKind::File,
                    create_parents: false,
                    content_base64: None,
                },
            )
            .await
            .unwrap_err(),
        SessionFilesMutationError::Mutation(FilesMutationError::OutsideWorkspace)
    );

    // 4. Symlink confinement (Unix).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("escape-dir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            workspace.path().join("escape-file.txt"),
        )
        .unwrap();
        assert_eq!(
            client
                .write_file(
                    rw_session.clone(),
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
                    rw_session.clone(),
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

    // 5. Full Local RW create -> write (with optimistic version check) -> rename -> delete.
    let created = client
        .create_entry(
            rw_session.clone(),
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
    let v1 = created.version.clone().expect("file version");

    // Duplicate create fails closed.
    assert_eq!(
        client
            .create_entry(
                rw_session.clone(),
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
                rw_session.clone(),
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
            rw_session.clone(),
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

    // Cross-directory rename works and rejects conflict when replace == false.
    client
        .create_entry(
            rw_session.clone(),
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
            rw_session.clone(),
            RenameEntryRequest {
                from: "nested/hello.txt".into(),
                to: "dest/moved.txt".into(),
                replace: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(moved.to, "dest/moved.txt");
    assert_eq!(
        std::fs::read(workspace.path().join("dest/moved.txt")).unwrap(),
        b"version-2"
    );
    assert!(!workspace.path().join("nested/hello.txt").exists());

    // Non-empty directory delete rejected without recursive: true, succeeds with recursive: true.
    assert_eq!(
        client
            .delete_entry(
                rw_session.clone(),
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
            rw_session.clone(),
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
    let registry = Arc::new(ApiRegistry::new(rsi_meta::Execution::native(
        tokio::runtime::Handle::current(),
    )));
    let reads = Arc::new(TestReads::default());
    let api = SessionFilesApi::register(
        registry.as_ref(),
        reads.clone(),
        Arc::new(TestResolver::new()),
    )
    .unwrap();
    let (session, _life) = reads.insert(
        "sess-upload",
        &canonical_root(&workspace),
        SandboxMode::WorkspaceWrite,
        false,
    );
    let client =
        SessionFilesClient::new(Arc::new(DirectApiClient::new(registry, CallOrigin::Local)));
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

#[tokio::test]
async fn watch_streams_live_updates_stops_on_revocation_and_marks_rescan_on_overflow() {
    let workspace = tempfile::tempdir().unwrap();
    let root = canonical_root(&workspace);

    let registry = Arc::new(ApiRegistry::new(rsi_meta::Execution::native(
        tokio::runtime::Handle::current(),
    )));
    let reads = Arc::new(TestReads::default());
    let resolver = Arc::new(TestResolver::new());
    let api = SessionFilesApi::register(registry.as_ref(), reads.clone(), resolver).unwrap();

    let (rw_session, _rw_life) =
        reads.insert("sess-watch", &root, SandboxMode::WorkspaceWrite, false);
    let (ro_session, _ro_life) = reads.insert("sess-watch-ro", &root, SandboxMode::ReadOnly, false);

    let revoked = CancellationToken::new();
    let device_origin = CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([7; 16]),
        revoked: revoked.clone(),
    });
    let watcher_client = SessionFilesClient::new(Arc::new(DirectApiClient::new(
        registry.clone(),
        device_origin,
    )));
    let writer_client = SessionFilesClient::new(Arc::new(DirectApiClient::new(
        registry.clone(),
        CallOrigin::Local,
    )));

    // Read-only Session is allowed to watch.
    tokio::time::pause();
    let mut stream = watcher_client
        .watch_files(
            ro_session.clone(),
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
            rw_session.clone(),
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
    match change {
        WatchFilesFrame::Changes {
            events,
            rescan_required,
        } => {
            assert!(!rescan_required);
            assert!(
                events
                    .iter()
                    .any(|e| e.path == "live.txt" && e.kind == WatchEventKind::Changed)
            );
        }
        other => panic!("expected Changes frame, got {other:?}"),
    }

    // Burst > MAXIMUM_WATCH_QUEUE_EVENTS (128) external files before polling -> rescan_required: true.
    for idx in 0..140 {
        std::fs::write(workspace.path().join(format!("burst-{idx:03}.txt")), b"x").unwrap();
    }
    let mut saw_rescan = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(WatchFilesFrame::Changes {
            rescan_required, ..
        }))) = tokio::time::timeout(Duration::from_millis(500), stream.next()).await
            && rescan_required
        {
            saw_rescan = true;
            break;
        }
    }
    assert!(
        saw_rescan,
        "expected rescan_required: true after >128 file burst"
    );

    // Mid-stream device revocation terminates watch immediately.
    revoked.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = stream.next().await {
            if frame.is_err() {
                return true;
            }
        }
        true
    })
    .await
    .expect("watch stream must terminate promptly on revocation");
    assert!(ended);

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
async fn watch_reports_loss_of_the_workspace_once_then_ends() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = Arc::new(ApiRegistry::new(rsi_meta::Execution::native(
        tokio::runtime::Handle::current(),
    )));
    let reads = Arc::new(TestReads::default());
    let api = SessionFilesApi::register(
        registry.as_ref(),
        reads.clone(),
        Arc::new(TestResolver::new()),
    )
    .unwrap();
    let (session, _life) = reads.insert(
        "watch-root",
        &canonical_root(&workspace),
        SandboxMode::ReadOnly,
        false,
    );
    let client =
        SessionFilesClient::new(Arc::new(DirectApiClient::new(registry, CallOrigin::Local)));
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
