use super::*;
use rsi_process::DuplexRead;
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[tokio::test]
async fn containment_survives_panic_payload_destructors() {
    struct HostilePayload(Arc<AtomicUsize>);
    impl Drop for HostilePayload {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
            std::panic::panic_any(Self(self.0.clone()));
        }
    }
    for synchronous in [true, false] {
        let drops = Arc::new(AtomicUsize::new(0));
        let payload = HostilePayload(drops.clone());
        let result: Result<(), ProgramError> = if synchronous {
            contain_sync(|| std::panic::panic_any(payload))
        } else {
            contain(async move { std::panic::panic_any(payload) }).await
        };
        assert_eq!(result, Err(ProgramError::OutcomeUnknown));
        assert_eq!(
            drops.load(Ordering::SeqCst),
            2,
            "last hostile payload must be forgotten"
        );
    }
}

#[derive(Debug, Default)]
struct Port {
    incoming: Mutex<VecDeque<u8>>,
    written: Mutex<Vec<u8>>,
    writes: AtomicUsize,
    read_bytes: AtomicUsize,
    hold_open: bool,
    capture_failure: Option<CaptureFailure>,
}
#[derive(Clone, Copy, Debug)]
enum CaptureFailure {
    Io,
    Panic,
}
#[async_trait]
impl DuplexInput for Port {
    async fn write(&self, bytes: &[u8]) -> rsi_process::Result<usize> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        let count = bytes.len().min(7);
        self.written
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        Ok(count)
    }
    async fn close(&self) -> rsi_process::Result<()> {
        Ok(())
    }
}
#[async_trait]
impl DuplexOutput for Port {
    async fn read(&self, maximum: usize) -> rsi_process::Result<DuplexRead> {
        let bytes: Vec<_> = {
            let mut incoming = self.incoming.lock().unwrap();
            let count = maximum.min(13).min(incoming.len());
            incoming.drain(..count).collect()
        };
        if bytes.is_empty() && self.hold_open {
            std::future::pending::<()>().await;
        }
        self.read_bytes.fetch_add(bytes.len(), Ordering::SeqCst);
        Ok(DuplexRead {
            eof: bytes.is_empty(),
            bytes,
        })
    }
}
fn frames(values: impl IntoIterator<Item = Value>, hold_open: bool) -> Arc<Port> {
    let port = Arc::new(Port {
        hold_open,
        ..Port::default()
    });
    for value in values {
        let bytes = serde_json::to_vec(&value).unwrap();
        port.incoming
            .lock()
            .unwrap()
            .extend(u32::try_from(bytes.len()).unwrap().to_be_bytes());
        port.incoming.lock().unwrap().extend(bytes);
    }
    port
}
#[derive(Debug, Default)]
struct Rpc {
    entered: AtomicUsize,
    settled: AtomicUsize,
    notified: tokio::sync::Notify,
    blocked: bool,
    uncertain: bool,
}
#[async_trait]
impl ProgramToolDispatcher for Rpc {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        Arc::default()
    }
    async fn call(
        &self,
        _: String,
        args: Value,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        self.notified.notify_one();
        if self.blocked {
            cancellation.cancelled().await;
        }
        self.settled.fetch_add(1, Ordering::SeqCst);
        if self.uncertain {
            Err(rsi_tools_protocol::ToolError::OutcomeUnknown)
        } else {
            ToolResult::new(args, vec![], false).map(Arc::new)
        }
    }
}
fn request(rpc: Arc<dyn ProgramToolDispatcher>) -> Request {
    Request {
        scope: None,
        script: "42".into(),
        maximum_subcalls: 1024,
        definitions: rpc.definitions(),
        rpc,
    }
}

