#![allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::if_not_else,
    clippy::items_after_statements
)]
use super::*;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use rsi_api_protocol::{
    ApiDispatch as _, FiniteResponseCapacity, MUX_PATH, StreamingUploadHandler,
    StreamingUploadMetadata, StreamingUploadSink,
    mux::{
        MUX_CHUNK_BYTES, MUX_STREAM_INITIAL_CREDITS, MuxBeginHeader, MuxFrameKind, MuxPreface,
        MuxServerTextFrame, decode_mux_binary_chunk, decode_mux_server_text_frame,
        encode_mux_frame,
    },
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, ServerName, pem::PemObject},
    },
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest, protocol::Role},
};

const THIRD_TOKEN: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const FOURTH_TOKEN: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

#[derive(Debug, Default)]
struct MultiAuth {
    revoked: [CancellationToken; 4],
}

impl DeviceAuthentication for MultiAuth {
    fn authenticate(&self, token: &SecretValue) -> Result<AuthenticatedDevice> {
        let (idx, id_byte) = match token.expose_secret() {
            TOKEN => (0, 1),
            SECOND_TOKEN => (1, 2),
            THIRD_TOKEN => (2, 3),
            FOURTH_TOKEN => (3, 4),
            _ => return Err(ApiError::Unauthorized),
        };
        if self.revoked[idx].is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        Ok(AuthenticatedDevice::new(
            DeviceId::from_bytes([id_byte; 16]),
            self.revoked[idx].clone(),
        ))
    }
}

fn tls_client_config(alpn: Vec<Vec<u8>>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let pem = include_bytes!("../../../../../fixtures/rsi-api/tls/server-cert.pem");
    for cert in CertificateDer::pem_slice_iter(pem) {
        roots.add(cert.unwrap()).unwrap();
    }
    let provider = tokio_rustls::rustls::crypto::ring::default_provider();
    let mut cfg = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn;
    Arc::new(cfg)
}

fn mux_ws_request(
    origin: &str,
    address: std::net::SocketAddr,
    epoch: &HostEpoch,
) -> http::Request<()> {
    let scheme = if origin.starts_with("https://") {
        "wss"
    } else {
        "ws"
    };
    let mut req = format!("{scheme}://{address}{MUX_PATH}")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("origin", origin.parse().unwrap());
    req.headers_mut()
        .insert("sec-fetch-site", "same-origin".parse().unwrap());
    req.headers_mut()
        .insert("cookie", browser_cookie(origin, TOKEN).parse().unwrap());
    req.headers_mut().insert(
        "sec-websocket-protocol",
        MuxPreface {
            device: DeviceId::from_bytes([1; 16]),
            epoch: epoch.clone(),
        }
        .encode()
        .parse()
        .unwrap(),
    );
    req
}

#[derive(Debug)]
struct ExactControlEcho;
#[async_trait]
impl ApiHandler for ExactControlEcho {
    async fn invoke(
        &self,
        _: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let capacity = output.into_finite()?;
        Ok(ApiOutput::Reply(ApiMessage {
            json: capacity.copy(input.as_bytes())?,
            binary: None,
        }))
    }
}

#[derive(Debug)]
struct BusyDataRead;
#[async_trait]
impl ApiHandler for BusyDataRead {
    async fn invoke(
        &self,
        _: ApiContext,
        _: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let capacity = output.into_finite()?;
        let mut payload = vec![b'a'; 32 * 1024];
        payload[0] = b'"';
        payload[32 * 1024 - 1] = b'"';
        Ok(ApiOutput::Reply(ApiMessage {
            json: capacity.copy(&payload)?,
            binary: None,
        }))
    }
}

#[derive(Debug)]
struct FastFirehose(Arc<AtomicUsize>);
struct FirehoseDrop(Arc<AtomicUsize>);
impl Drop for FirehoseDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[async_trait]
impl ApiHandler for FastFirehose {
    async fn invoke(
        &self,
        _: ApiContext,
        _: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let ApiResponseCapacity::Subscription { budget, .. } = output else {
            panic!("subscription");
        };
        let dropped = FirehoseDrop(self.0.clone());
        Ok(ApiOutput::Stream(ApiStream::new(
            futures_util::stream::unfold(
                (0_u64, budget, dropped),
                |(seq, budget, dropped)| async move {
                    let json_str = format!(
                        r#"{{"seq":{seq},"u64_max":18446744073709551615,"dec":0.10000000000000000001}}"#
                    );
                    let json = budget.copy(json_str.as_bytes()).unwrap();
                    Some((
                        Ok(ApiMessage { json, binary: None }),
                        (seq + 1, budget, dropped),
                    ))
                },
            ),
        )))
    }
}

#[derive(Debug)]
struct GatedMutation {
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
    executions: Arc<AtomicUsize>,
}
#[async_trait]
impl ApiHandler for GatedMutation {
    async fn invoke(
        &self,
        _: ApiContext,
        _: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        Ok(ApiOutput::Reply(ApiMessage {
            json: output.into_finite()?.copy(b"{\"ok\":true}")?,
            binary: None,
        }))
    }
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    let idx = ((samples.len() as f64 * p).ceil() as usize)
        .saturating_sub(1)
        .min(samples.len() - 1);
    samples[idx]
}

struct ReceivedMuxMessage {
    kind: MuxFrameKind,
    mux_id: u32,
    json: String,
    binary: Vec<u8>,
}

#[derive(Default)]
struct MuxClientReassembler {
    text: std::collections::HashMap<u32, (MuxFrameKind, usize, String)>,
    bin: std::collections::HashMap<u32, (MuxFrameKind, String, usize, Vec<u8>)>,
}

