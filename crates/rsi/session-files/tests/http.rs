#![cfg(unix)]
use async_trait::async_trait;
#[allow(dead_code)]
#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
mod metadata;
use rsi_api_protocol::CallOrigin;
use rsi_execution::{
    ExecutionAdmission, ExecutionLease, ExecutionLocation, ExecutionOperation, ExecutionProvider,
    ExecutionResolver,
};
#[derive(Debug)]
struct Resolver {
    provider: Mutex<ExecutionProvider>,
    allowed: Arc<AtomicBool>,
}
#[derive(Debug)]
struct Access {
    allowed: Arc<AtomicBool>,
    revoked: CancellationToken,
}
impl ExecutionAdmission for Access {
    fn admit(
        &self,
        _kind: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_process::Result<ExecutionOperation> {
        if !self.allowed.load(Ordering::SeqCst) || self.revoked.is_cancelled() {
            return Err(rsi_process::ProcessError::ShuttingDown);
        }
        Ok(ExecutionOperation::new(()))
    }
}
impl ExecutionResolver for Resolver {
    fn visibility(
        &self,
        _: &rsi_api_protocol::CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        panic!("unexpected enumeration in focused resolver fixture")
    }

    fn admit_for(
        &self,
        origin: &CallOrigin,
        _: &ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<ExecutionOperation> {
        if !self.allowed.load(Ordering::SeqCst) || origin.is_revoked() {
            return Err(ApiError::Unauthorized);
        }
        Ok(ExecutionOperation::new(()))
    }
    fn lease(
        &self,
        origin: CallOrigin,
        location: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<ExecutionLease> {
        let _permit = self.admit(&origin, location)?;
        self.provider
            .lock()
            .unwrap()
            .lease(Arc::new(Access {
                allowed: self.allowed.clone(),
                revoked: match origin {
                    CallOrigin::Local => CancellationToken::new(),
                    CallOrigin::Device(device) => device.revoked,
                    CallOrigin::Ingress(ingress) => ingress.revoked,
                },
            }))
            .map_err(|_| ApiError::Unauthorized)
    }
}

use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId};
use rsi_api::ApiRegistry;
use rsi_api_http::{HttpConfig, HttpServer, HttpServices};
use rsi_api_http_client::{HttpClient, HttpClientConfig};
use rsi_api_protocol::{
    ApiError, AuthenticatedDevice, DeviceAuthentication, DeviceId, EndpointId, HostEpoch,
};
use rsi_credentials_protocol::{CredentialRef, SecretValue};
use rsi_files::LocalFiles;
use rsi_files_protocol::*;
use rsi_session_files::{
    DisplayFile, SessionFiles as _, SessionFilesApi, SessionFilesClient, SessionFilesError,
};
use rsi_session_protocol::{SessionError, SessionReadLease, SessionReads};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_TOKEN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
#[derive(Debug)]
struct Authentication(CancellationToken);
impl DeviceAuthentication for Authentication {
    fn authenticate(&self, token: &SecretValue) -> rsi_api_protocol::Result<AuthenticatedDevice> {
        if ![TOKEN, OTHER_TOKEN].contains(&token.expose_secret()) || self.0.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        Ok(AuthenticatedDevice {
            id: DeviceId::from_bytes([if token.expose_secret() == TOKEN { 1 } else { 2 }; 16]),
            revoked: self.0.clone(),
        })
    }
}
#[derive(Debug)]
struct Reads {
    header: Arc<SessionHeader>,
    available: AtomicBool,
    calls: AtomicUsize,
    active: Arc<AtomicUsize>,
    retiring: CancellationToken,
    lifecycle: Arc<rsi_session_protocol::SessionLifecycle>,
}
struct Activity(Arc<AtomicUsize>);
impl Drop for Activity {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait]
impl SessionReads for Reads {
    async fn acquire(
        &self,
        origin: CallOrigin,
        target: &SessionId,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        assert!(
            matches!(origin, CallOrigin::Device(_)),
            "HTTP origin was replaced with Local"
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.available.load(Ordering::SeqCst) || target != self.header.session_id() {
            return Err(SessionError::NotFound("test binding".into()));
        }
        self.active.fetch_add(1, Ordering::SeqCst);
        Ok(SessionReadLease::new(
            Arc::clone(&self.header),
            self.retiring.clone(),
            None,
            Activity(self.active.clone()),
            self.lifecycle.attach()?.read()?,
        ))
    }
}
#[derive(Debug)]
struct Reader {
    native: LocalFiles,
    gate: AtomicBool,
    entered: Semaphore,
    cancellation: Mutex<Option<CancellationToken>>,
    settlement: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}
#[async_trait]
impl Files for Reader {
    async fn presence(
        &self,
        binding: FilesBinding,
        query: PresenceQuery,
        cancellation: CancellationToken,
    ) -> Result<Vec<PathPresence>> {
        self.native.presence(binding, query, cancellation).await
    }
    async fn read_path(
        &self,
        request: rsi_files_protocol::PathRead,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> rsi_files_protocol::Result<rsi_files_protocol::PathPage> {
        self.native.read_path(request, cancellation).await
    }

    fn release_caller(&self, caller: &FilesCaller) {
        self.native.release_caller(caller);
    }
    fn describe(&self, binding: &FilesBinding, token: &FileToken) -> Result<OpenedFile> {
        self.native.describe(binding, token)
    }
    async fn open(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        kind: FileKind,
        cancellation: CancellationToken,
    ) -> Result<OpenedFile> {
        self.native.open(binding, path, kind, cancellation).await
    }
    async fn read(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: u64,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<FilePage> {
        let page = self
            .native
            .read(binding, token, offset, maximum, cancellation.clone())
            .await?;
        if self.gate.load(Ordering::SeqCst) {
            *self.cancellation.lock().unwrap() = Some(cancellation.clone());
            self.entered.add_permits(1);
            cancellation.cancelled().await;
            let settlement = self.settlement.lock().unwrap().take();
            if let Some(resume) = settlement {
                let _ = resume.await;
            }
            return Err(FilesError::Cancelled);
        }
        Ok(page)
    }
    async fn list(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: usize,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<DirectoryPage> {
        self.native
            .list(binding, token, offset, maximum, cancellation)
            .await
    }
    fn release(&self, binding: &FilesBinding, token: &FileToken) -> Result<()> {
        self.native.release(binding, token)
    }
}
struct Harness {
    temporary: tempfile::TempDir,
    origin: String,
    epoch: HostEpoch,
    auth: Arc<Authentication>,
    reads: Arc<Reads>,
    reader: Arc<Reader>,
    resolver: Arc<Resolver>,
    api: Option<SessionFilesApi>,
    registry: Arc<ApiRegistry>,
    connection: rsi_api::ConnectionApi,
    transport: Arc<HttpClient>,
    client: SessionFilesClient,
    stop: CancellationToken,
    server: tokio::task::JoinHandle<rsi_api_protocol::Result<()>>,
}
impl Harness {
    #[allow(clippy::too_many_lines)] // One isolated transport binds its actual reader and lifetimes.
    async fn start() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        std::fs::write(root.join("file"), b"hello\0\xffworld").unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let header = SessionHeader::new_local(
            SessionId::new("files-http").unwrap(),
            1,
            root.to_str().unwrap(),
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "settings",
                "system",
                rsi_ai_protocol::ModelRef::new("test", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let reads = Arc::new(Reads {
            header: Arc::new(header),
            available: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
            active: Arc::new(AtomicUsize::new(0)),
            retiring: CancellationToken::new(),
            lifecycle: Arc::new(rsi_session_protocol::SessionLifecycle::default()),
        });
        let reader = Arc::new(Reader {
            native: LocalFiles::new().unwrap(),
            gate: AtomicBool::new(false),
            entered: Semaphore::new(0),
            cancellation: Mutex::new(None),
            settlement: Mutex::new(None),
        });
        let resolver = Arc::new(Resolver {
            provider: Mutex::new(metadata::provider_with_files(
                ExecutionLocation::Local,
                reader.clone(),
                0,
            )),
            allowed: Arc::new(AtomicBool::new(true)),
        });
        let execution = rsi_meta::Execution::native(tokio::runtime::Handle::current());
        let registry = Arc::new(ApiRegistry::new(execution.clone()));
        let api =
            SessionFilesApi::register(registry.as_ref(), reads.clone(), resolver.clone()).unwrap();
        let endpoint = EndpointId::from_bytes([2; 16]);
        let epoch = HostEpoch::from_bytes([3; 16]);
        let connection = rsi_api::ConnectionApi::register(
            registry.clone(),
            registry.as_ref(),
            endpoint.clone(),
            epoch.clone(),
        )
        .unwrap();
        let auth = Arc::new(Authentication(CancellationToken::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("http://{address}");
        let server = HttpServer::from_listener(
            execution.clone(),
            listener,
            HttpConfig {
                bind: address,
                public_origin: origin.clone(),
                tls: None,
                allow_loopback_http: true,
            },
            HttpServices {
                dispatch: registry.clone(),
                authentication: auth.clone(),
                endpoint: endpoint.clone(),
                epoch: epoch.clone(),
            },
        )
        .await
        .unwrap()
        .with_streaming_download(api.streaming_download());
        let stop = CancellationToken::new();
        let task = tokio::spawn(server.serve(stop.clone()));
        let transport = Arc::new(
            HttpClient::connect(
                execution,
                HttpClientConfig {
                    origin: origin.clone(),
                    endpoint_id: endpoint,
                    credential: CredentialRef::new("test.files", "device").unwrap(),
                    tls_ca: None,
                    allow_loopback_http: true,
                },
                SecretValue::new(TOKEN).unwrap(),
            )
            .await
            .unwrap(),
        );
        let client = SessionFilesClient::new(transport.clone());
        Self {
            temporary,
            origin,
            epoch,
            auth,
            reads,
            reader,
            resolver,
            api: Some(api),
            registry,
            connection,
            transport,
            client,
            stop,
            server: task,
        }
    }
    fn target(&self) -> SessionId {
        self.reads.header.session_id().clone()
    }
    async fn raw(
        &self,
        operation: &str,
        body: serde_json::Value,
        authenticated: bool,
    ) -> reqwest::Response {
        let mut request = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap()
            .post(format!(
                "{}{}",
                self.origin,
                match operation {
                    "open" => rsi_session_files::FilesOperation::Open,
                    "read-lines" => rsi_session_files::FilesOperation::ReadLines,
                    "read-bytes" => rsi_session_files::FilesOperation::ReadBytes,
                    "read" => rsi_session_files::FilesOperation::Read,
                    "list" => rsi_session_files::FilesOperation::List,
                    "release" => rsi_session_files::FilesOperation::Release,
                    "image" => rsi_session_files::FilesOperation::Image,
                    "workspace-image" => rsi_session_files::FilesOperation::WorkspaceImage,
                    _ => panic!("unknown fixture operation"),
                }
                .spec()
                .call()
                .to_path()
            ))
            .header("content-type", "application/json")
            .header(
                "x-rsi-wire-version",
                rsi_api_protocol::API_WIRE_VERSION.to_string(),
            )
            .header("x-rsi-host-epoch", self.epoch.as_str())
            .body(serde_json::to_vec(&body).unwrap());
        if authenticated {
            request = request.bearer_auth(TOKEN);
        }
        request.send().await.unwrap()
    }
    async fn close(self) {
        self.transport.close().await;
        self.stop.cancel();
        self.server.await.unwrap().unwrap();
        self.api.unwrap().close().await;
        self.connection.close().await;
        self.registry.close().await;
        self.reader.native.close().await;
        assert_eq!(self.reads.active.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn transcript_documents_require_session_access_and_a_confined_text_file() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let root = harness.temporary.path();
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(outside.path(), "outside").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("link.txt")).unwrap();
    let text = "源\n".repeat(20_000);
    std::fs::write(root.join("report.md"), &text).unwrap();
    std::fs::write(root.join("empty.txt"), "").unwrap();
    std::fs::write(
        root.join("large.txt"),
        vec![b'a'; rsi_session_files::MAXIMUM_DOCUMENT_BYTES + 1],
    )
    .unwrap();
    let document = |path: &[u8]| DisplayFile::Document {
        location: ExecutionLocation::Local,
        path: RelativePath::new(path).unwrap(),
    };
    let body = |path: &[u8]| DisplayFile::WorkspaceBody {
        location: ExecutionLocation::Local,
        path: RelativePath::new(path).unwrap(),
    };
    let reply = harness
        .client
        .display(harness.target(), body(b"file"))
        .await
        .unwrap();
    assert_eq!(reply.mime, "application/octet-stream");
    assert_eq!(
        reply.version, None,
        "the test Reader exposes paged files only"
    );
    assert_eq!(reply.bytes.as_bytes(), b"hello\0\xffworld");
    std::fs::File::create(root.join("oversized.xlsx"))
        .unwrap()
        .set_len(rsi_session_files::MAXIMUM_PREVIEW_BYTES as u64 + 1)
        .unwrap();
    for path in [b"link.txt".as_slice(), b"oversized.xlsx"] {
        assert!(
            harness
                .client
                .display(harness.target(), body(path))
                .await
                .is_err()
        );
    }
    let request = |bytes: &[u8]| {
        serde_json::json!({
            "target":harness.target(), "input":{"path":hex::encode(bytes),"location":ExecutionLocation::Local}
        })
    };
    for op in ["read-lines", "read-bytes"] {
        assert_eq!(
            harness.raw(op, request(b"report.md"), false).await.status(),
            401
        );
    }
    for path in [
        b"../outside.txt".as_slice(),
        outside.path().as_os_str().as_encoded_bytes(),
    ] {
        assert_eq!(
            harness
                .raw("read-lines", request(path), true)
                .await
                .status(),
            400
        );
    }
    for (path, expected) in [("report.md", text.as_str()), ("empty.txt", "")] {
        let reply = harness
            .client
            .display(harness.target(), document(path.as_bytes()))
            .await
            .unwrap();
        assert_eq!(reply.mime, "text/plain");
        assert_eq!(reply.version, None, "a paged read has no local stamp");
        assert_eq!(reply.bytes.as_bytes(), expected.as_bytes());
    }
    for path in [b"link.txt".as_slice(), b"file", b"large.txt"] {
        assert!(
            harness
                .client
                .display(harness.target(), document(path))
                .await
                .is_err()
        );
    }
    harness.reads.available.store(false, Ordering::SeqCst);
    assert!(
        harness
            .client
            .display(harness.target(), document(b"report.md"))
            .await
            .is_err()
    );
    harness.close().await;
}

#[tokio::test]
async fn session_read_grants_preview_images_in_and_outside_the_workspace() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let other = tempfile::tempdir().unwrap();
    let contents = br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"/>"#;
    let path = other.path().join("image.svg");
    std::fs::write(&path, contents).unwrap();
    std::fs::write(harness.temporary.path().join("image.svg"), contents).unwrap();
    let absolute = ReadPath::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let request = serde_json::json!({"target":harness.target(),"input":&absolute});
    assert_eq!(harness.raw("image", request, false).await.status(), 401);
    for p in [absolute.clone(), ReadPath::new(b"image.svg").unwrap()] {
        let reply = harness
            .client
            .display(harness.target(), DisplayFile::Image(p))
            .await
            .unwrap();
        assert_eq!(reply.version, None);
        assert_eq!(reply.mime, "image/svg+xml");
        assert_eq!(reply.bytes.as_bytes(), contents);
    }
    let image = |path: &[u8]| DisplayFile::WorkspaceImage(RelativePath::new(path).unwrap());
    let reply = harness
        .client
        .display(harness.target(), image(b"image.svg"))
        .await
        .unwrap();
    assert_eq!(reply.version, None);
    assert_eq!(reply.mime, "image/svg+xml");
    assert_eq!(reply.bytes.as_bytes(), contents);
    assert!(
        harness
            .client
            .display(harness.target(), image(b"file"))
            .await
            .is_err()
    );
    let mut bmp = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(256, 128)
        .write_to(&mut bmp, image::ImageFormat::Bmp)
        .unwrap();
    let bytes = bmp.into_inner();
    assert!(bytes.len() > rsi_files_protocol::MAXIMUM_FILE_PAGE_BYTES);
    let path = other.path().join("large.bmp");
    std::fs::write(&path, &bytes).unwrap();
    let reply = harness
        .client
        .display(
            harness.target(),
            DisplayFile::Image(ReadPath::new(path.as_os_str().as_encoded_bytes()).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(reply.mime, "image/bmp");
    assert_eq!(reply.version, None);
    assert_eq!(reply.bytes.as_bytes(), bytes);
    assert!(
        harness
            .client
            .display(
                harness.target(),
                DisplayFile::Image(ReadPath::new(b"file").unwrap())
            )
            .await
            .is_err()
    );
    let wrong = SessionId::new("other-session").unwrap();
    assert!(
        harness
            .client
            .display(wrong, DisplayFile::Image(absolute))
            .await
            .is_err()
    );
    harness.reader.gate.store(true, Ordering::SeqCst);
    let client = harness.client.clone();
    let target = harness.target();
    let large = ReadPath::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let read = tokio::spawn(async move { client.display(target, DisplayFile::Image(large)).await });
    harness.reader.entered.acquire().await.unwrap().forget();
    harness.reads.retiring.cancel();
    assert!(matches!(
        read.await.unwrap(),
        Err(SessionFilesError::Files(FilesError::Cancelled))
    ));
    let cancellation = harness.reader.cancellation.lock().unwrap().clone().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), cancellation.cancelled())
        .await
        .unwrap();
    harness.close().await;
}
#[tokio::test]
async fn real_http_requires_authentication_before_session_binding_and_reads_selected_workspace() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let input = serde_json::json!({"target": harness.target(), "input": {"path": "66696c65", "kind": "file"}});
    let response = harness.raw("open", input.clone(), false).await;
    assert_eq!(response.status(), 401);
    assert_eq!(harness.reads.calls.load(Ordering::SeqCst), 0);
    let mut forged = input;
    forged["input"]["workspace"] = serde_json::json!("/");
    assert_eq!(harness.raw("open", forged, true).await.status(), 400);
    assert_eq!(harness.reads.calls.load(Ordering::SeqCst), 0);
    let file = harness
        .client
        .open(
            harness.target(),
            RelativePath::new(b"file").unwrap(),
            FileKind::File,
        )
        .await
        .unwrap();
    let page = harness
        .client
        .read(harness.target(), file.clone(), 4, 6)
        .await
        .unwrap();
    assert_eq!(page.bytes.as_ref(), b"o\0\xffwor");
    let mut wrong = file.clone();
    wrong.path = RelativePath::new(b"sub").unwrap();
    assert_eq!(
        harness.client.read(harness.target(), wrong, 0, 1).await,
        Err(SessionFilesError::Files(FilesError::Binding))
    );
    let directory = harness
        .client
        .open(
            harness.target(),
            RelativePath::default(),
            FileKind::Directory,
        )
        .await
        .unwrap();
    let page = harness
        .client
        .list(harness.target(), directory.clone(), 0, 1)
        .await
        .unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.entries[0].name, "file");
    harness
        .client
        .release(harness.target(), directory.token)
        .await
        .unwrap();
    harness.reads.available.store(false, Ordering::SeqCst);
    assert_eq!(
        harness
            .client
            .read(harness.target(), file.clone(), 0, 1)
            .await,
        Err(SessionFilesError::Files(FilesError::Unavailable))
    );
    harness.reads.available.store(true, Ordering::SeqCst);
    let wrong_target = SessionId::new("other-session").unwrap();
    assert_eq!(
        harness.client.read(wrong_target, file.clone(), 0, 1).await,
        Err(SessionFilesError::Files(FilesError::Unavailable))
    );
    harness
        .client
        .release(harness.target(), file.token)
        .await
        .unwrap();
    harness.close().await;
}

#[tokio::test]
async fn credential_revocation_cancels_the_page_while_its_open_token_retains_a_lease() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let file = harness
        .client
        .open(
            harness.target(),
            RelativePath::new(b"file").unwrap(),
            FileKind::File,
        )
        .await
        .unwrap();
    harness.reader.gate.store(true, Ordering::SeqCst);
    let client = harness.client.clone();
    let target = harness.target();
    let read = tokio::spawn(async move { client.read(target, file, 0, 10).await });
    harness.reader.entered.acquire().await.unwrap().forget();
    // Only the active request retains a read owner; the idle token retains a fence.
    assert_eq!(harness.reads.active.load(Ordering::SeqCst), 1);
    let cancellation = harness.reader.cancellation.lock().unwrap().clone().unwrap();
    harness.auth.0.cancel();
    assert_eq!(
        read.await.unwrap(),
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), cancellation.cancelled())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while harness.reads.active.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // Closing the API owner releases the remaining token fence.
    harness.close().await;
}

#[tokio::test]
async fn a_revoked_search_keeps_its_session_read_until_the_provider_settles() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let read = harness.client.search(
        harness.target(),
        rsi_session_files::SearchOptions {
            query: "hello".into(),
            path_prefix: RelativePath::default(),
            include_hidden: false,
            respect_gitignore: false,
            case_sensitive: true,
        },
    );
    revoke_during_read(&harness, read).await;
    harness.close().await;
}

#[tokio::test]
async fn a_revoked_binary_display_keeps_its_session_read_until_the_provider_settles() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let read = harness.client.display(
        harness.target(),
        DisplayFile::WorkspaceBody {
            location: ExecutionLocation::Local,
            path: RelativePath::new(b"file").unwrap(),
        },
    );
    revoke_during_read(&harness, read).await;
    harness.close().await;
}

async fn revoke_during_read<T>(
    harness: &Harness,
    read: impl std::future::Future<Output = std::result::Result<T, SessionFilesError>>,
) {
    let (finish, settlement) = tokio::sync::oneshot::channel();
    *harness.reader.settlement.lock().unwrap() = Some(settlement);
    harness.reader.gate.store(true, Ordering::SeqCst);
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(read, async {
            harness.reader.entered.acquire().await.unwrap().forget();
            harness.auth.0.cancel();
        })
    })
    .await
    .expect("the caller must observe revocation before backend settlement");
    assert!(matches!(
        result,
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    ));
    assert_eq!(harness.reads.active.load(Ordering::SeqCst), 1);
    finish.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while harness.reads.active.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn session_retirement_cancels_active_files_response_without_changing_api_authentication() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let file = harness
        .client
        .open(
            harness.target(),
            RelativePath::new(b"file").unwrap(),
            FileKind::File,
        )
        .await
        .unwrap();
    harness.reader.gate.store(true, Ordering::SeqCst);
    let client = harness.client.clone();
    let target = harness.target();
    let read = tokio::spawn(async move { client.read(target, file, 0, 10).await });
    harness.reader.entered.acquire().await.unwrap().forget();
    let cancellation = harness.reader.cancellation.lock().unwrap().clone().unwrap();
    harness.reads.retiring.cancel();
    assert_eq!(
        read.await.unwrap(),
        Err(SessionFilesError::Files(FilesError::Cancelled))
    );
    assert!(cancellation.is_cancelled());
    assert!(!harness.auth.0.is_cancelled());
    harness.close().await;
}

#[tokio::test]
async fn endpoint_replacement_releases_old_generation_tokens_before_new_reader_admission() {
    let _serial = SERIAL.lock().await;
    let mut harness = Harness::start().await;
    let mut old = None;
    for _ in 0..MAXIMUM_FILE_TOKENS {
        old = Some(
            harness
                .client
                .open(
                    harness.target(),
                    RelativePath::new(b"file").unwrap(),
                    FileKind::File,
                )
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        harness
            .client
            .open(
                harness.target(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File
            )
            .await,
        Err(SessionFilesError::Files(FilesError::Capacity))
    );
    harness.api.take().unwrap().close().await;
    harness.api = Some(
        SessionFilesApi::register(
            harness.registry.as_ref(),
            harness.reads.clone(),
            harness.resolver.clone(),
        )
        .unwrap(),
    );
    assert_eq!(
        harness
            .client
            .read(harness.target(), old.unwrap(), 0, 1)
            .await,
        Err(SessionFilesError::Files(FilesError::Unavailable))
    );
    for _ in 0..MAXIMUM_FILE_TOKENS {
        harness
            .client
            .open(
                harness.target(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File,
            )
            .await
            .unwrap();
    }
    harness.close().await;
}

#[tokio::test]
async fn fresh_file_requests_recheck_use_and_reject_replacement_provider_without_losing_cleanup() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let file = harness
        .client
        .open(
            harness.target(),
            RelativePath::new(b"file").unwrap(),
            FileKind::File,
        )
        .await
        .unwrap();
    harness.resolver.allowed.store(false, Ordering::SeqCst);
    assert_eq!(
        harness
            .client
            .read(harness.target(), file.clone(), 0, 5)
            .await,
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    );
    assert_eq!(
        harness
            .client
            .open(
                harness.target(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File
            )
            .await,
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    );
    harness.resolver.allowed.store(true, Ordering::SeqCst);
    assert_eq!(
        harness
            .client
            .read(harness.target(), file.clone(), 0, 5)
            .await
            .unwrap()
            .bytes
            .as_ref(),
        b"hello"
    );
    *harness.resolver.provider.lock().unwrap() =
        metadata::provider_with_files(ExecutionLocation::Local, harness.reader.clone(), 0);
    assert_eq!(
        harness
            .client
            .read(harness.target(), file.clone(), 0, 5)
            .await,
        Err(SessionFilesError::Files(FilesError::Binding))
    );
    harness
        .client
        .release(harness.target(), file.token)
        .await
        .unwrap();
    // The old resource's capacity and native token both settle on release.
    for _ in 0..MAXIMUM_FILE_TOKENS {
        harness
            .client
            .open(
                harness.target(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File,
            )
            .await
            .unwrap();
    }
    harness.close().await;
}

#[tokio::test]
async fn file_tokens_are_principal_bound_and_cleanup_needs_no_new_use_grant() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    let other_transport = Arc::new(
        HttpClient::connect(
            rsi_meta::Execution::native(tokio::runtime::Handle::current()),
            HttpClientConfig {
                origin: harness.origin.clone(),
                endpoint_id: EndpointId::from_bytes([2; 16]),
                credential: CredentialRef::new("test.files", "other").unwrap(),
                tls_ca: None,
                allow_loopback_http: true,
            },
            SecretValue::new(OTHER_TOKEN).unwrap(),
        )
        .await
        .unwrap(),
    );
    let other = SessionFilesClient::new(other_transport.clone());
    let file = harness
        .client
        .open(
            harness.target(),
            RelativePath::new(b"file").unwrap(),
            FileKind::File,
        )
        .await
        .unwrap();
    assert_eq!(
        other.read(harness.target(), file.clone(), 0, 1).await,
        Err(SessionFilesError::Files(FilesError::Binding))
    );
    assert_eq!(
        other.release(harness.target(), file.token).await,
        Err(SessionFilesError::Files(FilesError::Binding))
    );
    harness.resolver.allowed.store(false, Ordering::SeqCst);
    harness
        .client
        .release(harness.target(), file.token)
        .await
        .unwrap();
    harness.resolver.allowed.store(true, Ordering::SeqCst);
    assert_eq!(
        harness.client.read(harness.target(), file, 0, 1).await,
        Err(SessionFilesError::Files(FilesError::Unavailable))
    );
    other_transport.close().await;
    harness.close().await;
}

fn populate_search_workspace(root: &std::path::Path) {
    std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(root.join("ignored.log"), "needle in ignored file\n").unwrap();
    std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    std::fs::write(
        root.join("node_modules/pkg/index.js"),
        "needle in node_modules\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/app.rs"),
        "fn first() {}\nconst MSG: &str = \"你好 needle world\";\n",
    )
    .unwrap();
    std::fs::write(root.join("src/config.toml"), "key = 1\n").unwrap();
    std::fs::create_dir_all(root.join(".hidden")).unwrap();
    std::fs::write(root.join(".hidden/config.toml"), "needle in hidden\n").unwrap();
    std::os::unix::fs::symlink(root.join("src/app.rs"), root.join("src/symlink.rs")).unwrap();
}

#[tokio::test]
async fn workspace_presence_rechecks_authority_and_does_not_follow_links() {
    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    populate_search_workspace(harness.temporary.path());
    let query = PresenceQuery::try_from(
        ["src/app.rs", "src", "src/symlink.rs", "src/missing"]
            .map(|name| RelativePath::new(name.as_bytes()).unwrap())
            .to_vec(),
    )
    .unwrap();
    let check = || harness.client.presence(harness.target(), query.clone());
    assert_eq!(
        check().await.unwrap(),
        [
            PathPresence::File,
            PathPresence::Directory,
            PathPresence::Unavailable,
            PathPresence::Absent,
        ]
    );
    harness.resolver.allowed.store(false, Ordering::SeqCst);
    assert_eq!(
        check().await,
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    );
    harness.resolver.allowed.store(true, Ordering::SeqCst);
    harness.reads.available.store(false, Ordering::SeqCst);
    assert_eq!(
        check().await,
        Err(SessionFilesError::Files(FilesError::Unavailable))
    );
    harness.close().await;
}

#[tokio::test]
async fn tree_search_and_reference_completion_recheck_live_grants_before_cache_hits() {
    use rsi_session_files::{SearchOptions, TreeOptions};

    let _serial = SERIAL.lock().await;
    let harness = Harness::start().await;
    populate_search_workspace(harness.temporary.path());

    // 1. files/tree/1 filters gitignored, hidden, symlinks and node_modules, and rechecks Use on continuation.
    let page1 = harness
        .client
        .tree(
            harness.target(),
            TreeOptions {
                path: RelativePath::default(),
                offset: 0,
                maximum: 1,
                include_hidden: false,
                respect_gitignore: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.total, 3); // "file", "src", "sub"
    assert_eq!(page1.entries.len(), 1);
    assert_eq!(page1.entries[0].name, "file");

    harness.resolver.allowed.store(false, Ordering::SeqCst);
    assert_eq!(
        harness
            .client
            .tree(
                harness.target(),
                TreeOptions {
                    path: RelativePath::default(),
                    offset: 1,
                    maximum: 10,
                    include_hidden: false,
                    respect_gitignore: true,
                },
            )
            .await,
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    );
    harness.resolver.allowed.store(true, Ordering::SeqCst);

    // 2. files/search/1 skips binary `file`, symlink `src/symlink.rs`, gitignored `ignored.log`, and `node_modules`.
    let search = harness
        .client
        .search(
            harness.target(),
            SearchOptions {
                query: "NEEDLE".into(),
                path_prefix: RelativePath::default(),
                case_sensitive: false,
                include_hidden: false,
                respect_gitignore: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(search.matches.len(), 1);
    assert_eq!(search.matches[0].display_path, "src/app.rs");
    assert_eq!(search.matches[0].line, 2);
    assert_eq!(search.matches[0].column, 23);

    // 3. files/complete-reference/2 down-ranks hidden paths and rechecks Use + Session BEFORE any cache hit.
    let completions = harness
        .client
        .complete_reference(harness.target(), "config".into())
        .await
        .unwrap();
    assert_eq!(completions.items.len(), 2);
    assert_eq!(completions.items[0].display_path, "src/config.toml");
    assert_eq!(completions.items[1].display_path, ".hidden/config.toml");

    // Warm cache is live (< 2s TTL), yet revoking target Use must reject BEFORE hitting cache!
    harness.resolver.allowed.store(false, Ordering::SeqCst);
    assert_eq!(
        harness
            .client
            .complete_reference(harness.target(), "config".into())
            .await,
        Err(SessionFilesError::Api(ApiError::Unauthorized))
    );
    harness.resolver.allowed.store(true, Ordering::SeqCst);

    // Withdrawing Session visibility must also reject BEFORE hitting cache!
    harness.reads.available.store(false, Ordering::SeqCst);
    assert_eq!(
        harness
            .client
            .complete_reference(harness.target(), "config".into())
            .await,
        Err(SessionFilesError::Files(FilesError::Unavailable))
    );
    harness.reads.available.store(true, Ordering::SeqCst);

    harness.close().await;
}

impl Harness {
    fn download(
        &self,
        method: reqwest::Method,
        device: u8,
        path: &[u8],
    ) -> reqwest::RequestBuilder {
        let scope = self.origin.strip_prefix("http://").unwrap();
        let cookie = format!("{}={TOKEN}", rsi_api_http::browser_cookie_name(scope));
        let selector = serde_json::json!({
            "target":self.target(), "input":{"path":hex::encode(path),"location":{"kind":"local"}}
        });
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap()
            .request(method, format!("{}/api/v2/session-file", self.origin))
            .query(&[
                ("device", DeviceId::from_bytes([device; 16]).as_str()),
                ("file", &selector.to_string()),
            ])
            .header("Cookie", cookie)
    }
}

#[tokio::test]
async fn session_file_http_checks_origin_cookie_device_pin_and_one_version_ranges() {
    let _serial = SERIAL.lock().await;
    let h = Harness::start().await;
    let request = |method, device| {
        h.download(method, device, b"file")
            .header("sec-fetch-site", "same-origin")
    };
    let get = || request(reqwest::Method::GET, 1);
    for denied in [
        h.download(reqwest::Method::GET, 1, b"file"),
        request(reqwest::Method::GET, 2),
        get().header("origin", "https://other.example"),
        get().bearer_auth(TOKEN),
        get().header(
            "X-Rsi-Expected-Device",
            DeviceId::from_bytes([2; 16]).as_str(),
        ),
    ] {
        assert_eq!(denied.send().await.unwrap().status(), 401);
    }
    assert_eq!(h.reads.calls.load(Ordering::SeqCst), 0);
    h.reader.gate.store(true, Ordering::SeqCst);
    let head = request(reqwest::Method::HEAD, 1).send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-length"], "12");
    let etag = head.headers()["etag"].clone();
    assert!(head.bytes().await.unwrap().is_empty());
    assert_eq!(h.reader.entered.available_permits(), 0);
    h.reader.gate.store(false, Ordering::SeqCst);
    for (range, expected, start) in [
        ("bytes=0-4", b"hello".as_slice(), 0),
        ("bytes=5-6", b"\0\xff".as_slice(), 5),
        ("bytes=-5", b"world".as_slice(), 7),
        ("bytes=7-", b"world".as_slice(), 7),
    ] {
        let reply = get()
            .header("range", range)
            .header("if-range", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 206);
        assert_eq!(
            reply.headers()["content-range"],
            format!("bytes {start}-{}/12", start + expected.len() - 1)
        );
        assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
        assert_eq!(reply.bytes().await.unwrap().as_ref(), expected);
    }
    let invalid = get().header("range", "bytes=12-").send().await.unwrap();
    assert_eq!(invalid.status(), 416);
    assert_eq!(invalid.headers()["content-range"], "bytes */12");
    std::fs::write(h.temporary.path().join("file"), b"replacement").unwrap();
    let replaced = get()
        .header("range", "bytes=3-7")
        .header("if-range", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(replaced.status(), 200);
    assert_ne!(replaced.headers()["etag"], etag);
    assert_eq!(replaced.bytes().await.unwrap().as_ref(), b"replacement");
    h.close().await;
}

#[tokio::test]
async fn mid_range_device_revocation_cancels_in_flight_native_page() {
    let _serial = SERIAL.lock().await;
    let h = Harness::start().await;
    h.reader.gate.store(true, Ordering::SeqCst);
    let request = h
        .download(reqwest::Method::GET, 1, b"file")
        .header("sec-fetch-site", "same-origin")
        .header("range", "bytes=3-6");
    let waiter = tokio::spawn(async move { request.send().await?.bytes().await });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        h.reader.entered.acquire(),
    )
    .await
    .unwrap()
    .unwrap()
    .forget();
    let token = h.reader.cancellation.lock().unwrap().take().unwrap();
    h.auth.0.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(3), token.cancelled())
        .await
        .unwrap();
    assert!(waiter.await.unwrap().is_err());
    h.close().await;
}

#[tokio::test]
async fn file_windows_bind_the_exact_host_and_reject_non_text() {
    let _serial = SERIAL.lock().await;
    let h = Harness::start().await;
    let window = |name: &str, range: serde_json::Value| {
        serde_json::json!({
            "target": h.target(), "input":{"path":hex::encode(name), "location":{"kind":"local"},"range":range}
        })
    };
    let bytes = window("file", serde_json::json!({"offset":5,"length":2}));
    let page = h.raw("read-bytes", bytes.clone(), true).await;
    assert_eq!(page.status(), 200);
    assert!(page.bytes().await.unwrap().ends_with(b"\0\xff"));
    let mut other = bytes;
    let remote = ExecutionLocation::Ssh {
        target: rsi_execution_protocol::ExecutionTargetId::parse(
            "11111111111111111111111111111111",
        )
        .unwrap(),
    };
    other["input"]["location"] = serde_json::json!(&remote);
    assert_eq!(h.raw("read-bytes", other, true).await.status(), 422);
    let body = DisplayFile::WorkspaceBody {
        location: remote,
        path: RelativePath::new(b"file").unwrap(),
    };
    assert!(matches!(
        h.client.display(h.target(), body).await,
        Err(SessionFilesError::Files(FilesError::Invalid))
    ));
    assert!(
        !h.raw("read-lines", window("file", serde_json::json!({})), true)
            .await
            .status()
            .is_success()
    );
    let mut body = "x".repeat(MAXIMUM_FILE_PAGE_BYTES - 2);
    body.push_str("\nβeta\nlast\n");
    std::fs::write(h.temporary.path().join("SKILL.md"), body).unwrap();
    let lines = window("SKILL.md", serde_json::json!({"offset":2,"limit":1}));
    let page = h.raw("read-lines", lines, true).await;
    assert_eq!(page.status(), 200);
    assert!(page.bytes().await.unwrap().ends_with("βeta".as_bytes()));
    h.close().await;
}