#[tokio::test]
async fn multibyte_script_error_frames_stay_within_the_diagnostic_byte_bound() {
    let request = request(Arc::new(Rpc::default()));
    for message in ["x".repeat(16384), "界".repeat(4096)] {
        let port = frames([json!({"error":message})], false);
        let ProgramError::Failed(diagnostic) =
            exchange(port.clone(), port, &request, &CancellationToken::new())
                .await
                .unwrap_err()
        else {
            panic!("script error");
        };
        assert!(diagnostic.len() <= 4096);
        assert!(message.starts_with(&diagnostic));
        assert!(diagnostic.len() >= 4094);
    }
}

fn unused_spawn() -> Spawn {
    async { panic!("retained spawn must not be replaced with another invocation") }.boxed()
}

#[derive(Debug, Default)]
struct ControlledProcess {
    terminated: CancellationToken,
    settled: CancellationToken,
    port: Arc<Port>,
    panic_termination: AtomicBool,
    fail_settlement: bool,
}
impl rsi_process::ProcessOutput for Port {
    fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        None
    }
    fn read_from(&self, _: u64) -> rsi_process::Result<rsi_process::ProcessRead> {
        match self.capture_failure {
            Some(CaptureFailure::Io) => {
                return Err(rsi_process::ProcessError::Io("stderr read".into()));
            }
            Some(CaptureFailure::Panic) => panic!("stderr capture panic"),
            None => {}
        }
        Ok(rsi_process::ProcessRead {
            bytes: vec![],
            oldest_offset: 0,
            next_offset: 0,
            lossy: false,
            full_output: None,
        })
    }
    fn peek_tail(&self, _: usize) -> rsi_process::Result<rsi_process::ProcessRead> {
        self.read_from(0)
    }
}
#[async_trait]
impl rsi_process::DuplexControl for ControlledProcess {
    fn pid(&self) -> u32 {
        42
    }
    fn stdin(&self) -> Arc<dyn DuplexInput> {
        self.port.clone()
    }
    fn stdout(&self) -> Arc<dyn DuplexOutput> {
        self.port.clone()
    }
    fn stderr(&self) -> Arc<dyn rsi_process::ProcessOutput> {
        self.port.clone()
    }
    fn terminate(&self) {
        self.terminated.cancel();
        assert!(
            !self.panic_termination.swap(false, Ordering::SeqCst),
            "termination panic"
        );
    }
    async fn wait(&self) -> rsi_process::Result<rsi_process::ProcessOutcome> {
        self.settled.cancelled().await;
        Ok(rsi_process::ProcessOutcome {
            exit_code: Some(0),
            signal: None,
        })
    }
    async fn wait_settlement(&self) -> rsi_process::Result<()> {
        self.settled.cancelled().await;
        if self.fail_settlement {
            Err(rsi_process::ProcessError::Io("settlement failed".into()))
        } else {
            Ok(())
        }
    }
}

fn owned_execution(tasks: &tokio_util::task::TaskTracker) -> (ExecutionGuard, OutcomeReceiver) {
    let (control, sender) = Control::channel(CancellationToken::new());
    let receiver = control.outcome.clone();
    let execution = Execution {
        rpc_cancel: control.cancel.child_token(),
        control,
        spawning: None,
        process: None,
        calls: Calls::new(),
        completion: sender,
    };
    (ExecutionGuard::new(execution, tasks.clone()), receiver)
}

fn provisional_output() -> ProgramOutput {
    ProgramOutput {
        value: json!(42),
        bindings: None,
    }
}

#[tokio::test]
async fn settled_result_readers_share_the_same_json() {
    let tasks = tokio_util::task::TaskTracker::new();
    let (mut guard, receiver) = owned_execution(&tasks);
    let mut state = guard.state.take().unwrap();
    let output = ProgramOutput {
        value: json!([{"x": 1}]),
        bindings: None,
    };
    state.settle(Ok(output)).await;
    let first = wait_result(receiver.clone()).await.unwrap();
    let second = wait_result(receiver).await.unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    drop(second);
    drop(state);
    assert_eq!(Arc::try_unwrap(first).unwrap(), json!([{"x":1}]));
}