impl MuxClientReassembler {
    fn feed(&mut self, msg: Message) -> Option<ReceivedMuxMessage> {
        match msg {
            Message::Text(raw) => match decode_mux_server_text_frame(raw.as_str()).unwrap() {
                MuxServerTextFrame::Complete {
                    kind,
                    mux_id,
                    binary_len,
                    json,
                } => {
                    if binary_len == 0 {
                        Some(ReceivedMuxMessage {
                            kind,
                            mux_id,
                            json: json.to_owned(),
                            binary: Vec::new(),
                        })
                    } else {
                        self.bin.insert(
                            mux_id,
                            (
                                kind,
                                json.to_owned(),
                                binary_len as usize,
                                Vec::with_capacity(binary_len as usize),
                            ),
                        );
                        None
                    }
                }
                MuxServerTextFrame::TextBegin {
                    orig_kind,
                    mux_id,
                    binary_len,
                    chunk,
                } => {
                    assert!(chunk.len() <= MUX_CHUNK_BYTES);
                    self.text
                        .insert(mux_id, (orig_kind, binary_len as usize, chunk.to_owned()));
                    None
                }
                MuxServerTextFrame::TextMore { mux_id, chunk } => {
                    assert!(chunk.len() <= MUX_CHUNK_BYTES);
                    self.text.get_mut(&mux_id).unwrap().2.push_str(chunk);
                    None
                }
                MuxServerTextFrame::TextEnd { mux_id, chunk } => {
                    assert!(chunk.len() <= MUX_CHUNK_BYTES);
                    let (kind, binary_len, mut acc) = self.text.remove(&mux_id).unwrap();
                    acc.push_str(chunk);
                    if binary_len == 0 {
                        Some(ReceivedMuxMessage {
                            kind,
                            mux_id,
                            json: acc,
                            binary: Vec::new(),
                        })
                    } else {
                        self.bin.insert(
                            mux_id,
                            (kind, acc, binary_len, Vec::with_capacity(binary_len)),
                        );
                        None
                    }
                }
            },
            Message::Binary(raw) => {
                let (mux_id, chunk) = decode_mux_binary_chunk(&raw).unwrap();
                assert!(chunk.len() <= MUX_CHUNK_BYTES);
                let entry = self.bin.get_mut(&mux_id).unwrap();
                entry.3.extend_from_slice(chunk);
                if entry.3.len() == entry.2 {
                    let (kind, json, _, binary) = self.bin.remove(&mux_id).unwrap();
                    Some(ReceivedMuxMessage {
                        kind,
                        mux_id,
                        json,
                        binary,
                    })
                } else {
                    assert!(entry.3.len() < entry.2);
                    None
                }
            }
            _ => None,
        }
    }

    async fn next_message<S>(&mut self, socket: &mut WebSocketStream<S>) -> ReceivedMuxMessage
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        loop {
            let msg = socket.next().await.unwrap().unwrap();
            if let Some(done) = self.feed(msg) {
                return done;
            }
        }
    }
}

