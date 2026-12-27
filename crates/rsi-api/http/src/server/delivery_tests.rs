use super::*;
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiHandler, ApiRegistrar, ApiResponseCapacity, AuthenticatedDevice, DeviceId,
    OperationAccess, OperationClass, OperationId, OperationSpec, RetainedBytes,
};
use rsi_credentials_protocol::SecretValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
#[derive(Debug)]
struct Auth;
impl DeviceAuthentication for Auth {
    fn authenticate(&self, token: &SecretValue) -> Result<AuthenticatedDevice> {
        if token.expose_secret() != TOKEN {
            return Err(ApiError::Unauthorized);
        }
        Ok(AuthenticatedDevice {
            id: DeviceId::from_bytes([1; 16]),
            revoked: CancellationToken::new(),
        })
    }
}
#[derive(Debug)]
struct LargeReply;
#[async_trait]
impl ApiHandler for LargeReply {
    async fn invoke(
        &self,
        _: ApiContext,
        _: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let ApiResponseCapacity::Finite(reservation) = output else {
            panic!("finite")
        };
        let mut receiver = reservation.reserve()?.receive();
        receiver.append(b"\"")?;
        for _ in 0..2047 {
            receiver.append(&[b' '; 4096])?;
        }
        receiver.append(b"\"")?;
        Ok(ApiOutput::Reply(ApiMessage {
            json: receiver.finish(),
            binary: None,
        }))
    }
}

async fn request_with_connection(
    state: &Arc<State>,
    path: &str,
    body: &str,
    close: bool,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) -> DuplexStream {
    // Fixed capacity establishes actual write backpressure on every platform;
    // Windows loopback TCP can buffer the complete large response in the kernel.
    let (mut peer, socket) = tokio::io::duplex(1024);
    let handshake = state.unclassified.clone().try_acquire_owned().unwrap();
    tasks.push(tokio::spawn(serve_connection(
        socket,
        state.clone(),
        CancellationToken::new(),
        handshake,
        None,
        true,
    )));
    let connection = if close { "Connection: close\r\n" } else { "" };
    let request = format!(
        "POST /api/v2/rsi-api-protocol/6/{path}/1/read HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\nX-Rsi-Wire-Version: 2\r\nX-Rsi-Host-Epoch: {}\r\nContent-Type: application/json\r\n{connection}Content-Length: {}\r\n\r\n{body}",
        state.epoch.as_str(),
        body.len()
    );
    peer.write_all(request.as_bytes()).await.unwrap();
    peer
}
async fn request(
    state: &Arc<State>,
    path: &str,
    body: &str,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) -> DuplexStream {
    request_with_connection(state, path, body, false, tasks).await
}
async fn finite(
    state: &Arc<State>,
    path: &str,
    body: &str,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    status: u16,
) {
    let mut peer = request_with_connection(state, path, body, true, tasks).await;
    let mut response = Vec::new();
    peer.read_to_end(&mut response).await.unwrap();
    assert!(response.starts_with(format!("HTTP/1.1 {status}").as_bytes()));
}

#[tokio::test]
async fn blocked_delivery_keeps_device_quota_but_releases_domain_work() {
    tokio::time::timeout(Duration::from_secs(10), verify())
        .await
        .unwrap();
}
#[allow(clippy::too_many_lines)]
async fn verify() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = Arc::new(rsi_api::ApiRegistry::new(execution.clone()));
    let endpoint = EndpointId::from_bytes([2; 16]);
    let epoch = HostEpoch::from_bytes([3; 16]);
    let connection = rsi_api::ConnectionApi::register(
        registry.clone(),
        registry.as_ref(),
        endpoint.clone(),
        epoch.clone(),
    )
    .unwrap();
    let registration = registry
        .register(
            OperationSpec {
                protocol: rsi_api_protocol::connection_protocol(),
                id: OperationId::new("test", "large", 1).unwrap(),
                class: OperationClass::Data,
                effect: OperationEffect::Read,
                access: OperationAccess::Authenticated,
                encoding: RequestEncoding::Json,
                maximum_request_bytes: 2,
                maximum_response_bytes: 8 * 1024 * 1024,
            },
            Arc::new(LargeReply),
        )
        .unwrap();
    let fallback_browser_principal = State::default_browser_principal(&endpoint);
    let state = Arc::new(State {
        assets: None,
        upstream: None,
        bootstrap: None,
        pairing: None,
        browser_session_bootstrap: None,
        browser_owner: None,
        fallback_browser_principal,
        streaming_download: None,
        streaming_upload: None,
        upload_quotas: Arc::default(),
        asset_deliveries: Arc::new(Semaphore::new(8)),
        diagnostics: crate::HttpDiagnostics::default(),
        dispatch: registry.clone(),
        identity_headers: super::IdentityHeaders::new(&endpoint, &epoch),
        endpoint,
        epoch,
        access: Access::Remote {
            policy: Policy::new("127.0.0.1", false, false),
            authentication: Arc::new(Auth),
        },
        execution,
        unclassified: Arc::new(Semaphore::new(32)),
        socket_scratch: rsi_api_protocol::ByteBudget::default(),
    });
    let mut tasks = Vec::new();
    let mut peers = Vec::new();
    for _ in 0..8 {
        let mut peer = request(&state, "test/large", "{}", &mut tasks).await;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(peer.read_u8().await.unwrap());
            assert!(head.len() < 8192);
        }
        assert!(head.starts_with(b"HTTP/1.1 200"));
        peers.push(peer);
    }
    registration.close().await;
    finite(&state, "connection/operations", "{}", &mut tasks, 429).await;
    finite(
        &state,
        "connection/describe",
        r#"{"wire_version":2}"#,
        &mut tasks,
        200,
    )
    .await;
    drop(peers);
    for task in tasks.drain(..) {
        task.await.unwrap();
    }
    finite(&state, "connection/operations", "{}", &mut tasks, 200).await;
    for task in tasks {
        task.await.unwrap();
    }

    // Prove persistent HTTP/1.1 keep-alive reuses one stream across 10 sequential
    // exchanges while releasing per-request device quota upon each flushed reply.
    let (mut peer, socket) = tokio::io::duplex(4096);
    let handshake = state.unclassified.clone().try_acquire_owned().unwrap();
    let conn_task = tokio::spawn(serve_connection(
        socket,
        state.clone(),
        CancellationToken::new(),
        handshake,
        None,
        true,
    ));
    for idx in 0..10 {
        let close_hdr = if idx == 9 {
            "Connection: close\r\n"
        } else {
            ""
        };
        let req = format!(
            "POST /api/v2/rsi-api-protocol/6/connection/operations/1/read HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\nX-Rsi-Wire-Version: 2\r\nX-Rsi-Host-Epoch: {}\r\nContent-Type: application/json\r\n{close_hdr}Content-Length: 2\r\n\r\n{{}}",
            state.epoch.as_str()
        );
        peer.write_all(req.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(peer.read_u8().await.unwrap());
        }
        let head_str = String::from_utf8(head).unwrap();
        assert!(head_str.starts_with("HTTP/1.1 200"), "{head_str}");
        if idx < 9 {
            assert!(!head_str.to_ascii_lowercase().contains("connection: close"));
        }
        let len: usize = head_str
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse().unwrap())
            })
            .unwrap();
        let mut body = vec![0_u8; len];
        peer.read_exact(&mut body).await.unwrap();
    }
    let mut eof = Vec::new();
    peer.read_to_end(&mut eof).await.unwrap();
    assert!(eof.is_empty());
    conn_task.await.unwrap();

    connection.close().await;
    registry.close().await;
}