#[test]
fn reporting_at_the_end_skips_stderr_without_losing_whole_stream_offsets() {
    let (control, completion) = Control::channel(CancellationToken::new());
    completion.send_replace(Some(Outcome {
        result: Ok(Arc::new(json!(42))),
        cancelled: false,
        stderr: Some(rsi_process::ProcessRead {
            bytes: b"tail".to_vec(),
            oldest_offset: 40,
            next_offset: 44,
            lossy: true,
            full_output: None,
        }),
    }));
    assert_eq!(control.stream_end(JobStream::Stdout).unwrap(), 0);
    assert_eq!(control.stream_end(JobStream::Stderr).unwrap(), 44);
    let report = control
        .read(JobStream::Stderr, control.stderr_end())
        .unwrap();
    assert!(report.bytes.is_empty() && !report.lossy);
    assert_eq!((report.oldest_offset, report.next_offset), (40, 44));
    assert_eq!(control.read(JobStream::Stderr, 41).unwrap().bytes, b"ail");
}

#[tokio::test]
async fn losing_the_publisher_settles_both_observers_as_unknown() {
    let (control, completion) = Control::channel(CancellationToken::new());
    drop(completion);
    assert_eq!(
        control.wait().await.unwrap().status,
        JobStatus::OutcomeUnknown
    );
    assert_eq!(
        wait_result(control.outcome.clone()).await,
        Err(ProgramError::OutcomeUnknown)
    );
}

#[tokio::test]
async fn settlement_preserves_execution_failure_and_still_escalates_uncertainty() {
    for panic_termination in [false, true] {
        let tasks = tokio_util::task::TaskTracker::new();
        let (mut guard, receiver) = owned_execution(&tasks);
        let mut state = guard.state.take().unwrap();
        let process = Arc::new(ControlledProcess {
            panic_termination: AtomicBool::new(panic_termination),
            fail_settlement: true,
            ..ControlledProcess::default()
        });
        process.settled.cancel();
        state.process = Some(ManagedDuplexProcess::new(process.clone()));
        let original = ProgramError::Failed("script root cause".into());
        state.settle(Err(original.clone())).await;
        assert_eq!(
            wait_result(receiver).await,
            Err(if panic_termination {
                ProgramError::OutcomeUnknown
            } else {
                original
            })
        );
        assert!(process.terminated.is_cancelled());
    }
}

#[tokio::test]
async fn settlement_distinguishes_diagnostic_errors_from_process_boundary_failure() {
    for (capture_failure, panic_termination, fail_settlement, initial_unknown, expected) in [
        (
            Some(CaptureFailure::Io),
            false,
            false,
            false,
            Ok(Arc::new(json!(42))),
        ),
        (
            Some(CaptureFailure::Panic),
            false,
            false,
            false,
            Err(ProgramError::OutcomeUnknown),
        ),
        (None, true, false, false, Err(ProgramError::OutcomeUnknown)),
        (
            None,
            false,
            true,
            false,
            Err("process I/O failed: settlement failed".into()),
        ),
        (
            Some(CaptureFailure::Io),
            false,
            true,
            true,
            Err(ProgramError::OutcomeUnknown),
        ),
    ] {
        let tasks = tokio_util::task::TaskTracker::new();
        let (mut guard, receiver) = owned_execution(&tasks);
        let mut state = guard.state.take().unwrap();
        let process = Arc::new(ControlledProcess {
            port: Arc::new(Port {
                capture_failure,
                ..Port::default()
            }),
            panic_termination: AtomicBool::new(panic_termination),
            fail_settlement,
            ..ControlledProcess::default()
        });
        process.settled.cancel();
        state.process = Some(ManagedDuplexProcess::new(process.clone()));
        state
            .settle(if initial_unknown {
                Err(ProgramError::OutcomeUnknown)
            } else {
                Ok(provisional_output())
            })
            .await;
        let result = wait_result(receiver).await;
        assert_eq!(result, expected);
        assert!(process.terminated.is_cancelled());
    }
}

