use rsi_extension::{ExtensionContract, ExtensionFactory, Handler, Launch};
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "opt-in installed Node executable via RSI_EXTENSION_NODE"]
async fn native_process_handshake_multiplex_cancellation_and_cleanup() {
    run_native(false, false).await;
    run_native(false, true).await;
}

#[tokio::test]
#[ignore = "opt-in installed Node executable via RSI_EXTENSION_NODE"]
async fn minimal_peer_preserves_control_progress_and_paged_bodies_at_capacity() {
    run_native(true, false).await;
}

#[derive(Debug, Default)]
struct Callbacks {
    entered: std::sync::atomic::AtomicUsize,
    changed: tokio::sync::Notify,
    ping: tokio::sync::Notify,
    body: std::sync::Mutex<Option<Vec<u8>>>,
}
#[async_trait::async_trait]
impl Handler for Callbacks {
    async fn call(
        &self,
        method: &str,
        payload: serde_json::Value,
        _: CancellationToken,
    ) -> rsi_extension::Result<serde_json::Value> {
        match method {
            "body.read" => {
                let body = self.body.lock().unwrap();
                assert_eq!(payload["token"], "a".repeat(32));
                return rsi_extension::body::fragment(
                    body.as_ref().unwrap(),
                    usize::try_from(payload["offset"].as_u64().unwrap()).unwrap(),
                );
            }
            "entered" => {
                self.entered
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.changed.notify_one();
            }
            "ping" => self.ping.notify_one(),
            _ => return Err(rsi_extension::Error::Remote("unknown callback".into())),
        }
        Ok(serde_json::Value::Null)
    }
}

#[test]
fn bound_launch_rejects_profile_replacement_and_redacts_process_details() {
    use rsi_meta::PluginFactory;
    let root = tempfile::tempdir().unwrap();
    let mut launch = Launch {
        program: root.path().join("shim.cmd"),
        cwd: root.path().to_owned(),
        arguments: vec!["private-argument".into()],
        generation: "fixture".into(),
        environment: std::collections::BTreeMap::from([("X".into(), "private-value".into())]),
    };
    let factory = || ExtensionFactory::new(Arc::new(Callbacks::default()));
    assert!(factory().with_launch(launch.clone()).is_err());
    launch.program = root.path().join("executable");
    let replacement = serde_json::to_value(&launch).unwrap();
    let bound = factory().with_launch(launch).unwrap();
    assert!(!format!("{bound:?}").contains("private-"));
    assert!(bound.prepare(&serde_json::Value::Null).is_ok());
    assert!(bound.prepare(&replacement).is_err());
    assert!(factory().prepare(&replacement).is_ok());
    assert!(factory().prepare(&serde_json::Value::Null).is_err());
}