async fn verify_device_subscriptions(
    first: &mut WebSocketStream<TcpStream>,
    mut other: WebSocketStream<TcpStream>,
    path: &str,
) {
    const DEVICE_SLOTS: u32 = 32;
    let extra = DEVICE_SLOTS + 1;
    let mut rx = MuxClientReassembler::default();
    let header = serde_json::to_vec(&MuxBeginHeader {
        path: path.to_owned(),
        content_length: Some(2),
    })
    .unwrap();
    let begin = |id| {
        Message::Binary(
            encode_mux_frame(MuxFrameKind::BeginCall, id, &header, b"{")
                .unwrap()
                .into(),
        )
    };
    // Fill the device at the input boundary on one socket.
    for id in 1..=DEVICE_SLOTS {
        first.feed(begin(id)).await.unwrap();
    }
    for socket in [&mut *first, &mut other] {
        socket
            .send(Message::Text(format!("01:{extra}:{path}\n{{}}").into()))
            .await
            .unwrap();
        let frame = rx.next_message(socket).await;
        assert_eq!(frame.mux_id, extra);
        assert_eq!(frame.kind, MuxFrameKind::ReplyApiError);
        assert_eq!(frame.json, r#"{"code":"capacity"}"#);
    }

    // A slot released on one socket is immediately usable on the other.
    first
        .send(Message::Text(format!("05:{DEVICE_SLOTS}\n").into()))
        .await
        .unwrap();
    assert_eq!(
        rx.next_message(first).await.kind,
        MuxFrameKind::PendingAborted
    );
    other.feed(begin(1)).await.unwrap();
    other.send(Message::Text("05:1\n".into())).await.unwrap();
    assert_eq!(
        rx.next_message(&mut other).await.kind,
        MuxFrameKind::PendingAborted
    );
    other.close(None).await.unwrap();
    for id in 1..DEVICE_SLOTS {
        first
            .send(Message::Text(format!("05:{id}\n").into()))
            .await
            .unwrap();
        let frame = rx.next_message(first).await;
        assert_eq!(frame.kind, MuxFrameKind::PendingAborted);
        assert_eq!(frame.mux_id, id);
    }
}

async fn verify_mux_latency_and_semantics<S>(
    mut socket: WebSocketStream<S>,
    control_path: &str,
    data_path: &str,
    stream_path: &str,
    mutate_path: &str,
    stream_dropped: &AtomicUsize,
    mut_entered: &Semaphore,
    mut_release: &Semaphore,
    mut_executions: &AtomicUsize,
    p95_ceiling_ms: f64,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut rx = MuxClientReassembler::default();
    // 1. Open firehose subscription (mux_id = 1) via Text frame: verify exact u64::MAX + decimal JSON & 64-credit window.
    socket
        .send(Message::Text(format!("01:1:{stream_path}\n{{}}").into()))
        .await
        .unwrap();

    let mut ready_seen = false;
    let mut items_received = 0_u32;
    while items_received < MUX_STREAM_INITIAL_CREDITS {
        let frame = rx.next_message(&mut socket).await;
        assert_eq!(frame.mux_id, 1);
        match frame.kind {
            MuxFrameKind::StreamReady => ready_seen = true,
            MuxFrameKind::StreamItem => {
                assert!(
                    frame.json.contains("18446744073709551615"),
                    "{}",
                    frame.json
                );
                assert!(
                    frame.json.contains("0.10000000000000000001"),
                    "{}",
                    frame.json
                );
                items_received += 1;
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
    assert!(ready_seen);
    // 65th item must wait for credit (slow consumer does NOT stall control calls!).
    assert!(
        tokio::time::timeout(Duration::from_millis(25), socket.next())
            .await
            .is_err(),
        "stream must pause after {MUX_STREAM_INITIAL_CREDITS} initial pull credits"
    );

    // 2. Measure Control round-trip latency under concurrent Data reads + stalled/credited stream.
    let mut samples_ms = Vec::with_capacity(20);
    for round in 0..20_u32 {
        // Grant 2 stream credits and fire 4 concurrent Data reads alongside 1 Control call.
        socket
            .feed(Message::Text("06:1\n{\"credits\":2}".into()))
            .await
            .unwrap();
        for d in 0..4_u32 {
            let data_id = 1000 + round * 10 + d;
            socket
                .feed(Message::Text(
                    format!("01:{data_id}:{data_path}\n{{}}").into(),
                ))
                .await
                .unwrap();
        }
        let ctrl_id = 50_000 + round;
        let ctrl_payload = r#"{"cancel_probe":18446744073709551615}"#;
        let started = std::time::Instant::now();
        socket
            .send(Message::Text(
                format!("01:{ctrl_id}:{control_path}\n{ctrl_payload}").into(),
            ))
            .await
            .unwrap();

        let mut got_ctrl = false;
        let mut got_data = 0;
        let mut got_items = 0;
        while !got_ctrl || got_data < 4 || got_items < 2 {
            let frame = rx.next_message(&mut socket).await;
            if frame.mux_id == ctrl_id {
                assert_eq!(frame.kind, MuxFrameKind::ReplyOk);
                assert_eq!(frame.json, ctrl_payload);
                samples_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                got_ctrl = true;
            } else if frame.mux_id == 1 && frame.kind == MuxFrameKind::StreamItem {
                got_items += 1;
            } else if frame.kind == MuxFrameKind::ReplyOk {
                got_data += 1;
            }
        }
    }
    let p95 = percentile_ms(&mut samples_ms, 0.95);
    assert!(
        p95 <= p95_ceiling_ms,
        "Control latency p95={p95:.2}ms exceeded {p95_ceiling_ms}ms"
    );

    // 3. Pre-dispatch AbortPending releases slot without running mutation.
    let begin = encode_mux_frame(
        MuxFrameKind::BeginCall,
        70_001,
        &serde_json::to_vec(&MuxBeginHeader {
            path: mutate_path.to_owned(),
            content_length: Some(10),
        })
        .unwrap(),
        b"{\"a\":",
    )
    .unwrap();
    socket.send(Message::Binary(begin.into())).await.unwrap();
    socket
        .send(Message::Text("05:70001\n".into()))
        .await
        .unwrap();
    let aborted = rx.next_message(&mut socket).await;
    assert_eq!(aborted.kind, MuxFrameKind::PendingAborted);
    assert_eq!(aborted.mux_id, 70_001);
    assert_eq!(mut_executions.load(Ordering::SeqCst), 0);

    // 4. Post-dispatch AbortPending on Mutation detaches waiter while mutation runs exactly once.
    socket
        .send(Message::Text(
            format!("01:70002:{mutate_path}\n{{}}").into(),
        ))
        .await
        .unwrap();
    mut_entered.acquire().await.unwrap().forget();
    socket
        .send(Message::Text("05:70002\n".into()))
        .await
        .unwrap();
    mut_release.add_permits(1);
    assert_eq!(mut_executions.load(Ordering::SeqCst), 1);

    // 5. Two closes for the same active subscription release it once.
    for _ in 0..2 {
        socket.send(Message::Text("07:1\n".into())).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while stream_dropped.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let _ = socket.close(None).await;
}

#[tokio::test]
async fn mux_tls_quotas_and_control_latency() {
    // Part A: Verify 16 concurrent 128 KiB Control calls across 4 devices fit the 2 MiB budget, 17th rejects.
    {
        let execution = Execution::native(tokio::runtime::Handle::current());
        let registry = Arc::new(ApiRegistry::new(execution.clone()));
        let gate = Arc::new(GatedMutation {
            entered: Arc::new(Semaphore::new(0)),
            release: Arc::new(Semaphore::new(0)),
            executions: Arc::new(AtomicUsize::new(0)),
        });
        let mut ctrl_spec = spec("ctrl128k", OperationClass::Control, OperationEffect::Read);
        ctrl_spec.maximum_request_bytes = 128 * 1024;
        ctrl_spec.maximum_response_bytes = 128 * 1024;
        let reg = registry.register(ctrl_spec.clone(), gate.clone()).unwrap();
        let mut payload = vec![b'x'; 128 * 1024];
        payload[0] = b'"';
        payload[128 * 1024 - 1] = b'"';

        let mut admitted_waiters = Vec::new();
        for dev_idx in 1..=4_u8 {
            let origin = rsi_api_protocol::CallOrigin::Device(AuthenticatedDevice::new(
                DeviceId::from_bytes([dev_idx; 16]),
                CancellationToken::new(),
            ));
            for _ in 0..4 {
                let inv = registry.admit(&ctrl_spec.call(), origin.clone()).unwrap();
                let input = inv.input_budget().copy(&payload).unwrap();
                admitted_waiters.push(inv.invoke(input));
            }
            // 5th on same device rejected (per-device Control limit = 4).
            assert!(matches!(
                registry.admit(&ctrl_spec.call(), origin),
                Err(ApiError::Capacity)
            ));
        }
        assert_eq!(admitted_waiters.len(), 16);
        // 17th global Control call rejected (Host Control limit = 16, matching 2 MiB pool).
        assert!(matches!(
            registry.admit(&ctrl_spec.call(), rsi_api_protocol::CallOrigin::Local),
            Err(ApiError::Capacity)
        ));
        gate.release.add_permits(16);
        for waiter in admitted_waiters {
            assert!(waiter.await.is_ok());
        }
        reg.close().await;
        registry.close().await;
    }

    // Part B: Loopback ws:// and Production TLS wss:// (both HTTP/1.1 ALPN and HTTP/2 Extended CONNECT).
    for tls in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("{}://{address}", if tls { "https" } else { "http" });
        let execution = Execution::native(tokio::runtime::Handle::current());
        let registry = Arc::new(ApiRegistry::new(execution.clone()));
        let epoch = HostEpoch::from_bytes([7; 16]);
        let connection = rsi_api::ConnectionApi::register(
            registry.clone(),
            registry.as_ref(),
            EndpointId::from_bytes([6; 16]),
            epoch.clone(),
        )
        .unwrap();

        let mut ctrl_spec = spec(
            "cancel_probe",
            OperationClass::Control,
            OperationEffect::Read,
        );
        ctrl_spec.maximum_request_bytes = 128 * 1024;
        ctrl_spec.maximum_response_bytes = 128 * 1024;
        let data_spec = OperationSpec {
            maximum_response_bytes: 64 * 1024,
            ..spec("busy_read", OperationClass::Data, OperationEffect::Read)
        };
        let stream_spec = OperationSpec {
            maximum_response_bytes: 4096,
            ..spec(
                "firehose",
                OperationClass::Subscription,
                OperationEffect::Read,
            )
        };
        let mutate_spec = spec("once_mut", OperationClass::Data, OperationEffect::Mutation);

        let stream_dropped = Arc::new(AtomicUsize::new(0));
        let mut_entered = Arc::new(Semaphore::new(0));
        let mut_release = Arc::new(Semaphore::new(0));
        let mut_executions = Arc::new(AtomicUsize::new(0));

        let r1 = registry
            .register(ctrl_spec.clone(), Arc::new(ExactControlEcho))
            .unwrap();
        let r2 = registry
            .register(data_spec.clone(), Arc::new(BusyDataRead))
            .unwrap();
        let r3 = registry
            .register(
                stream_spec.clone(),
                Arc::new(FastFirehose(stream_dropped.clone())),
            )
            .unwrap();
        let r4 = registry
            .register(
                mutate_spec.clone(),
                Arc::new(GatedMutation {
                    entered: mut_entered.clone(),
                    release: mut_release.clone(),
                    executions: mut_executions.clone(),
                }),
            )
            .unwrap();

        let server = HttpServer::from_listener(
            execution,
            listener,
            HttpConfig {
                bind: address,
                public_origin: origin.clone(),
                tls: tls.then(tls_files),
                allow_loopback_http: !tls,
            },
            HttpServices {
                dispatch: registry.clone(),
                authentication: Arc::new(MultiAuth::default()),
                endpoint: EndpointId::from_bytes([6; 16]),
                epoch: epoch.clone(),
            },
        )
        .await
        .unwrap();
        let stop = CancellationToken::new();
        let server_task = tokio::spawn(server.serve(stop.clone()));

        let ctrl_path = ctrl_spec.call().to_path();
        let data_path = data_spec.call().to_path();
        let stream_path = stream_spec.call().to_path();
        let mutate_path = mutate_spec.call().to_path();

        if !tls {
            let connect = || async {
                let (ws, resp) = tokio_tungstenite::client_async(
                    mux_ws_request(&origin, address, &epoch),
                    TcpStream::connect(address).await.unwrap(),
                )
                .await
                .unwrap();
                assert_eq!(resp.status(), 101);
                ws
            };
            let mut ws = connect().await;
            verify_device_subscriptions(&mut ws, connect().await, &stream_path).await;
            verify_mux_latency_and_semantics(
                ws,
                &ctrl_path,
                &data_path,
                &stream_path,
                &mutate_path,
                &stream_dropped,
                &mut_entered,
                &mut_release,
                &mut_executions,
                50.0,
            )
            .await;
        } else {
            // 1) TLS HTTP/1.1 ALPN wss:// upgrade
            let connector_h1 = TlsConnector::from(tls_client_config(vec![b"http/1.1".to_vec()]));
            let tcp = TcpStream::connect(address).await.unwrap();
            let server_name = ServerName::try_from("127.0.0.1").unwrap();
            let tls_stream = connector_h1
                .connect(server_name.clone(), tcp)
                .await
                .unwrap();
            let (ws_h1, resp_h1) = tokio_tungstenite::client_async(
                mux_ws_request(&origin, address, &epoch),
                tls_stream,
            )
            .await
            .unwrap();
            assert_eq!(resp_h1.status(), 101);
            verify_mux_latency_and_semantics(
                ws_h1,
                &ctrl_path,
                &data_path,
                &stream_path,
                &mutate_path,
                &stream_dropped,
                &mut_entered,
                &mut_release,
                &mut_executions,
                100.0,
            )
            .await;

            // Reset counters for H2 Extended CONNECT leg
            stream_dropped.store(0, Ordering::SeqCst);
            mut_executions.store(0, Ordering::SeqCst);

            // 2) TLS HTTP/2 Extended CONNECT (RFC 8441 `:protocol = websocket`)
            let connector_h2 = TlsConnector::from(tls_client_config(vec![b"h2".to_vec()]));
            let tcp_h2 = TcpStream::connect(address).await.unwrap();
            let tls_h2 = connector_h2.connect(server_name, tcp_h2).await.unwrap();
            assert_eq!(tls_h2.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
            let (mut sender, conn) =
                hyper::client::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .handshake(hyper_util::rt::TokioIo::new(tls_h2))
                    .await
                    .unwrap();
            let conn_task = tokio::spawn(async move {
                let _ = conn.await;
            });
            let preface = MuxPreface {
                device: DeviceId::from_bytes([1; 16]),
                epoch: epoch.clone(),
            }
            .encode();
            let mut connect_req = http::Request::builder()
                .method(http::Method::CONNECT)
                .uri(format!("{origin}{MUX_PATH}"))
                .header("origin", &origin)
                .header("sec-fetch-site", "same-origin")
                .header("cookie", browser_cookie(&origin, TOKEN))
                .header("sec-websocket-protocol", &preface)
                .body(http_body_util::Empty::<Bytes>::new())
                .unwrap();
            connect_req
                .extensions_mut()
                .insert(hyper::ext::Protocol::from_static("websocket"));
            let mut resp_h2 = sender.send_request(connect_req).await.unwrap();
            assert_eq!(resp_h2.status(), 200);
            assert_eq!(resp_h2.headers()["sec-websocket-protocol"], preface);
            let upgraded = hyper::upgrade::on(&mut resp_h2).await.unwrap();
            let ws_h2 = WebSocketStream::from_raw_socket(
                hyper_util::rt::TokioIo::new(upgraded),
                Role::Client,
                None,
            )
            .await;
            verify_mux_latency_and_semantics(
                ws_h2,
                &ctrl_path,
                &data_path,
                &stream_path,
                &mutate_path,
                &stream_dropped,
                &mut_entered,
                &mut_release,
                &mut_executions,
                100.0,
            )
            .await;
            conn_task.abort();
        }

        stop.cancel();
        server_task.await.unwrap().unwrap();
        r1.close().await;
        r2.close().await;
        r3.close().await;
        r4.close().await;
        connection.close().await;
        registry.close().await;
    }
}

#[derive(Debug)]
struct GatedUploadHandler {
    active: Arc<AtomicUsize>,
    dropped_uncommitted: Arc<AtomicUsize>,
    hold: Arc<Semaphore>,
}

#[derive(Debug)]
struct GatedUploadSink {
    bytes: u64,
    output: FiniteResponseCapacity,
    active: Arc<AtomicUsize>,
    dropped_uncommitted: Arc<AtomicUsize>,
    hold: Arc<Semaphore>,
    committed: bool,
}

impl Drop for GatedUploadSink {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        if !self.committed {
            self.dropped_uncommitted.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[async_trait]
impl StreamingUploadSink for GatedUploadSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        assert!(chunk.len() <= 64 * 1024);
        self.bytes += chunk.len() as u64;
        self.hold.acquire().await.unwrap().forget();
        Ok(())
    }
    async fn finish(mut self: Box<Self>) -> Result<RetainedBytes> {
        self.committed = true;
        let bytes = self.bytes;
        let output = std::mem::replace(
            &mut self.output,
            FiniteResponseCapacity::Measured {
                budget: rsi_api_protocol::ByteBudget::default(),
                maximum: 0,
            },
        );
        output.encode(&serde_json::json!({ "bytes": bytes }))
    }
}

#[async_trait]
impl StreamingUploadHandler for GatedUploadHandler {
    async fn begin(
        &self,
        _: ApiContext,
        _: StreamingUploadMetadata,
        output: FiniteResponseCapacity,
    ) -> Result<Box<dyn StreamingUploadSink>> {
        self.active.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(GatedUploadSink {
            bytes: 0,
            output,
            active: self.active.clone(),
            dropped_uncommitted: self.dropped_uncommitted.clone(),
            hold: self.hold.clone(),
            committed: false,
        }))
    }
}

#[tokio::test]
async fn streaming_upload_http_quotas_and_32mib_ceiling() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = Arc::new(ApiRegistry::new(execution.clone()));
    let epoch = HostEpoch::from_bytes([8; 16]);
    let connection = rsi_api::ConnectionApi::register(
        registry.clone(),
        registry.as_ref(),
        EndpointId::from_bytes([5; 16]),
        epoch.clone(),
    )
    .unwrap();
    let active = Arc::new(AtomicUsize::new(0));
    let dropped_uncommitted = Arc::new(AtomicUsize::new(0));
    let hold = Arc::new(Semaphore::new(0));
    let server = HttpServer::from_listener(
        execution,
        listener,
        HttpConfig {
            bind: address,
            public_origin: origin.clone(),
            tls: None,
            allow_loopback_http: true,
        },
        HttpServices {
            dispatch: registry.clone(),
            authentication: Arc::new(MultiAuth::default()),
            endpoint: EndpointId::from_bytes([5; 16]),
            epoch: epoch.clone(),
        },
    )
    .await
    .unwrap()
    .with_streaming_upload(Arc::new(GatedUploadHandler {
        active: active.clone(),
        dropped_uncommitted: dropped_uncommitted.clone(),
        hold: hold.clone(),
    }));
    let stop = CancellationToken::new();
    let server_task = tokio::spawn(server.serve(stop.clone()));
    let url = format!("{origin}/api/v2/media/publish-file");

    // 1) Declared Content-Length > 32 MiB rejects immediately with 400 Invalid.
    let mut raw_gt_32m = TcpStream::connect(address).await.unwrap();
    raw_gt_32m
        .write_all(
            format!(
                "POST /api/v2/media/publish-file HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\nX-Rsi-Csrf: 1\r\nCookie: {}\r\nX-Rsi-Wire-Version: 2\r\nX-Rsi-Host-Epoch: {}\r\nX-Rsi-Upload-Name: big.bin\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                browser_cookie(&origin, TOKEN),
                epoch.as_str(),
                32 * 1024 * 1024 + 1
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut resp_buf = vec![0; 512];
    let n = raw_gt_32m.read(&mut resp_buf).await.unwrap();
    let text = String::from_utf8_lossy(&resp_buf[..n]);
    assert!(text.starts_with("HTTP/1.1 400 "), "{text}");

    // 2) Per-credential-device limit = 2: open 2 in-flight uploads on TOKEN, 3rd gets 429 Capacity!
    let mut held_uploads = Vec::new();
    for _ in 0..2 {
        let mut s = TcpStream::connect(address).await.unwrap();
        s.write_all(
            format!(
                "POST /api/v2/media/publish-file HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\nX-Rsi-Csrf: 1\r\nCookie: {}\r\nX-Rsi-Wire-Version: 2\r\nX-Rsi-Host-Epoch: {}\r\nX-Rsi-Upload-Name: test.bin\r\nContent-Type: application/octet-stream\r\nContent-Length: 8\r\n\r\nabcd",
                browser_cookie(&origin, TOKEN),
                epoch.as_str(),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        held_uploads.push(s);
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while active.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let third = Harness::client()
        .post(&url)
        .header("origin", &origin)
        .header("x-rsi-csrf", "1")
        .header("cookie", browser_cookie(&origin, TOKEN))
        .header("x-rsi-wire-version", "2")
        .header("x-rsi-host-epoch", epoch.as_str())
        .header("x-rsi-upload-name", "third.bin")
        .header("content-type", "application/octet-stream")
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(third.status(), 429);

    // Aborting in-flight uploads cleans up uncommitted sinks and frees device quota.
    drop(held_uploads);
    hold.add_permits(16);
    tokio::time::timeout(Duration::from_secs(2), async {
        while dropped_uncommitted.load(Ordering::SeqCst) < 2 || active.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let ok_resp = Harness::client()
        .post(&url)
        .header("origin", &origin)
        .header("x-rsi-csrf", "1")
        .header("cookie", browser_cookie(&origin, TOKEN))
        .header("x-rsi-wire-version", "2")
        .header("x-rsi-host-epoch", epoch.as_str())
        .header("x-rsi-upload-name", "hello%20world.txt")
        .header("content-type", "application/octet-stream")
        .body(vec![b'z'; 100 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), 200);
    let json: serde_json::Value = serde_json::from_slice(&ok_resp.bytes().await.unwrap()).unwrap();
    assert_eq!(json["bytes"], 100 * 1024);

    stop.cancel();
    server_task.await.unwrap().unwrap();
    connection.close().await;
    registry.close().await;
}

#[derive(Debug)]
struct LargeEchoHandler(usize);

#[async_trait]
impl ApiHandler for LargeEchoHandler {
    async fn invoke(
        &self,
        _: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let cap = output.into_finite()?;
        let body = vec![b'R'; self.0];
        let meta = serde_json::json!({ "in_len": input.len(), "out_len": body.len() });
        let json = cap.encode(&meta)?;
        let bin = rsi_api_protocol::ByteBudget::default().copy(&body).unwrap();
        Ok(ApiOutput::Reply(ApiMessage {
            json,
            binary: Some(bin),
        }))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn mux_large_response_inbound_frame_ceiling_and_writer_failure_cancellation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = Arc::new(ApiRegistry::new(execution.clone()));
    let epoch = HostEpoch::from_bytes([9; 16]);
    let connection = rsi_api::ConnectionApi::register(
        registry.clone(),
        registry.as_ref(),
        EndpointId::from_bytes([9; 16]),
        epoch.clone(),
    )
    .unwrap();

    let mut ctrl_spec = spec("ctrl_ping", OperationClass::Control, OperationEffect::Read);
    ctrl_spec.maximum_request_bytes = 1024;
    ctrl_spec.maximum_response_bytes = 1024;

    let mut large_spec = spec("large_data", OperationClass::Data, OperationEffect::Read);
    large_spec.encoding = RequestEncoding::Binary;
    large_spec.maximum_request_bytes = 16 * 1024 * 1024;
    large_spec.maximum_response_bytes = 1024 * 1024;

    let mut hold_spec = spec("hold_read", OperationClass::Data, OperationEffect::Read);
    hold_spec.maximum_request_bytes = 1024;
    hold_spec.maximum_response_bytes = 1024;

    #[derive(Debug, Default)]
    struct HoldRead {
        entered: tokio::sync::Notify,
        cancelled: CancellationToken,
    }
    #[async_trait]
    impl ApiHandler for HoldRead {
        async fn invoke(
            &self,
            _: ApiContext,
            _: RetainedBytes,
            _: ApiResponseCapacity,
        ) -> Result<ApiOutput> {
            let _on_drop = self.cancelled.clone().drop_guard();
            self.entered.notify_one();
            std::future::pending().await
        }
    }

    let hold = Arc::new(HoldRead::default());
    let opening = Arc::new(HoldRead::default());
    let opening_spec = spec(
        "opening",
        OperationClass::Subscription,
        OperationEffect::Read,
    );
    let _opening = registry
        .register(opening_spec.clone(), opening.clone())
        .unwrap();
    let _r1 = registry
        .register(ctrl_spec.clone(), Arc::new(LargeEchoHandler(32)))
        .unwrap();
    let large_registration = registry
        .register(large_spec.clone(), Arc::new(LargeEchoHandler(320 * 1024)))
        .unwrap();
    let _r3 = registry.register(hold_spec.clone(), hold.clone()).unwrap();

    let server = HttpServer::from_listener(
        execution,
        listener,
        HttpConfig {
            bind: address,
            public_origin: origin.clone(),
            tls: None,
            allow_loopback_http: true,
        },
        HttpServices {
            dispatch: registry.clone(),
            authentication: Arc::new(MultiAuth::default()),
            endpoint: EndpointId::from_bytes([9; 16]),
            epoch: epoch.clone(),
        },
    )
    .await
    .unwrap();
    let stop = CancellationToken::new();
    let server_task = tokio::spawn(server.serve(stop.clone()));

    // 1. Incremental >128 KiB request (200 KiB via BeginCall + CallData + CallFinish)
    //    succeeds AND returns a >128 KiB response (320 KiB), followed by a Control reply!
    let (mut ws, _) = tokio_tungstenite::client_async(
        mux_ws_request(&origin, address, &epoch),
        TcpStream::connect(address).await.unwrap(),
    )
    .await
    .unwrap();
    let large_path = large_spec.call().to_path();
    let ctrl_path = ctrl_spec.call().to_path();
    let mut rx = MuxClientReassembler::default();
    for size in [0, 128, 96 * 1024, 200 * 1024, 16 * 1024 * 1024] {
        let req_body = vec![0x42_u8; size];
        let begin_hdr = serde_json::to_vec(&serde_json::json!({
            "path": large_path,
            "content_length": req_body.len(),
        }))
        .unwrap();
        ws.send(Message::Binary(
            encode_mux_frame(MuxFrameKind::BeginCall, 1, &begin_hdr, &[])
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
        for chunk in req_body.chunks(64 * 1024) {
            ws.send(Message::Binary(
                encode_mux_frame(MuxFrameKind::CallData, 1, &[], chunk)
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
        }
        ws.send(Message::Binary(
            encode_mux_frame(MuxFrameKind::CallFinish, 1, &[], &[])
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();

        let decoded_large = rx.next_message(&mut ws).await;
        assert_eq!(decoded_large.kind, MuxFrameKind::ReplyOk);
        assert_eq!(decoded_large.mux_id, 1);
        assert_eq!(decoded_large.binary.len(), 320 * 1024);
        let meta: serde_json::Value = serde_json::from_str(&decoded_large.json).unwrap();
        assert_eq!(meta["in_len"], size);
    }
    // Subsequent small Control call on the same socket succeeds cleanly!
    ws.send(Message::Text(format!("01:2:{ctrl_path}\n{{}}").into()))
        .await
        .unwrap();
    let decoded_ctrl = rx.next_message(&mut ws).await;
    assert_eq!(decoded_ctrl.kind, MuxFrameKind::ReplyOk);
    assert_eq!(decoded_ctrl.mux_id, 2);
    assert_eq!(decoded_ctrl.binary.len(), 32);

    // The following caller reply also confirms this partial input reached the registry.
    ws.feed(Message::Text(
        format!("02:7:10:{large_path}\npartial").into(),
    ))
    .await
    .unwrap();

    // The registered credential policy identifies this cookie, even on a shared-owner socket.
    ws.send(Message::Text(
        format!(
            "01:5:{}\n{{}}",
            rsi_api_protocol::caller_operation().call().to_path()
        )
        .into(),
    ))
    .await
    .unwrap();
    let frame = rx.next_message(&mut ws).await;
    assert_eq!(frame.kind, MuxFrameKind::ReplyOk);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&frame.json).unwrap()["device_id"],
        DeviceId::from_bytes([1; 16]).as_str()
    );

    tokio::time::timeout(Duration::from_secs(2), large_registration.close())
        .await
        .expect("retirement must drain incomplete input without a peer message");
    let retired = rx.next_message(&mut ws).await;
    assert_eq!(retired.mux_id, 7);
    assert_eq!(retired.kind, MuxFrameKind::ReplyApiError);
    assert_eq!(retired.json, r#"{"code":"generation_retired"}"#);

    // Closing an opening stream must cancel its handler without waiting for StreamReady.
    ws.send(Message::Text(
        format!("01:6:{}\n{{}}", opening_spec.call().to_path()).into(),
    ))
    .await
    .unwrap();
    opening.entered.notified().await;
    ws.send(Message::Text("07:6\n".into())).await.unwrap();

    // Immediately reuse the ID. A repeated close must not disturb a finite call.
    let hold_hdr =
        serde_json::to_vec(&serde_json::json!({ "path": hold_spec.call().to_path() })).unwrap();
    ws.send(Message::Binary(
        encode_mux_frame(MuxFrameKind::OpenCall, 6, &hold_hdr, b"{}")
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), hold.entered.notified())
        .await
        .expect("replacement call must start");
    tokio::time::timeout(Duration::from_secs(2), opening.cancelled.cancelled())
        .await
        .expect("opening stream must release on close");
    ws.feed(Message::Text("07:6\n".into())).await.unwrap();
    ws.send(Message::Text(format!("01:8:{ctrl_path}\n{{}}").into()))
        .await
        .unwrap();
    let barrier = rx.next_message(&mut ws).await;
    assert_eq!(barrier.mux_id, 8);
    assert_eq!(barrier.kind, MuxFrameKind::ReplyOk);
    assert!(!hold.cancelled.is_cancelled());

    // Reject a frame >128 KiB and cancel the outstanding read on socket failure.
    let oversized_frame = encode_mux_frame(
        MuxFrameKind::OpenCall,
        4,
        &serde_json::to_vec(&serde_json::json!({"path":large_path})).unwrap(),
        &vec![0u8; 140 * 1024],
    )
    .unwrap();
    let _ = ws.send(Message::Binary(oversized_frame.into())).await;
    // Server must close the socket and cancel the in-flight `HoldRead` call!
    let closed_or_err = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(msg) = ws.next().await {
            match msg {
                Ok(Message::Close(_)) | Err(_) => return true,
                _ => {}
            }
        }
        true
    })
    .await
    .unwrap();
    assert!(closed_or_err);
    drop(ws);
    tokio::time::timeout(Duration::from_secs(3), hold.cancelled.cancelled())
        .await
        .unwrap();

    stop.cancel();
    server_task.await.unwrap().unwrap();
    connection.close().await;
    registry.close().await;
}

#[derive(Debug)]
struct LargeJsonHandler(usize);

#[async_trait]
impl ApiHandler for LargeJsonHandler {
    async fn invoke(
        &self,
        _: ApiContext,
        _: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let cap = output.into_finite()?;
        let body = serde_json::json!({ "blob": "界".repeat(self.0 / 3) });
        Ok(ApiOutput::Reply(ApiMessage {
            json: cap.encode(&body)?,
            binary: None,
        }))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn mux_v2_rejects_v1_and_interleaves_control_with_stalled_export_live_stream_and_retire() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = Arc::new(ApiRegistry::new(execution.clone()));
    let epoch = HostEpoch::from_bytes([11; 16]);
    let connection = rsi_api::ConnectionApi::register(
        registry.clone(),
        registry.as_ref(),
        EndpointId::from_bytes([12; 16]),
        epoch.clone(),
    )
    .unwrap();

    let ctrl_spec = spec("ctrl_echo", OperationClass::Control, OperationEffect::Read);
    let big_json_spec = OperationSpec {
        maximum_response_bytes: 2 * 1024 * 1024,
        ..spec("big_json", OperationClass::Data, OperationEffect::Read)
    };
    let export_spec = OperationSpec {
        maximum_response_bytes: 4096,
        ..spec(
            "stalled_export",
            OperationClass::Subscription,
            OperationEffect::Read,
        )
    };
    let live_spec = OperationSpec {
        maximum_response_bytes: 4096,
        ..spec(
            "live_events",
            OperationClass::Subscription,
            OperationEffect::Read,
        )
    };

    let export_dropped = Arc::new(AtomicUsize::new(0));
    let live_dropped = Arc::new(AtomicUsize::new(0));
    let r_ctrl = registry
        .register(ctrl_spec.clone(), Arc::new(ExactControlEcho))
        .unwrap();
    let r_big = registry
        .register(
            big_json_spec.clone(),
            Arc::new(LargeJsonHandler(512 * 1024)),
        )
        .unwrap();
    let r_export = registry
        .register(
            export_spec.clone(),
            Arc::new(FastFirehose(export_dropped.clone())),
        )
        .unwrap();
    let r_live = registry
        .register(
            live_spec.clone(),
            Arc::new(FastFirehose(live_dropped.clone())),
        )
        .unwrap();

    let server = HttpServer::from_listener(
        execution,
        listener,
        HttpConfig {
            bind: address,
            public_origin: origin.clone(),
            tls: None,
            allow_loopback_http: true,
        },
        HttpServices {
            dispatch: registry.clone(),
            authentication: Arc::new(MultiAuth::default()),
            endpoint: EndpointId::from_bytes([12; 16]),
            epoch: epoch.clone(),
        },
    )
    .await
    .unwrap();
    let stop = CancellationToken::new();
    let server_task = tokio::spawn(server.serve(stop.clone()));

    // 1. Legacy rsi-mux-v1 subprotocol must be explicitly rejected as Unauthorized.
    let mut legacy_req = mux_ws_request(&origin, address, &epoch);
    let legacy_proto = format!(
        "rsi-mux-v1.{}.{}",
        DeviceId::from_bytes([1; 16]).as_str(),
        epoch.as_str()
    );
    legacy_req
        .headers_mut()
        .insert("sec-websocket-protocol", legacy_proto.parse().unwrap());
    let legacy_err =
        tokio_tungstenite::client_async(legacy_req, TcpStream::connect(address).await.unwrap())
            .await;
    assert!(legacy_err.is_err(), "legacy rsi-mux-v1 must be rejected");

    // 2. Open rsi-mux-v2 socket with stalled export (mux_id=1) + live stream (mux_id=2)
    //    + 512 KiB multi-chunk UTF-8 JSON reply (mux_id=3) + Control call (mux_id=4).
    let (mut ws, resp) = tokio_tungstenite::client_async(
        mux_ws_request(&origin, address, &epoch),
        TcpStream::connect(address).await.unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), 101);
    let mut rx = MuxClientReassembler::default();

    ws.send(Message::Text(
        format!("01:1:{}\n{{}}", export_spec.call().to_path()).into(),
    ))
    .await
    .unwrap();
    let mut export_items = 0_u32;
    while export_items < MUX_STREAM_INITIAL_CREDITS {
        let msg = rx.next_message(&mut ws).await;
        if msg.mux_id == 1 && msg.kind == MuxFrameKind::StreamItem {
            export_items += 1;
        }
    }
    // Export (mux_id=1) is now stalled with 0 remaining credits; never grant it more.

    // Open active live stream (mux_id=2) and verify it advances freely while export is stalled.
    ws.send(Message::Text(
        format!("01:2:{}\n{{}}", live_spec.call().to_path()).into(),
    ))
    .await
    .unwrap();
    let mut live_items = 0_u32;
    while live_items < MUX_STREAM_INITIAL_CREDITS {
        let msg = rx.next_message(&mut ws).await;
        if msg.mux_id == 2 && msg.kind == MuxFrameKind::StreamItem {
            live_items += 1;
        }
    }
    // Replenish live stream by 32 credits and fire 512 KiB chunked UTF-8 JSON + Control simultaneously.
    ws.feed(Message::Text("06:2\n{\"credits\":32}".into()))
        .await
        .unwrap();
    ws.feed(Message::Text(
        format!("01:3:{}\n{{}}", big_json_spec.call().to_path()).into(),
    ))
    .await
    .unwrap();
    ws.send(Message::Text(
        format!("01:4:{}\n{{\"urgent\":true}}", ctrl_spec.call().to_path()).into(),
    ))
    .await
    .unwrap();

    let mut got_big = false;
    let mut got_ctrl = false;
    let mut extra_live = 0_u32;
    while !got_big || !got_ctrl || extra_live < 32 {
        let msg = rx.next_message(&mut ws).await;
        match msg.mux_id {
            1 => panic!("stalled export emitted item without credit"),
            2 if msg.kind == MuxFrameKind::StreamItem => extra_live += 1,
            3 => {
                assert_eq!(msg.kind, MuxFrameKind::ReplyOk);
                let parsed: serde_json::Value = serde_json::from_str(&msg.json).unwrap();
                assert_eq!(parsed["blob"].as_str().unwrap().len(), (512 * 1024 / 3) * 3);
                got_big = true;
            }
            4 => {
                assert_eq!(msg.kind, MuxFrameKind::ReplyOk);
                assert_eq!(msg.json, r#"{"urgent":true}"#);
                got_ctrl = true;
            }
            other => panic!("unexpected mux_id {other}"),
        }
    }

    // 3. Retire live stream & close stalled export; verify post-retire call is rejected with retiring error.
    let close_live = tokio::spawn(async move { r_live.close().await });
    // Read StreamEnd for retired live stream (mux_id=2).
    let end_msg = rx.next_message(&mut ws).await;
    assert_eq!(end_msg.mux_id, 2);
    assert!(matches!(
        end_msg.kind,
        MuxFrameKind::StreamEnd | MuxFrameKind::StreamApiError
    ));
    ws.send(Message::Text("07:1\n".into())).await.unwrap();
    close_live.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while export_dropped.load(Ordering::SeqCst) == 0 || live_dropped.load(Ordering::SeqCst) == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Calling the retired operation after retirement returns ReplyApiError (zero new admission).
    ws.send(Message::Text(
        format!("01:5:{}\n{{}}", live_spec.call().to_path()).into(),
    ))
    .await
    .unwrap();
    let rejected = loop {
        let msg = rx.next_message(&mut ws).await;
        if msg.mux_id == 5 {
            break msg;
        }
    };
    assert_eq!(rejected.kind, MuxFrameKind::ReplyApiError);

    let _ = ws.close(None).await;
    stop.cancel();
    server_task.await.unwrap().unwrap();
    r_ctrl.close().await;
    r_big.close().await;
    r_export.close().await;
    connection.close().await;
    registry.close().await;
}