#[tokio::test]
async fn repl_bindings_and_value_require_successful_uncancelled_settlement() {
    let stamp = rsi_sandbox::EnforcementStamp {
        requested: rsi_sandbox::SandboxMode::DangerFullAccess,
        backend: rsi_sandbox::SandboxBackend::Unconfined,
        workspace: std::env::temp_dir(),
        extra_workspaces: vec![],
        filesystem: rsi_sandbox::SandboxFileSystem::Unconfined,
        scratch: rsi_sandbox::SandboxScratch::Host,
        network: rsi_sandbox::SandboxNetwork::Host,
    };
    for status in [
        JobStatus::Completed,
        JobStatus::Failed,
        JobStatus::Cancelled,
        JobStatus::OutcomeUnknown,
    ] {
        let tasks = tokio_util::task::TaskTracker::new();
        let (guard, receiver) = owned_execution(&tasks);
        let control = guard.state.as_ref().unwrap().control.clone();
        let process = Arc::new(ControlledProcess {
            port: frames(
                [json!({"result":{"value":42,"bindings":{"answer":42}}})],
                false,
            ),
            fail_settlement: status == JobStatus::Failed,
            ..ControlledProcess::default()
        });
        let scope = Arc::new(rsi_agent_turn_protocol::ProgramScope::default());
        let mut req = request(Arc::new(Rpc::default()));
        req.scope = Some((scope.clone(), stamp.clone()));
        let handle = ManagedDuplexProcess::new(process.clone());
        control.start.cancel();
        let task = tasks.spawn(guard.run(req, async move { Ok(handle) }.boxed()));
        tasks.close();
        process.terminated.cancelled().await;
        assert!(
            scope.take(&stamp).is_none(),
            "published state before reaping"
        );
        if status == JobStatus::Cancelled {
            control.cancel();
        } else if status == JobStatus::OutcomeUnknown {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        }
        process.settled.cancel();
        let result = wait_result(receiver).await;
        tasks.wait().await;
        assert_eq!(control.wait().await.unwrap().status, status);
        if status == JobStatus::Completed {
            assert_eq!(result, Ok(Arc::new(json!(42))));
            assert_eq!(scope.take(&stamp).unwrap().get(), r#"{"answer":42}"#);
        } else {
            assert!(result.is_err());
            assert!(scope.take(&stamp).is_none());
        }
    }
}

#[tokio::test]
async fn abort_during_settlement_keeps_provisional_success_unknown_until_actual_cleanup() {
    let tasks = tokio_util::task::TaskTracker::new();
    let (mut guard, receiver) = owned_execution(&tasks);
    let process = Arc::new(ControlledProcess::default());
    guard.state.as_mut().unwrap().process = Some(ManagedDuplexProcess::new(process.clone()));
    // Begin at the fixture's parsed-result boundary and exercise the production
    // settlement and guard destructor, with process cleanup still pending.
    let task = tasks.spawn(async move {
        guard
            .state
            .as_mut()
            .unwrap()
            .settle(Ok(provisional_output()))
            .await;
        guard.state.take();
    });
    process.terminated.cancelled().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tasks.close();
    assert!(wait_result(receiver.clone()).now_or_never().is_none());
    assert!(tasks.wait().now_or_never().is_none());
    process.settled.cancel();
    assert_eq!(
        wait_result(receiver).await,
        Err(ProgramError::OutcomeUnknown)
    );
    tasks.wait().await;
}

#[tokio::test]
async fn cancellation_at_the_start_latch_drops_the_unpolled_launch() {
    let tasks = tokio_util::task::TaskTracker::new();
    let (owner, receiver) = owned_execution(&tasks);
    let control = owner.state.as_ref().unwrap().control.clone();
    control.cancel.cancel();
    control.start.cancel();
    let rpc = Arc::new(Rpc::default());
    let retained = Arc::downgrade(&rpc);
    owner.run(request(rpc), unused_spawn()).await;
    assert!(retained.upgrade().is_none());
    assert_eq!(control.wait().await.unwrap().status, JobStatus::Cancelled);
    assert_eq!(
        wait_result(receiver).await,
        Err("program cancelled before start".into())
    );
}

#[tokio::test]
async fn abort_before_first_poll_preserves_completion_for_all_observers() {
    let tasks = tokio_util::task::TaskTracker::new();
    let (owner, receiver) = owned_execution(&tasks);
    let task = tasks.spawn(owner.run(request(Arc::new(Rpc::default())), unused_spawn()));
    tasks.close();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let (first, second) = tokio::join!(wait_result(receiver.clone()), wait_result(receiver));
    assert_eq!(first, Err(ProgramError::OutcomeUnknown));
    assert_eq!(second, first);
    tasks.wait().await;
}
#[tokio::test]
async fn abort_mid_drain_preserves_the_original_handler_until_it_finishes() {
    struct HandlerDrop(Arc<AtomicUsize>);
    impl Drop for HandlerDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let tasks = tokio_util::task::TaskTracker::new();
    let (mut guard, receiver) = owned_execution(&tasks);
    let entered = CancellationToken::new();
    let release = CancellationToken::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let process = Arc::new(ControlledProcess::default());
    process.settled.cancel();
    let state = guard.state.as_mut().unwrap();
    state.process = Some(ManagedDuplexProcess::new(process));
    let handler = {
        let entered = entered.clone();
        let release = release.clone();
        let polls = polls.clone();
        let drops = drops.clone();
        async move {
            let _drop = HandlerDrop(drops);
            polls.fetch_add(1, Ordering::SeqCst);
            entered.cancel();
            release.cancelled().await;
            (
                1,
                Ok(Arc::new(
                    ToolResult::new(Value::Null, vec![], false).unwrap(),
                )),
            )
        }
        .boxed()
    };
    state.calls.push(handler);
    let task = tasks.spawn(async move {
        guard
            .state
            .as_mut()
            .unwrap()
            .settle(Ok(provisional_output()))
            .await;
        guard.state.take();
    });
    entered.cancelled().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tasks.close();
    assert!(wait_result(receiver.clone()).now_or_never().is_none());
    assert!(tasks.wait().now_or_never().is_none());
    assert_eq!(
        drops.load(Ordering::SeqCst),
        0,
        "the pending handler is still owned"
    );
    release.cancel();
    assert_eq!(
        wait_result(receiver).await,
        Err(ProgramError::OutcomeUnknown)
    );
    tasks.wait().await;
    assert_eq!(
        polls.load(Ordering::SeqCst),
        1,
        "the handler was not reconstructed"
    );
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn abort_retains_the_pending_spawn_and_rpc_until_actual_settlement() {
    for pending_spawn in [false, true] {
        let tasks = tokio_util::task::TaskTracker::new();
        let (mut owner, receiver) = owned_execution(&tasks);
        let process = Arc::new(ControlledProcess::default());
        let release = CancellationToken::new();
        let spawn_polls = Arc::new(AtomicUsize::new(0));
        if pending_spawn {
            let control = process.clone();
            let release = release.clone();
            let polls = spawn_polls.clone();
            let spawning = async move {
                polls.fetch_add(1, Ordering::SeqCst);
                release.cancelled().await;
                Ok(ManagedDuplexProcess::new(control))
            }
            .boxed();
            owner.state.as_mut().unwrap().spawning = Some(spawning);
            // Poll once without consuming the retained single-use future.
            assert!(
                owner
                    .state
                    .as_mut()
                    .unwrap()
                    .spawning
                    .as_mut()
                    .unwrap()
                    .now_or_never()
                    .is_none()
            );
        } else {
            owner.state.as_mut().unwrap().process =
                Some(ManagedDuplexProcess::new(process.clone()));
            let release = release.clone();
            owner.state.as_mut().unwrap().calls.push(
                async move {
                    release.cancelled().await;
                    (1, Err("released RPC".into()))
                }
                .boxed(),
            );
        }
        let task = tasks.spawn(owner.run(request(Arc::new(Rpc::default())), unused_spawn()));
        tasks.close();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        if pending_spawn {
            assert!(wait_result(receiver.clone()).now_or_never().is_none());
            release.cancel();
        }
        process.terminated.cancelled().await;
        assert!(wait_result(receiver.clone()).now_or_never().is_none());
        assert!(
            tasks.wait().now_or_never().is_none(),
            "cleanup retains its tracker token"
        );
        release.cancel();
        process.settled.cancel();
        assert_eq!(
            wait_result(receiver).await,
            Err(ProgramError::OutcomeUnknown)
        );
        tasks.wait().await;
        assert_eq!(
            spawn_polls.load(Ordering::SeqCst),
            usize::from(pending_spawn)
        );
    }
}
#[tokio::test]
async fn small_frame_is_one_write_and_short_writes_fill_across_the_prefix() {
    let port = Port::default();
    let mut buffer = Vec::with_capacity(128);
    let allocation = buffer.as_ptr();
    encode_frame(&mut buffer, &0).unwrap();
    write_encoded(&port, &mut buffer, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(port.writes.load(Ordering::Relaxed), 1);
    assert_eq!(&*port.written.lock().unwrap(), b"\0\0\0\x010");
    encode_frame(&mut buffer, &"12界").unwrap();
    assert_eq!(buffer.as_ptr(), allocation);
    write_encoded(&port, &mut buffer, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(port.writes.load(Ordering::Relaxed), 3);
    assert_eq!(
        &port.written.lock().unwrap()[5..],
        "\0\0\0\x07\x2212界\x22".as_bytes()
    );
}

#[test]
fn worker_frames_require_one_known_variant_and_valid_json() {
    for body in [
        r#"{"result":{"value":1,"bindings":{"a":}}}"#,
        r#"{"result":{"value":1},"error":"late"}"#,
        r#"{"result":{"value":1,"other":0}}"#,
        r#"{"call":{"id":1,"arguments":{},"method":"x","other":0}}"#,
    ] {
        assert!(serde_json::from_str::<Frame>(body).is_err(), "{body}");
    }
}

fn written_frames(mut bytes: &[u8]) -> Vec<Value> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        let (body, rest) = bytes[4..].split_at(len);
        out.push(serde_json::from_slice(body).unwrap());
        bytes = rest;
    }
    out
}

#[tokio::test]
async fn partial_reply_does_not_stop_reading_a_synchronous_burst() {
    #[derive(Debug, Default)]
    struct Writer {
        writes: AtomicUsize,
        resume: CancellationToken,
        bytes: Mutex<Vec<u8>>,
    }
    #[async_trait]
    impl DuplexInput for Writer {
        async fn write(&self, bytes: &[u8]) -> rsi_process::Result<usize> {
            let count = match self.writes.fetch_add(1, Ordering::Relaxed) {
                1 => 2, // The first reply stops inside its length prefix.
                2 => {
                    self.resume.cancelled().await;
                    bytes.len()
                }
                _ => bytes.len(),
            };
            self.bytes
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            Ok(count)
        }
        async fn close(&self) -> rsi_process::Result<()> {
            Ok(())
        }
    }
    let rpc = Arc::new(Rpc::default());
    let req = request(rpc.clone());
    let input = Arc::new(Writer::default());
    let output = frames(
        (1..=10).map(|id| json!({"call":{"id":id,"method":"echo","arguments":id}})),
        true,
    );
    let cancel = CancellationToken::new();
    let exchange = exchange(input.clone(), output.clone(), &req, &cancel);
    tokio::pin!(exchange);
    assert!(exchange.as_mut().now_or_never().is_none());
    assert_eq!(input.writes.load(Ordering::Relaxed), 3);
    assert!(
        output.incoming.lock().unwrap().is_empty(),
        "worker cannot read until its request burst drains"
    );
    input.resume.cancel();
    assert!(exchange.as_mut().now_or_never().is_none());
    assert_eq!(rpc.settled.load(Ordering::Relaxed), 10);
    cancel.cancel();
    assert!(
        exchange
            .await
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    let frames = written_frames(&input.bytes.lock().unwrap());
    assert!(frames[0].get("start").is_some());
    let mut ids = frames[1..]
        .iter()
        .map(|frame| {
            let reply = &frame["reply"];
            assert_eq!(reply["id"], reply["value"]["value"]);
            reply["id"].as_u64().unwrap()
        })
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, (1..=10).collect::<Vec<_>>());
}

#[tokio::test]
async fn rpc_ids_increase_even_after_the_first_reply_is_written() {
    let call = json!({"call":{"id":1,"method":"echo","arguments":null}});
    let port = frames([call.clone(), call], false);
    let rpc = Arc::new(Rpc::default());
    let result = exchange(
        port.clone(),
        port.clone(),
        &request(rpc.clone()),
        &CancellationToken::new(),
    )
    .await;
    assert!(result.unwrap_err().to_string().contains("RPC admission"));
    assert_eq!(rpc.settled.load(Ordering::SeqCst), 1);
    let bytes = port.written.lock().unwrap();
    let start = 4 + u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    let reply: Value = serde_json::from_slice(&bytes[start + 4..]).unwrap();
    assert_eq!(
        reply,
        json!({"reply":{"id":1, "value":{"value":null,"content":[],"is_error":false,"enforcement":[]}}})
    );
}

#[tokio::test]
async fn oversized_prefix_is_rejected_before_body_read_and_oversized_write_emits_nothing() {
    for size in [0, MAXIMUM_FRAME + 1] {
        let port = Arc::new(Port::default());
        port.incoming
            .lock()
            .unwrap()
            .extend(u32::try_from(size).unwrap().to_be_bytes());
        port.incoming.lock().unwrap().extend(b"body");
        assert!(
            read_frame(port.as_ref())
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("1 MiB")
        );
        assert_eq!(port.read_bytes.load(Ordering::SeqCst), 4);
    }
    let port = Port::default();
    let maximum = Value::String("x".repeat(MAXIMUM_FRAME - 2));
    let mut buffer = Vec::new();
    encode_frame(&mut buffer, &maximum).unwrap();
    write_encoded(&port, &mut buffer, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(port.written.lock().unwrap().len(), MAXIMUM_FRAME + 4);
    port.written.lock().unwrap().clear();
    encode_frame(&mut buffer, &Value::String("x".repeat(MAXIMUM_FRAME - 1))).unwrap();
    assert!(
        write_encoded(&port, &mut buffer, &CancellationToken::new())
            .await
            .is_err()
    );
    assert!(port.written.lock().unwrap().is_empty());
}
#[tokio::test]
async fn fragmented_duplex_preserves_reply_and_exact_result_bound() {
    for extra in [0, 1] {
        let rpc = Arc::new(Rpc::default());
        let mut req = request(rpc.clone());
        req.script = "return {text: '中\\n\\\"'};".into();
        req.definitions =
            Arc::new([
                ToolDefinition::new("echo", "Private schema", json!({"text":"中\n\""})).unwrap(),
            ]);
        let value =
            Value::String("中".repeat((MAXIMUM_RESULT - 2) / 3) + "xx" + &"x".repeat(extra));
        assert_eq!(
            serde_json::to_vec(&value).unwrap().len(),
            MAXIMUM_RESULT + extra
        );
        let port = frames(
            [
                json!({"call":{"id":1,"method":"echo","arguments":{"text":"中\n\""}}}),
                json!({"result":{"value":value}}),
            ],
            false,
        );
        let result = exchange(port.clone(), port.clone(), &req, &CancellationToken::new()).await;
        if extra == 0 {
            assert_eq!(result.unwrap(), value);
        } else {
            assert!(result.unwrap_err().to_string().contains("256 KiB"));
        }
        assert_eq!(rpc.settled.load(Ordering::SeqCst), 1);
        let bytes = port.written.lock().unwrap();
        let output = written_frames(&bytes);
        assert_eq!(output.len(), 2);
        assert_eq!(
            output[0],
            json!({
                "start":{"script":req.script, "definitions":["echo"],
                "maximum_calls":MAXIMUM_PROGRAM_OUTSTANDING_CALLS}
            })
        );
        assert_eq!(
            output[1],
            json!({"reply":{"id":1,"value":{"value":{"text":"中\n\""},"content":[],"is_error":false,"enforcement":[]}}})
        );
    }
}
#[tokio::test]
async fn one_minute_allowance_rejects_the_next_call_before_dispatch() {
    let rpc = Arc::new(Rpc::default());
    let req = request(rpc.clone());
    let port = frames(
        (1..=1025).map(|id| json!({"call":{"id":id,"method":"echo","arguments":null}})),
        true,
    );
    let result = exchange(port.clone(), port, &req, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(result.to_string().contains("allowance exhausted"));
    assert_eq!(rpc.settled.load(Ordering::SeqCst), 1024);
}

#[tokio::test]
async fn excessive_rpc_admission_cancels_and_joins_all_ten_handlers() {
    let rpc = Arc::new(Rpc {
        blocked: true,
        ..Rpc::default()
    });
    let req = request(rpc.clone());
    let port = frames(
        (1..=MAXIMUM_PROGRAM_OUTSTANDING_CALLS + 1)
            .map(|id| json!({"call":{"id":id,"method":"echo","arguments":null}})),
        true,
    );
    let result = exchange(port.clone(), port, &req, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(result.to_string().contains("excessive"));
    assert_eq!(
        rpc.entered.load(Ordering::SeqCst),
        MAXIMUM_PROGRAM_OUTSTANDING_CALLS
    );
    assert_eq!(
        rpc.settled.load(Ordering::SeqCst),
        MAXIMUM_PROGRAM_OUTSTANDING_CALLS
    );
}
#[tokio::test]
async fn cancellation_joins_admitted_rpc_before_returning() {
    let rpc = Arc::new(Rpc {
        blocked: true,
        ..Rpc::default()
    });
    let req = request(rpc.clone());
    let port = frames(
        [json!({"call":{"id":1,"method":"echo","arguments":null}})],
        true,
    );
    let cancel = CancellationToken::new();
    let exchange = exchange(port.clone(), port, &req, &cancel);
    tokio::pin!(exchange);
    tokio::select! { result = &mut exchange => panic!("unexpected settlement {result:?}"), () = rpc.notified.notified() => {} }
    cancel.cancel();
    assert!(
        exchange
            .await
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    assert_eq!(rpc.settled.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn uncertain_rpc_never_replies_to_script_and_survives_cancellation_drain() {
    for cancelled in [false, true] {
        let rpc = Arc::new(Rpc {
            blocked: cancelled,
            uncertain: true,
            ..Rpc::default()
        });
        let req = request(rpc.clone());
        let port = frames(
            [json!({"call":{"id":1,"method":"effect","arguments":null}})],
            true,
        );
        let cancel = CancellationToken::new();
        let exchange = exchange(port.clone(), port.clone(), &req, &cancel);
        tokio::pin!(exchange);
        if cancelled {
            tokio::select! { result = &mut exchange => panic!("unexpected settlement {result:?}"), () = rpc.notified.notified() => {} }
            cancel.cancel();
        }
        assert_eq!(exchange.await.unwrap_err(), ProgramError::OutcomeUnknown);
        assert_eq!(rpc.settled.load(Ordering::SeqCst), 1);
        let written = port.written.lock().unwrap();
        let first = u32::from_be_bytes(written[..4].try_into().unwrap()) as usize;
        assert_eq!(
            written.len(),
            first + 4,
            "only the start frame may reach JavaScript"
        );
    }
}