#[allow(clippy::too_many_lines)] // One process lifetime proves admission, wire progress and owned teardown.
async fn run_native(saturate_and_paged: bool, bound: bool) {
    let node = std::env::var("RSI_EXTENSION_NODE").expect("explicit installed Node path");
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    let process = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "process",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_process_local::ProcessLocalFactory),
            ),
            json!({}),
        )
        .await
        .unwrap();
    let sandbox = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "sandbox",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_sandbox_local::SandboxLocalFactory::default()),
            ),
            json!({}),
        )
        .await
        .unwrap();
    #[cfg(windows)]
    let environment = std::collections::BTreeMap::from([(
        "SystemRoot".to_owned(),
        std::env::var("SystemRoot").unwrap(),
    )]);
    #[cfg(not(windows))]
    let environment = std::collections::BTreeMap::<String, String>::new();
    let callbacks = Arc::new(Callbacks::default());
    let arguments = vec![
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(if saturate_and_paged {
                "tests/fixtures/minimal-peer.mjs"
            } else {
                "tests/fixtures/peer.mjs"
            })
            .to_str()
            .unwrap()
            .to_owned(),
        "native-test".into(),
    ];
    let launch = Launch {
        program: node.into(),
        cwd: root.path().to_owned(),
        arguments,
        environment,
        generation: "native-test".into(),
    };
    let factory = ExtensionFactory::new(callbacks.clone());
    let (factory, config) = if bound {
        (
            factory.with_launch(launch).unwrap(),
            serde_json::Value::Null,
        )
    } else {
        (factory, serde_json::to_value(launch).unwrap())
    };
    let extension = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "extension",
                "test",
                UpdateMode::Replayable,
                Arc::new(factory),
            ),
            config,
        )
        .await
        .unwrap();
    let connection = runtime.root().lookup_local::<ExtensionContract>().unwrap();
    let cancellation = CancellationToken::new();
    let token = cancellation.clone();
    let active = connection.clone();
    let hold = tokio::spawn(async move { active.request("hold", json!(null), token).await });
    let result = connection
        .request("echo", json!({"original":"中文"}), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result, json!({"original":"中文"}));
    connection
        .request("pause-input", json!(null), CancellationToken::new())
        .await
        .unwrap();
    let payload = json!({"original": "中文".repeat(90_000)});
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        connection.request("echo", payload.clone(), CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result, payload);
    assert!(started.elapsed() >= std::time::Duration::from_secs(1));
    cancellation.cancel();
    assert!(hold.await.unwrap().is_err());
    // The caller's cancellation completes before the peer acknowledges it.
    // A subsequent echo drains this fixture peer's cancellation reply first.
    connection
        .request("echo", json!(null), CancellationToken::new())
        .await
        .unwrap();
    if saturate_and_paged {
        for (expected, text, maximum) in [
            ("message", "\n".repeat(1024 * 1024), 8 * 1024 * 1024),
            ("tool", "界".repeat(1024 * 1024), 4 * 1024 * 1024),
            (
                "application-limit",
                "x".repeat(8 * 1024 * 1024 - 11),
                8 * 1024 * 1024,
            ),
        ] {
            let bytes = serde_json::to_vec(&json!({"text": text})).unwrap();
            assert!(bytes.len() <= maximum);
            let body = rsi_extension::body::Body::Paged {
                token: "a".repeat(32),
                bytes: bytes.len(),
            };
            *callbacks.body.lock().unwrap() = Some(bytes);
            assert_eq!(
                connection
                    .request(
                        "echo-body",
                        json!({"body":body,"expected":expected}),
                        CancellationToken::new()
                    )
                    .await
                    .unwrap(),
                json!(true)
            );
            callbacks.body.lock().unwrap().take();
        }
        let mut saturated = tokio::task::JoinSet::new();
        for _ in 0..64 {
            let connection = connection.clone();
            saturated.spawn(async move {
                connection
                    .request("hold", json!(null), CancellationToken::new())
                    .await
            });
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while callbacks.entered.load(std::sync::atomic::Ordering::SeqCst) != 65 {
                callbacks.changed.notified().await;
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!(
                "business admission did not settle: {error}; entered={}; connection={connection:?}",
                callbacks.entered.load(std::sync::atomic::Ordering::SeqCst)
            )
        });
        tokio::time::timeout(std::time::Duration::from_secs(8), callbacks.ping.notified())
            .await
            .unwrap();
        assert!(matches!(
            connection
                .request("echo", json!(null), CancellationToken::new())
                .await,
            Err(rsi_extension::RequestFailure::NotDispatched(
                rsi_extension::Error::Capacity
            ))
        ));
        connection.shutdown().await.unwrap();
        while let Some(result) = saturated.join_next().await {
            assert!(result.unwrap().is_err());
        }
    }
    drop(connection);
    assert!(extension.dispose().await.is_clean());
    assert!(sandbox.dispose().await.is_clean());
    assert!(process.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn v3_body_slots_no_deadlock() {
    use rsi_extension::{
        Connection, Error, MAXIMUM_BODY_TRANSFER_REQUESTS, MAXIMUM_PENDING_REQUESTS,
        RequestFailure,
        body::{Body, fragment},
        verify_handshake_reply,
    };
    use rsi_process::{
        DuplexControl, DuplexInput, DuplexOutput, DuplexRead, ManagedDuplexProcess, ProcessOutcome,
        ProcessOutput, ProcessRead,
    };
    use std::collections::BTreeMap;
    use tokio::sync::{Mutex, Semaphore, mpsc};

    #[derive(Debug)]
    struct EmptyStderr;
    impl ProcessOutput for EmptyStderr {
        fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
            None
        }
        fn read_from(&self, offset: u64) -> rsi_process::Result<ProcessRead> {
            Ok(ProcessRead {
                bytes: vec![],
                oldest_offset: offset,
                next_offset: offset,
                lossy: false,
                full_output: None,
            })
        }
        fn peek_tail(&self, _: usize) -> rsi_process::Result<ProcessRead> {
            self.read_from(0)
        }
    }

    #[derive(Debug)]
    struct PipeInput(mpsc::Sender<Vec<u8>>);
    #[async_trait::async_trait]
    impl DuplexInput for PipeInput {
        async fn write(&self, bytes: &[u8]) -> rsi_process::Result<usize> {
            self.0
                .send(bytes.to_vec())
                .await
                .map_err(|_| rsi_process::ProcessError::Io("pipe closed".into()))?;
            Ok(bytes.len())
        }
        async fn close(&self) -> rsi_process::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct PipeOutput(Mutex<mpsc::Receiver<Vec<u8>>>);
    #[async_trait::async_trait]
    impl DuplexOutput for PipeOutput {
        async fn read(&self, maximum: usize) -> rsi_process::Result<DuplexRead> {
            let mut rx = self.0.lock().await;
            match rx.recv().await {
                Some(mut chunk) => {
                    if chunk.len() > maximum {
                        chunk.truncate(maximum);
                    }
                    Ok(DuplexRead {
                        bytes: chunk,
                        eof: false,
                    })
                }
                None => Ok(DuplexRead {
                    bytes: vec![],
                    eof: true,
                }),
            }
        }
    }

    #[derive(Debug)]
    struct PipeDuplex {
        pid: u32,
        stdin: std::sync::Mutex<Option<Arc<PipeInput>>>,
        stdout: Arc<PipeOutput>,
        stderr: Arc<EmptyStderr>,
    }
    #[async_trait::async_trait]
    impl DuplexControl for PipeDuplex {
        fn pid(&self) -> u32 {
            self.pid
        }
        fn stdin(&self) -> Arc<dyn DuplexInput> {
            self.stdin.lock().unwrap().clone().expect("stdin active")
        }
        fn stdout(&self) -> Arc<dyn DuplexOutput> {
            self.stdout.clone()
        }
        fn stderr(&self) -> Arc<dyn ProcessOutput> {
            self.stderr.clone()
        }
        fn terminate(&self) {
            self.stdin.lock().unwrap().take();
        }
        async fn wait(&self) -> rsi_process::Result<ProcessOutcome> {
            Ok(ProcessOutcome {
                exit_code: Some(0),
                signal: None,
            })
        }
        async fn wait_settlement(&self) -> rsi_process::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct PagedSide {
        connection: std::sync::OnceLock<Arc<Connection>>,
        bodies: std::sync::Mutex<BTreeMap<String, Arc<Vec<u8>>>>,
        pull_slots: Semaphore,
        entered: std::sync::atomic::AtomicUsize,
        all_entered: tokio::sync::Notify,
        release_gate: CancellationToken,
    }
    impl PagedSide {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                connection: std::sync::OnceLock::new(),
                bodies: std::sync::Mutex::new(BTreeMap::new()),
                pull_slots: Semaphore::new(MAXIMUM_BODY_TRANSFER_REQUESTS),
                entered: std::sync::atomic::AtomicUsize::new(0),
                all_entered: tokio::sync::Notify::new(),
                release_gate: CancellationToken::new(),
            })
        }
    }
    #[async_trait::async_trait]
    impl Handler for PagedSide {
        async fn call(
            &self,
            method: &str,
            payload: serde_json::Value,
            cancellation: CancellationToken,
        ) -> rsi_extension::Result<serde_json::Value> {
            match method {
                "body.read" => {
                    let token = payload["token"].as_str().ok_or(Error::Protocol)?;
                    let offset =
                        usize::try_from(payload["offset"].as_u64().ok_or(Error::Protocol)?)
                            .map_err(|_| Error::Protocol)?;
                    let bytes = self
                        .bodies
                        .lock()
                        .unwrap()
                        .get(token)
                        .cloned()
                        .ok_or(Error::Protocol)?;
                    fragment(&bytes, offset)
                }
                "echo-paged" => {
                    if self
                        .entered
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                        + 1
                        == MAXIMUM_PENDING_REQUESTS
                    {
                        self.all_entered.notify_waiters();
                    }
                    // Wait until all 64 business slots on this side are occupied before pulling!
                    self.release_gate.cancelled().await;
                    let body: Body =
                        serde_json::from_value(payload).map_err(|_| Error::Protocol)?;
                    let connection = self.connection.get().unwrap().clone();
                    let decoded: serde_json::Value = body
                        .resolve(2 * 1024 * 1024, |token, offset| {
                            let connection = connection.clone();
                            let cancellation = cancellation.clone();
                            let token = token.to_owned();
                            async move {
                                let _permit = self
                                    .pull_slots
                                    .acquire()
                                    .await
                                    .map_err(|_| Error::Disconnected)?;
                                connection
                                    .request(
                                        "body.read",
                                        json!({"token": token, "offset": offset}),
                                        cancellation,
                                    )
                                    .await
                                    .map_err(|err| err.cause().clone())
                            }
                        })
                        .await?;
                    Ok(json!({ "len": decoded["blob"].as_str().unwrap().len() }))
                }
                _ => Err(Error::Remote("unsupported".into())),
            }
        }
    }

    assert!(verify_handshake_reply(&json!({"protocol": 3})).is_ok());
    let v2_err = verify_handshake_reply(&json!({"protocol": 2})).unwrap_err();
    assert!(
        v2_err.contains("rsi.extension.transport v3 is required"),
        "{v2_err}"
    );
    assert!(v2_err.contains("reinstall"), "{v2_err}");

    let (h2p_tx, h2p_rx) = mpsc::channel(512);
    let (p2h_tx, p2h_rx) = mpsc::channel(512);
    let host_proc = ManagedDuplexProcess::new(Arc::new(PipeDuplex {
        pid: 1001,
        stdin: std::sync::Mutex::new(Some(Arc::new(PipeInput(h2p_tx)))),
        stdout: Arc::new(PipeOutput(Mutex::new(p2h_rx))),
        stderr: Arc::new(EmptyStderr),
    }));
    let peer_proc = ManagedDuplexProcess::new(Arc::new(PipeDuplex {
        pid: 1002,
        stdin: std::sync::Mutex::new(Some(Arc::new(PipeInput(p2h_tx)))),
        stdout: Arc::new(PipeOutput(Mutex::new(h2p_rx))),
        stderr: Arc::new(EmptyStderr),
    }));

    let host_side = PagedSide::new();
    let peer_side = PagedSide::new();
    let host =
        Arc::new(Connection::new(host_proc, "v3-deadlock".into(), host_side.clone()).unwrap());
    let peer =
        Arc::new(Connection::new(peer_proc, "v3-deadlock".into(), peer_side.clone()).unwrap());
    host_side.connection.set(host.clone()).unwrap();
    peer_side.connection.set(peer.clone()).unwrap();

    // 600 KiB > FRAGMENT_BYTES (512 KiB), so each of the 128 calls pulls 2 fragments!
    let large_payload =
        Arc::new(serde_json::to_vec(&json!({ "blob": "a".repeat(600 * 1024) })).unwrap());
    let mut tasks = tokio::task::JoinSet::new();
    for idx in 0..MAXIMUM_PENDING_REQUESTS {
        let h_tok = format!("host-body-{idx:02}");
        host_side
            .bodies
            .lock()
            .unwrap()
            .insert(h_tok.clone(), large_payload.clone());
        let host_conn = host.clone();
        let bytes_len = large_payload.len();
        tasks.spawn(async move {
            host_conn
                .request(
                    "echo-paged",
                    serde_json::to_value(Body::Paged {
                        token: h_tok,
                        bytes: bytes_len,
                    })
                    .unwrap(),
                    CancellationToken::new(),
                )
                .await
        });

        let p_tok = format!("peer-body-{idx:02}");
        peer_side
            .bodies
            .lock()
            .unwrap()
            .insert(p_tok.clone(), large_payload.clone());
        let peer_conn = peer.clone();
        tasks.spawn(async move {
            peer_conn
                .request(
                    "echo-paged",
                    serde_json::to_value(Body::Paged {
                        token: p_tok,
                        bytes: bytes_len,
                    })
                    .unwrap(),
                    CancellationToken::new(),
                )
                .await
        });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while host_side.entered.load(std::sync::atomic::Ordering::SeqCst) < MAXIMUM_PENDING_REQUESTS
        {
            host_side.all_entered.notified().await;
        }
        while peer_side.entered.load(std::sync::atomic::Ordering::SeqCst) < MAXIMUM_PENDING_REQUESTS
        {
            peer_side.all_entered.notified().await;
        }
    })
    .await
    .expect("64 concurrent business calls per direction admitted");

    // Verify 65th business call is rejected at capacity while all 64 slots are saturated.
    assert_eq!(
        host.request("echo-paged", json!({}), CancellationToken::new())
            .await,
        Err(RequestFailure::NotDispatched(Error::Capacity))
    );

    // Release both sides so all 128 saturated business handlers pull 256 body fragments concurrently!
    host_side.release_gate.cancel();
    peer_side.release_gate.cancel();

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut completed = 0usize;
        while let Some(joined) = tasks.join_next().await {
            let reply = joined
                .unwrap()
                .expect("paged request succeeded without deadlock");
            assert_eq!(reply, json!({ "len": 600 * 1024 }));
            completed += 1;
        }
        assert_eq!(completed, 2 * MAXIMUM_PENDING_REQUESTS);
    })
    .await
    .expect("128 bidirectional paged calls settled with zero deadlock");

    let _ = host.shutdown().await;
    let _ = peer.shutdown().await;
}
