use async_trait::async_trait;
use rsi_jobs::{
    JobControl, JobOutputRead, JobProducer, JobProducerRegistration, JobRequest, JobScopeId,
    JobStatus, JobStream, JobSubmission, JobTerminal, Jobs, JobsContract, JobsError, Result,
};
use rsi_jobs_local::JobsLocalFactory;
use rsi_meta::{FiberHandle, ResolvedFactory, Runtime, UpdateMode};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug)]
enum TestSettlement {
    Immediate(JobStatus),
    OnRelease,
    OnCancel,
    IgnoreCancelUntilRelease,
    ErrorWithNul,
    UnknownAfterCancel,
}

#[derive(Debug)]
struct TestControl {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    settlement: TestSettlement,
    cancelled: CancellationToken,
    release: CancellationToken,
    cancel_count: AtomicUsize,
    wait_count: AtomicUsize,
    start_task: std::sync::OnceLock<tokio::task::Id>,
    wait_task: std::sync::OnceLock<tokio::task::Id>,
    read_count: [AtomicUsize; 2],
    peek_gate: Option<Arc<(Notify, Mutex<bool>, Condvar)>>,
}

impl TestControl {
    fn new(settlement: TestSettlement, stdout: &[u8], stderr: &[u8]) -> Arc<Self> {
        Arc::new(Self {
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
            settlement,
            cancelled: CancellationToken::new(),
            release: CancellationToken::new(),
            cancel_count: AtomicUsize::new(0),
            wait_count: AtomicUsize::new(0),
            start_task: std::sync::OnceLock::new(),
            wait_task: std::sync::OnceLock::new(),
            read_count: [AtomicUsize::new(0), AtomicUsize::new(0)],
            peek_gate: None,
        })
    }

    fn terminal(status: JobStatus) -> JobTerminal {
        JobTerminal {
            status,
            exit_code: (status == JobStatus::Completed).then_some(0),
            signal: (status == JobStatus::Cancelled).then_some(15),
            message: (status == JobStatus::Failed).then(|| "producer failed".into()),
        }
    }
}

#[async_trait]
impl JobControl for TestControl {
    fn peek(&self, stream: JobStream, maximum: usize) -> Result<Option<JobOutputRead>> {
        if let Some(gate) = &self.peek_gate {
            gate.0.notify_one();
            let mut released = gate.1.lock().unwrap();
            while !*released {
                released = gate.2.wait(released).unwrap();
            }
        }
        let bytes = match stream {
            JobStream::Stdout => &self.stdout,
            JobStream::Stderr => &self.stderr,
        };
        let start = bytes.len().saturating_sub(maximum);
        Ok(Some(JobOutputRead {
            bytes: bytes[start..].to_vec(),
            oldest_offset: start as u64,
            next_offset: bytes.len() as u64,
            lossy: start > 0,
            full_output: None,
        }))
    }
    fn read(&self, stream: JobStream, offset: u64) -> Result<JobOutputRead> {
        self.read_count[usize::from(stream == JobStream::Stderr)].fetch_add(1, Ordering::Relaxed);
        let bytes = match stream {
            JobStream::Stdout => &self.stdout,
            JobStream::Stderr => &self.stderr,
        };
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(JobOutputRead {
            full_output: None,
            bytes: bytes[start..].to_vec(),
            oldest_offset: 0,
            next_offset: bytes.len() as u64,
            lossy: false,
        })
    }

    fn cancel(&self) {
        self.cancel_count.fetch_add(1, Ordering::AcqRel);
        self.cancelled.cancel();
    }

    async fn wait(&self) -> Result<JobTerminal> {
        self.wait_task.get_or_init(tokio::task::id);
        self.wait_count.fetch_add(1, Ordering::AcqRel);
        match self.settlement {
            TestSettlement::Immediate(status) => Ok(Self::terminal(status)),
            TestSettlement::OnRelease => {
                self.release.cancelled().await;
                Ok(Self::terminal(JobStatus::Completed))
            }
            TestSettlement::OnCancel => {
                self.cancelled.cancelled().await;
                Ok(Self::terminal(JobStatus::Cancelled))
            }
            TestSettlement::IgnoreCancelUntilRelease => {
                self.release.cancelled().await;
                Ok(Self::terminal(JobStatus::Cancelled))
            }
            TestSettlement::UnknownAfterCancel => {
                self.cancelled.cancelled().await;
                Err(JobsError::OutcomeUnknown)
            }
            TestSettlement::ErrorWithNul => Err(JobsError::Execution("producer\0failure".into())),
        }
    }
}

#[derive(Debug)]
struct RacingReadControl {
    stdout_reads: AtomicUsize,
    release: CancellationToken,
    settled: Mutex<bool>,
    settled_changed: Condvar,
}

impl RacingReadControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stdout_reads: AtomicUsize::new(0),
            release: CancellationToken::new(),
            settled: Mutex::new(false),
            settled_changed: Condvar::new(),
        })
    }
}

#[async_trait]
impl JobControl for RacingReadControl {
    fn read(&self, stream: JobStream, offset: u64) -> Result<JobOutputRead> {
        let bytes = match stream {
            JobStream::Stdout if self.stdout_reads.fetch_add(1, Ordering::AcqRel) == 0 => {
                self.release.cancel();
                b"before".as_slice()
            }
            JobStream::Stdout => b"before-after".as_slice(),
            JobStream::Stderr => {
                let mut settled = self.settled.lock().unwrap();
                while !*settled {
                    settled = self.settled_changed.wait(settled).unwrap();
                }
                b"".as_slice()
            }
        };
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(JobOutputRead {
            full_output: None,
            bytes: bytes[start..].to_vec(),
            oldest_offset: 0,
            next_offset: bytes.len() as u64,
            lossy: false,
        })
    }

    fn cancel(&self) {
        self.release.cancel();
    }

    async fn wait(&self) -> Result<JobTerminal> {
        self.release.cancelled().await;
        *self.settled.lock().unwrap() = true;
        self.settled_changed.notify_all();
        Ok(TestControl::terminal(JobStatus::Completed))
    }
}

#[derive(Debug)]
struct GatedReadControl {
    stdout_reads: AtomicUsize,
    read_state: Mutex<(bool, bool)>,
    read_changed: Condvar,
    settlement: CancellationToken,
}

impl GatedReadControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stdout_reads: AtomicUsize::new(0),
            read_state: Mutex::new((false, false)),
            read_changed: Condvar::new(),
            settlement: CancellationToken::new(),
        })
    }

    fn wait_until_reading(&self) {
        let mut state = self.read_state.lock().unwrap();
        while !state.0 {
            state = self.read_changed.wait(state).unwrap();
        }
    }

    fn release_read(&self) {
        self.read_state.lock().unwrap().1 = true;
        self.read_changed.notify_all();
    }
}

#[async_trait]
impl JobControl for GatedReadControl {
    fn stream_end(&self, stream: JobStream) -> Result<u64> {
        Ok(if stream == JobStream::Stdout { 6 } else { 0 })
    }
    fn read(&self, stream: JobStream, offset: u64) -> Result<JobOutputRead> {
        let bytes = if stream == JobStream::Stdout
            && self.stdout_reads.fetch_add(1, Ordering::AcqRel) == 0
        {
            let mut state = self.read_state.lock().unwrap();
            state.0 = true;
            self.read_changed.notify_all();
            while !state.1 {
                state = self.read_changed.wait(state).unwrap();
            }
            b"stable".as_slice()
        } else if stream == JobStream::Stdout {
            b"stable".as_slice()
        } else {
            b"".as_slice()
        };
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(JobOutputRead {
            full_output: None,
            bytes: bytes[start..].to_vec(),
            oldest_offset: 0,
            next_offset: bytes.len() as u64,
            lossy: false,
        })
    }

    fn cancel(&self) {
        self.settlement.cancel();
    }

    async fn wait(&self) -> Result<JobTerminal> {
        self.settlement.cancelled().await;
        Ok(TestControl::terminal(JobStatus::Completed))
    }
}

#[derive(Debug)]
struct PanickingCallbackControl {
    panic_read: bool,
    panic_cancel: bool,
    release: CancellationToken,
}

#[async_trait]
impl JobControl for PanickingCallbackControl {
    fn read(&self, _stream: JobStream, _offset: u64) -> Result<JobOutputRead> {
        assert!(!self.panic_read, "injected read panic");
        Ok(JobOutputRead {
            full_output: None,
            bytes: Vec::new(),
            oldest_offset: 0,
            next_offset: 0,
            lossy: false,
        })
    }

    fn cancel(&self) {
        assert!(!self.panic_cancel, "injected cancel panic");
        self.release.cancel();
    }

    async fn wait(&self) -> Result<JobTerminal> {
        self.release.cancelled().await;
        Ok(TestControl::terminal(JobStatus::Completed))
    }
}

#[derive(Clone, Debug)]
struct TestRequest(Arc<TestControl>);

#[derive(Debug, Default)]
struct TestProducer {
    starts: AtomicUsize,
}

#[async_trait::async_trait]

impl JobProducer for TestProducer {
    async fn start(&self, request: &JobRequest) -> Result<Arc<dyn JobControl>> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        if let Some(request) = request.downcast_ref::<TestRequest>() {
            return Ok(request.0.clone());
        }
        request
            .downcast_ref::<Arc<dyn JobControl>>()
            .cloned()
            .ok_or_else(|| {
                JobsError::InvalidInput("test producer received the wrong request type".into())
            })
    }
}

#[derive(Debug)]
struct FailingProducer;

#[async_trait::async_trait]

impl JobProducer for FailingProducer {
    async fn start(&self, _request: &JobRequest) -> Result<Arc<dyn JobControl>> {
        Err(JobsError::Execution("start rejected".into()))
    }
}

async fn activated(config: Value) -> (Runtime, FiberHandle, Arc<dyn Jobs>) {
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.jobs.local",
                "test",
                UpdateMode::Replayable,
                Arc::new(JobsLocalFactory),
            ),
            config,
        )
        .await
        .unwrap();
    let jobs = runtime.root().lookup_local::<JobsContract>().unwrap();
    (runtime, fiber, jobs)
}

fn scope(name: &str) -> JobScopeId {
    JobScopeId::new("test", [name]).unwrap()
}

fn registration(name: &str, producer: Arc<dyn JobProducer>) -> JobProducerRegistration {
    JobProducerRegistration {
        name: name.into(),
        producer,
    }
}

fn submission(producer: &str, name: &str, control: Arc<TestControl>) -> JobSubmission {
    JobSubmission {
        name: name.into(),
        producer: producer.into(),
        origin: None,
        request: JobRequest::new(TestRequest(control)),
        reporting: rsi_jobs::JobReporting::Required,
    }
}

async fn wait_terminal(jobs: &Arc<dyn Jobs>, authority: &rsi_jobs::JobScopeAuthority, id: &str) {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if jobs.get(authority, id).unwrap().status.is_terminal() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[derive(Debug)]
struct Notices(tokio::sync::mpsc::UnboundedSender<rsi_jobs::JobSummary>);

#[async_trait]
impl rsi_jobs::JobCompletion for Notices {
    async fn settled(
        &self,
        job: rsi_jobs::JobSummary,
        _: u64,
        _: &dyn Jobs,
        _: &rsi_jobs::JobScopeAuthority,
    ) -> bool {
        self.0.send(job).unwrap();
        true
    }
}

fn attached(turn: &rsi_jobs::JobScopeAuthority) -> rsi_jobs::JobReporting {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    rsi_jobs::JobReporting::Notify {
        foreground: Some(turn.clone()),
        description: None,
        completion: Arc::new(Notices(tx)),
    }
}

#[tokio::test]
async fn only_uncollected_session_jobs_deliver_one_settlement() {
    let (_runtime, _fiber, jobs) = activated(json!({})).await;
    let _producer = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    for mode in [
        "unattended",
        "abandoned-wait",
        "collected",
        "model-kill",
        "teardown",
    ] {
        let authority = jobs.acquire_scope(scope(mode)).unwrap();
        let (tx, mut notices) = tokio::sync::mpsc::unbounded_channel();
        let control = TestControl::new(
            if matches!(mode, "model-kill" | "teardown") {
                TestSettlement::OnCancel
            } else {
                TestSettlement::OnRelease
            },
            b"output",
            b"",
        );
        let mut input = submission("test", "controlled job", control.clone());
        input.reporting = rsi_jobs::JobReporting::Notify {
            completion: Arc::new(Notices(tx)),
            foreground: None,
            description: None,
        };
        let id = jobs.submit(&authority, input).await.unwrap();
        match mode {
            "unattended" => control.release.cancel(),
            "model-kill" => assert!(jobs.kill(&authority, &id).await.unwrap().job.reported),
            "teardown" => {
                jobs.finalize_scope(&authority).await.unwrap();
            }
            _ => {
                let mut wait = Box::pin(jobs.wait(&authority, &id, 0, 0));
                tokio::select! {
                    biased;
                    _ = &mut wait => panic!("job completed before release"),
                    () = tokio::task::yield_now() => {}
                }
                if mode == "abandoned-wait" {
                    drop(wait);
                    control.release.cancel();
                } else {
                    control.release.cancel();
                    assert_eq!(wait.await.unwrap().stdout.bytes, b"output");
                }
            }
        }
        let drain = async {
            if matches!(mode, "unattended" | "abandoned-wait") {
                assert_eq!(notices.recv().await.unwrap().id, id);
            }
            assert!(notices.recv().await.is_none(), "{mode}");
        };
        tokio::time::timeout(Duration::from_secs(5), drain)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn closing_roster_does_not_cancel_and_human_stop_keeps_output_and_notice() {
    let (_runtime, _fiber, jobs) = activated(json!({})).await;
    let _producer = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let scope = jobs.acquire_scope(scope("panel")).unwrap();
    let changed = scope.roster_changed();
    let control = TestControl::new(TestSettlement::IgnoreCancelUntilRelease, b"unfinished", b"");
    let (tx, mut notices) = tokio::sync::mpsc::unbounded_channel();
    let mut input = submission("test", "sample", control.clone());
    input.origin = Some("effect-panel".into());
    input.reporting = rsi_jobs::JobReporting::Notify {
        completion: Arc::new(Notices(tx)),
        foreground: None,
        description: None,
    };
    let id = jobs.submit(&scope, input).await.unwrap();
    changed.await;
    assert_eq!(jobs.roster(&scope).unwrap()[0].status, JobStatus::Running);
    drop(scope.roster_changed());
    assert!(!control.cancelled.is_cancelled());
    assert!(matches!(
        jobs.request_stop(&scope, &id, "other"),
        Err(JobsError::UnknownJob(_))
    ));
    let reopened = scope.roster_changed();
    jobs.request_stop(&scope, &id, "effect-panel").unwrap();
    jobs.request_stop(&scope, &id, "effect-panel").unwrap();
    reopened.await;
    assert_eq!(jobs.roster(&scope).unwrap()[0].status, JobStatus::Stopping);
    assert_eq!(control.cancel_count.load(Ordering::Acquire), 1);
    control.release.cancel();
    let notice = tokio::time::timeout(Duration::from_secs(5), notices.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.status, JobStatus::Cancelled);
    let row = jobs.roster(&scope).unwrap().pop().unwrap();
    assert!(row.finished_ms.unwrap() >= row.started_ms);
    assert!(row.output_retained);
    let output = jobs
        .peek(&scope, &id, "effect-panel", [16, 16])
        .unwrap()
        .unwrap();
    assert_eq!(output.stdout.bytes, b"unfinished");
    assert!(!output.job.reported);
    let collected = jobs.read(&scope, &id, 0, 0).unwrap();
    assert!(collected.job.reported);
    assert!(!collected.job.requires_report);
    assert!(!collected.job.output_retained);
    let panel = jobs
        .peek(&scope, &id, "effect-panel", [3, 1])
        .unwrap()
        .unwrap();
    assert_eq!(panel.stdout.bytes, b"hed");
    assert_eq!(panel.stdout.oldest_offset, 7);
    assert!(panel.stdout.lossy);
    assert!(jobs.roster(&scope).unwrap()[0].output_retained);
    assert!(
        jobs.read(&scope, &id, 0, 0)
            .unwrap()
            .stdout
            .bytes
            .is_empty()
    );
}

#[tokio::test]
async fn empty_scope_finalizes_on_its_first_poll() {
    use futures_util::FutureExt as _;
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let authority = jobs.acquire_scope(scope("idle")).unwrap();
    let summary = jobs
        .finalize_scope(&authority)
        .now_or_never()
        .expect("idle scope scheduled a reaper")
        .unwrap();
    assert!(summary.unreported.is_empty());
    assert!(!authority.is_active());
    let replacement = jobs.acquire_scope(scope("idle")).unwrap();
    assert!(!replacement.same_generation(&authority));
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn terminal_peek_preserves_unreported_finalization_and_original_scope_generation() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("peek")).unwrap();
    let control = TestControl::new(
        TestSettlement::Immediate(JobStatus::Completed),
        b"first and final",
        b"warning",
    );
    let mut input = submission("test", "preview", control.clone());
    input.origin = Some("effect".into());
    let id = jobs.submit(&authority, input).await.unwrap();
    wait_terminal(&jobs, &authority, &id).await;
    let original = jobs.get(&authority, &id).unwrap();
    let waits = control.wait_count.load(Ordering::Acquire);
    for _ in 0..20 {
        let page = jobs
            .peek(&authority, &id, "effect", [5, 3])
            .unwrap()
            .unwrap();
        assert_eq!(page.job, original);
        assert_eq!(page.stdout.bytes, b"final");
        assert_eq!(page.stderr.bytes, b"ing");
        assert_eq!(page.stdout.oldest_offset, 10);
        assert!(!page.job.reported);
    }
    assert_eq!(control.wait_count.load(Ordering::Acquire), waits);
    let before_finalize = control
        .read_count
        .each_ref()
        .map(|n| n.load(Ordering::Relaxed));
    assert_eq!(control.cancel_count.load(Ordering::Acquire), 0);
    assert_eq!(
        jobs.finalize_scope(&authority)
            .await
            .unwrap()
            .unreported
            .len(),
        1
    );
    assert_eq!(
        control
            .read_count
            .each_ref()
            .map(|n| n.load(Ordering::Relaxed)),
        before_finalize,
        "finalization re-read terminal streams"
    );
    let replacement = jobs.acquire_scope(scope("peek")).unwrap();
    assert!(!replacement.same_generation(&authority));
    assert!(matches!(
        jobs.peek(&authority, &id, "effect", [5, 3]),
        Err(JobsError::ScopeClosed)
    ));
    assert!(matches!(
        jobs.peek(&replacement, &id, "effect", [5, 3]),
        Err(JobsError::UnknownJob(_))
    ));
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn panel_preview_finishes_from_retained_tail_when_model_collects_concurrently() {
    let (_runtime, _fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("concurrent-panel")).unwrap();
    let gate = Arc::new((Notify::new(), Mutex::new(false), Condvar::new()));
    let mut control = TestControl::new(
        TestSettlement::Immediate(JobStatus::Completed),
        b"result",
        b"",
    );
    Arc::get_mut(&mut control).unwrap().peek_gate = Some(gate.clone());
    let mut input = submission("test", "preview", control);
    let (tx, _notices) = tokio::sync::mpsc::unbounded_channel();
    input.reporting = rsi_jobs::JobReporting::Notify {
        completion: Arc::new(Notices(tx)),
        foreground: None,
        description: None,
    };
    input.origin = Some("effect".into());
    let id = jobs.submit(&authority, input).await.unwrap();
    wait_terminal(&jobs, &authority, &id).await;
    let preview = tokio::task::spawn_blocking({
        let (jobs, authority, id) = (jobs.clone(), authority.clone(), id.clone());
        move || jobs.peek(&authority, &id, "effect", [3, 1])
    });
    gate.0.notified().await;
    let collected = jobs.read(&authority, &id, 0, 0);
    *gate.1.lock().unwrap() = true;
    gate.2.notify_all();
    assert!(collected.unwrap().job.reported);
    let panel = preview.await.unwrap().unwrap().unwrap();
    assert_eq!(panel.stdout.bytes, b"ult");
    assert_eq!(panel.stdout.oldest_offset, 3);
    assert_eq!(panel.job.status, JobStatus::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_preview_does_not_block_registry_and_rechecks_revoked_scope() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("blocked-preview")).unwrap();
    let gate = Arc::new((Notify::new(), Mutex::new(false), Condvar::new()));
    let mut control = TestControl::new(
        TestSettlement::Immediate(JobStatus::Completed),
        b"output",
        b"",
    );
    Arc::get_mut(&mut control).unwrap().peek_gate = Some(gate.clone());
    let mut input = submission("test", "preview", control);
    input.origin = Some("effect".into());
    let id = jobs.submit(&authority, input).await.unwrap();
    wait_terminal(&jobs, &authority, &id).await;
    let sampling = tokio::task::spawn_blocking({
        let jobs = jobs.clone();
        let authority = authority.clone();
        move || jobs.peek(&authority, &id, "effect", [32, 32])
    });
    tokio::time::timeout(Duration::from_secs(2), gate.0.notified())
        .await
        .unwrap();
    let reading = tokio::task::spawn_blocking({
        let jobs = jobs.clone();
        let authority = authority.clone();
        move || jobs.list(&authority)
    });
    let mut reading = Box::pin(reading);
    let independent = tokio::time::timeout(Duration::from_millis(500), &mut reading).await;
    if independent.is_ok() {
        jobs.finalize_scope(&authority).await.unwrap();
    }
    *gate.1.lock().unwrap() = true;
    gate.2.notify_all();
    let sampled = sampling.await.unwrap();
    if independent.is_err() {
        reading.await.unwrap().unwrap();
    }
    assert!(
        independent.is_ok(),
        "a pending producer preview held the Jobs registry lock"
    );
    assert!(matches!(sampled, Err(JobsError::ScopeClosed)));
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn producer_wait_error_is_projected_to_a_valid_failed_terminal() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("invalid-error-text")).unwrap();
    let id = jobs
        .submit(
            &authority,
            submission(
                "test",
                "invalid-error-text",
                TestControl::new(TestSettlement::ErrorWithNul, b"", b""),
            ),
        )
        .await
        .unwrap();
    wait_terminal(&jobs, &authority, &id).await;

    let terminal = jobs
        .get(&authority, &id)
        .unwrap()
        .terminal
        .expect("failed work has terminal evidence");
    assert_eq!(terminal.status, JobStatus::Failed);
    terminal.validate().unwrap();
    assert!(!terminal.message.unwrap().contains('\0'));

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn admission_preflights_authority_producer_and_capacity_before_id_publication() {
    let (runtime, fiber, jobs) = activated(json!({"maximum_active_jobs_per_scope":1})).await;
    let producer = Arc::new(TestProducer::default());
    let _lease = jobs
        .register_producer(registration("test", producer.clone()))
        .unwrap();
    let _failing = jobs
        .register_producer(registration("fail", Arc::new(FailingProducer)))
        .unwrap();
    assert!(matches!(
        jobs.register_producer(registration("test", producer.clone())),
        Err(JobsError::DuplicateProducer(name)) if name == "test"
    ));

    let authority = jobs.acquire_scope(scope("a")).unwrap();
    let waiting = TestControl::new(TestSettlement::OnRelease, b"first", b"");
    assert!(matches!(
        jobs.submit(
            &authority,
            submission(
                "missing",
                "unknown",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        ).await,
        Err(JobsError::UnknownProducer(name)) if name == "missing"
    ));
    assert!(matches!(
        jobs.submit(
            &authority,
            submission(
                "fail",
                "failed-start",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        ).await,
        Err(JobsError::Execution(message)) if message == "start rejected"
    ));
    let first = jobs
        .submit(&authority, submission("test", "first", waiting.clone()))
        .await
        .unwrap();
    assert_eq!(first, "job-1");
    assert!(matches!(
        jobs.submit(
            &authority,
            submission(
                "test",
                "over-capacity",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        )
        .await,
        Err(JobsError::Capacity)
    ));
    assert_eq!(producer.starts.load(Ordering::Acquire), 1);
    waiting.release.cancel();
    wait_terminal(&jobs, &authority, &first).await;

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn shutdown_closes_all_admission_before_waiting_for_active_work() {
    use futures_util::FutureExt;

    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let producer = Arc::new(TestProducer::default());
    let _lease = jobs
        .register_producer(registration("test", producer.clone()))
        .unwrap();
    let authority = jobs.acquire_scope(scope("busy")).unwrap();
    let waiting = TestControl::new(TestSettlement::IgnoreCancelUntilRelease, b"", b"");
    jobs.submit(&authority, submission("test", "busy", waiting.clone()))
        .await
        .unwrap();

    let shutdown = jobs.cancel_all();
    tokio::pin!(shutdown);
    assert!(shutdown.as_mut().now_or_never().is_none());
    assert!(!authority.is_active());
    assert!(jobs.find_scope(authority.id()).is_none());
    assert!(matches!(
        jobs.acquire_scope(scope("busy")),
        Err(JobsError::ShuttingDown)
    ));
    assert!(matches!(
        jobs.register_producer(registration("test", producer)),
        Err(JobsError::ShuttingDown)
    ));
    assert!(matches!(
        jobs.submit(&authority, submission("test", "late", waiting.clone()))
            .await,
        Err(JobsError::ShuttingDown)
    ));
    waiting.release.cancel();
    shutdown.await.unwrap();
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn active_reads_do_not_report_but_terminal_reads_atomically_release_output() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("reporting")).unwrap();
    let control = TestControl::new(TestSettlement::OnRelease, b"hello", b"warning");
    let id = jobs
        .submit(
            &authority,
            submission("test", "observable", control.clone()),
        )
        .await
        .unwrap();

    let active = jobs.read(&authority, &id, 1, 0).unwrap();
    assert_eq!(active.stdout.bytes, b"ello");
    assert_eq!(active.stderr.bytes, b"warning");
    assert!(!active.job.reported);
    assert!(active.job.output_retained);

    control.release.cancel();
    wait_terminal(&jobs, &authority, &id).await;
    let before = control
        .read_count
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    let terminal = jobs.read(&authority, &id, 0, 0).unwrap();
    assert_eq!(terminal.stdout.bytes, b"hello");
    assert_eq!(terminal.stderr.bytes, b"warning");
    assert!(terminal.job.reported);
    assert!(!terminal.job.output_retained);
    assert_eq!(terminal.job.status, JobStatus::Completed);

    let compacted = jobs.read(&authority, &id, 0, 0).unwrap();
    assert!(compacted.stdout.bytes.is_empty());
    assert_eq!(compacted.stdout.oldest_offset, 5);
    assert_eq!(compacted.stdout.next_offset, 5);
    assert!(compacted.stdout.lossy);
    assert_eq!(compacted.stderr.oldest_offset, 7);

    let after = control
        .read_count
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    assert_eq!(after, before.map(|count| count + 1));
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_racing_settlement_returns_one_coherent_active_or_terminal_snapshot() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("read-race")).unwrap();
    let control: Arc<dyn JobControl> = RacingReadControl::new();
    let id = jobs
        .submit(
            &authority,
            JobSubmission {
                name: "racing-read".into(),
                producer: "test".into(),
                origin: None,
                request: JobRequest::new(control),
                reporting: rsi_jobs::JobReporting::Required,
            },
        )
        .await
        .unwrap();

    let read = jobs.read(&authority, &id, 0, 0).unwrap();

    if read.job.status.is_terminal() {
        assert_eq!(read.stdout.bytes, b"before-after");
        assert!(read.job.reported);
        assert!(!read.job.output_retained);
    } else {
        assert_eq!(read.stdout.bytes, b"before");
        assert!(!read.job.reported);
        assert!(read.job.output_retained);
    }
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admitted_read_survives_concurrent_terminal_tombstone_compaction() {
    let (_runtime, fiber, jobs) = activated(json!({
        "maximum_active_jobs_per_scope":1,
        "maximum_active_jobs":1,
        "maximum_retained_jobs_per_scope":1,
        "maximum_retained_jobs":1
    }))
    .await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("read-eviction-race")).unwrap();
    let control = GatedReadControl::new();
    let control_for_request: Arc<dyn JobControl> = control.clone();
    let id = jobs
        .submit(
            &authority,
            JobSubmission {
                name: "racing-eviction".into(),
                producer: "test".into(),
                origin: None,
                request: JobRequest::new(control_for_request),
                reporting: rsi_jobs::JobReporting::Automatic,
            },
        )
        .await
        .unwrap();

    let reader_jobs = jobs.clone();
    let reader_scope = authority.clone();
    let reader_id = id.clone();
    let reader = std::thread::spawn(move || reader_jobs.read(&reader_scope, &reader_id, 0, 0));
    control.wait_until_reading();
    control.settlement.cancel();
    wait_terminal(&jobs, &authority, &id).await;
    let replacement = || JobSubmission {
        name: "replacement".into(),
        producer: "test".into(),
        origin: None,
        request: JobRequest::new(
            TestControl::new(TestSettlement::OnCancel, b"", b"") as Arc<dyn JobControl>
        ),
        reporting: rsi_jobs::JobReporting::Automatic,
    };
    assert_eq!(
        jobs.submit(&authority, replacement()).await.unwrap_err(),
        JobsError::Capacity
    );
    control.release_read();

    let read = reader.join().unwrap().unwrap();
    assert_eq!(read.stdout.bytes, b"stable");
    assert_eq!(read.job.status, JobStatus::Completed);
    jobs.submit(&authority, replacement()).await.unwrap();
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_terminal_read_wins_over_the_scope_finalization_snapshot() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs
        .acquire_scope(scope("finalization-report-race"))
        .unwrap();
    let control = GatedReadControl::new();
    control.settlement.cancel();
    let control_for_request: Arc<dyn JobControl> = control.clone();
    let id = jobs
        .submit(
            &authority,
            JobSubmission {
                name: "report-race".into(),
                producer: "test".into(),
                origin: None,
                request: JobRequest::new(control_for_request),
                reporting: rsi_jobs::JobReporting::Required,
            },
        )
        .await
        .unwrap();
    wait_terminal(&jobs, &authority, &id).await;

    let reader = std::thread::spawn({
        let jobs = Arc::clone(&jobs);
        let authority = authority.clone();
        let id = id.clone();
        move || jobs.read(&authority, &id, 0, 0)
    });
    control.wait_until_reading();
    let revoked = authority.roster_changed();
    let finalization = tokio::spawn({
        let jobs = Arc::clone(&jobs);
        let authority = authority.clone();
        async move { jobs.finalize_scope(&authority).await }
    });
    revoked.await;
    assert!(!authority.is_active());
    let premature = finalization.is_finished();
    control.release_read();
    assert!(!premature);
    assert!(reader.join().unwrap().unwrap().job.reported);
    assert!(finalization.await.unwrap().unwrap().unreported.is_empty());

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn producer_read_and_cancel_panics_are_contained_as_jobs_errors() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("callback-panics")).unwrap();

    let read_release = CancellationToken::new();
    read_release.cancel();
    let read_control: Arc<dyn JobControl> = Arc::new(PanickingCallbackControl {
        panic_read: true,
        panic_cancel: false,
        release: read_release,
    });
    let read_id = jobs
        .submit(
            &authority,
            JobSubmission {
                name: "panic-read".into(),
                producer: "test".into(),
                origin: None,
                request: JobRequest::new(read_control),
                reporting: rsi_jobs::JobReporting::Required,
            },
        )
        .await
        .unwrap();
    wait_terminal(&jobs, &authority, &read_id).await;
    assert!(matches!(
        jobs.read(&authority, &read_id, 0, 0),
        Err(JobsError::Execution(message)) if message.contains("read panicked")
    ));

    let cancel_release = CancellationToken::new();
    let cancel_control: Arc<dyn JobControl> = Arc::new(PanickingCallbackControl {
        panic_read: false,
        panic_cancel: true,
        release: cancel_release.clone(),
    });
    let cancel_id = jobs
        .submit(
            &authority,
            JobSubmission {
                name: "panic-cancel".into(),
                producer: "test".into(),
                origin: None,
                request: JobRequest::new(cancel_control),
                reporting: rsi_jobs::JobReporting::Required,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        jobs.kill(&authority, &cancel_id).await,
        Err(JobsError::Execution(message)) if message.contains("cancellation panicked")
    ));
    cancel_release.cancel();
    jobs.wait(&authority, &cancel_id, 0, 0).await.unwrap();

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn wait_and_kill_report_terminal_work_and_are_idempotently_observable() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("wait-kill")).unwrap();

    let completed = jobs
        .submit(
            &authority,
            submission(
                "test",
                "complete",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"ok", b""),
            ),
        )
        .await
        .unwrap();
    let waited = jobs.wait(&authority, &completed, 0, 0).await.unwrap();
    assert_eq!(waited.job.status, JobStatus::Completed);
    assert!(waited.job.reported);
    let waited_again = jobs.wait(&authority, &completed, 0, 0).await.unwrap();
    assert_eq!(waited_again.job, waited.job);
    assert!(waited_again.stdout.bytes.is_empty());
    assert!(waited_again.stdout.lossy);

    let cancellable = TestControl::new(TestSettlement::OnCancel, b"partial", b"");
    let killed_id = jobs
        .submit(
            &authority,
            submission("test", "cancel", cancellable.clone()),
        )
        .await
        .unwrap();
    let killed = jobs.kill(&authority, &killed_id).await.unwrap();
    assert_eq!(killed.job.status, JobStatus::Cancelled);
    assert!(killed.job.reported);
    assert!(cancellable.cancel_count.load(Ordering::Acquire) >= 1);
    let killed_again = jobs.kill(&authority, &killed_id).await.unwrap();
    assert_eq!(killed_again.job, killed.job);
    assert!(killed_again.stdout.bytes.is_empty());
    assert_eq!(killed_again.stdout.oldest_offset, 7);
    assert_eq!(killed_again.stdout.next_offset, 7);
    assert!(killed_again.stdout.lossy);

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn completed_terminal_wins_after_a_kill_request() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("completed-wins")).unwrap();
    let control = TestControl::new(TestSettlement::OnRelease, b"complete", b"");
    let id = jobs
        .submit(
            &authority,
            submission("test", "completed-wins", control.clone()),
        )
        .await
        .unwrap();

    let kill = tokio::spawn({
        let jobs = Arc::clone(&jobs);
        let authority = authority.clone();
        let id = id.clone();
        async move { jobs.kill(&authority, &id).await }
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while control.cancel_count.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    control.release.cancel();

    let killed = kill.await.unwrap().unwrap();
    assert_eq!(killed.job.status, JobStatus::Completed);
    let terminal = killed.job.terminal.as_ref().unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(terminal.signal, None);
    assert!(killed.job.reported);

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn finalization_is_scope_isolated_reports_unobserved_work_and_revokes_old_clones() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("turn-a")).unwrap();
    let old_clone = authority.clone();
    let other = jobs.acquire_scope(scope("turn-b")).unwrap();

    let active = TestControl::new(TestSettlement::OnCancel, b"active", b"");
    let active_id = jobs
        .submit(&authority, submission("test", "active", active.clone()))
        .await
        .unwrap();
    let terminal_id = jobs
        .submit(
            &authority,
            submission(
                "test",
                "already-terminal",
                TestControl::new(TestSettlement::Immediate(JobStatus::Failed), b"", b"bad"),
            ),
        )
        .await
        .unwrap();
    wait_terminal(&jobs, &authority, &terminal_id).await;
    let other_control = TestControl::new(TestSettlement::OnRelease, b"other", b"");
    let other_id = jobs
        .submit(&other, submission("test", "other", other_control.clone()))
        .await
        .unwrap();

    assert_eq!(
        jobs.active(&authority).unwrap(),
        [rsi_jobs::ActiveJob {
            id: active_id.clone(),
            label: "active".into()
        }]
    );
    let finalization = jobs.finalize_scope(&authority).await.unwrap();
    assert_eq!(
        finalization
            .unreported
            .iter()
            .map(|job| job.id.as_str())
            .collect::<Vec<_>>(),
        [active_id.as_str(), terminal_id.as_str()]
    );
    assert_eq!(active.cancel_count.load(Ordering::Acquire), 1);
    assert!(!authority.is_active());
    assert!(matches!(
        jobs.submit(
            &old_clone,
            submission(
                "test",
                "stale",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        )
        .await,
        Err(JobsError::ScopeClosed)
    ));
    assert_eq!(
        jobs.get(&other, &other_id).unwrap().status,
        JobStatus::Running
    );
    other_control.release.cancel();
    jobs.wait(&other, &other_id, 0, 0).await.unwrap();
    assert!(jobs.active(&other).unwrap().is_empty());

    let replacement = jobs.acquire_scope(scope("turn-a")).unwrap();
    assert!(!replacement.same_generation(&authority));

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn cancelled_finalization_future_cannot_abandon_the_provider_reaper() {
    let (_runtime, fiber, jobs) = activated(json!({"shutdown_timeout_ms":5})).await;
    let lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("dropped-finalizer")).unwrap();
    let control = TestControl::new(TestSettlement::IgnoreCancelUntilRelease, b"", b"");
    let _id = jobs
        .submit(&authority, submission("test", "slow", control.clone()))
        .await
        .unwrap();

    assert_eq!(
        jobs.finalize_scope(&authority).await,
        Err(JobsError::CancellationTimeout)
    );
    assert_eq!(control.cancel_count.load(Ordering::Acquire), 1);
    control.release.cancel();
    tokio::time::timeout(Duration::from_secs(1), async {
        while control.wait_count.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    lease.retire().await.unwrap();

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn producer_retirement_withdraws_exact_generation_cancels_and_allows_replacement() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("retire")).unwrap();
    let control = TestControl::new(TestSettlement::OnCancel, b"", b"");
    let id = jobs
        .submit(&authority, submission("test", "old", control.clone()))
        .await
        .unwrap();
    lease.retire().await.unwrap();
    wait_terminal(&jobs, &authority, &id).await;
    assert_eq!(
        jobs.get(&authority, &id).unwrap().status,
        JobStatus::Cancelled
    );
    assert!(matches!(
        jobs.submit(
            &authority,
            submission(
                "test",
                "withdrawn",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        ).await,
        Err(JobsError::UnknownProducer(name)) if name == "test"
    ));
    let replacement = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let replacement_id = jobs
        .submit(
            &authority,
            submission(
                "test",
                "new",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        )
        .await
        .unwrap();
    assert_eq!(replacement_id, "job-2");
    replacement.retire().await.unwrap();

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn unreported_terminal_records_backpressure_and_reported_tombstones_evict_oldest() {
    let (_runtime, fiber, jobs) = activated(json!({
        "maximum_active_jobs_per_scope":2,
        "maximum_active_jobs":3,
        "maximum_retained_jobs_per_scope":2,
        "maximum_retained_jobs":3
    }))
    .await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("retention")).unwrap();
    let immediate = || {
        TestControl::new(
            TestSettlement::Immediate(JobStatus::Completed),
            b"done",
            b"",
        )
    };
    let first = jobs
        .submit(&authority, submission("test", "first", immediate()))
        .await
        .unwrap();
    let second = jobs
        .submit(&authority, submission("test", "second", immediate()))
        .await
        .unwrap();
    wait_terminal(&jobs, &authority, &first).await;
    wait_terminal(&jobs, &authority, &second).await;
    assert!(matches!(
        jobs.submit(&authority, submission("test", "blocked", immediate()))
            .await,
        Err(JobsError::Capacity)
    ));

    jobs.read(&authority, &first, 0, 0).unwrap();
    let third = jobs
        .submit(&authority, submission("test", "third", immediate()))
        .await
        .unwrap();
    assert_eq!(third, "job-3");
    assert!(matches!(
        jobs.get(&authority, &first),
        Err(JobsError::UnknownJob(id)) if id == first
    ));
    assert_eq!(
        jobs.list(&authority)
            .unwrap()
            .into_iter()
            .map(|job| job.id)
            .collect::<Vec<_>>(),
        [second, third]
    );

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn terminal_jobs_not_requiring_report_compact_automatically() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let authority = jobs.acquire_scope(scope("auto-report")).unwrap();
    let mut request = submission(
        "test",
        "internal",
        TestControl::new(
            TestSettlement::Immediate(JobStatus::Completed),
            b"secret",
            b"",
        ),
    );
    request.reporting = rsi_jobs::JobReporting::Automatic;
    let id = jobs.submit(&authority, request).await.unwrap();
    wait_terminal(&jobs, &authority, &id).await;
    let summary = jobs.get(&authority, &id).unwrap();
    assert!(summary.reported);
    assert!(!summary.output_retained);
    assert!(
        jobs.read(&authority, &id, 0, 0)
            .unwrap()
            .stdout
            .bytes
            .is_empty()
    );

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[test]
fn submission_without_an_entered_tokio_runtime_fails_without_starting_producer() {
    let asynchronous = tokio::runtime::Runtime::new().unwrap();
    let (runtime, fiber, jobs, producer) = asynchronous.block_on(async {
        let (runtime, fiber, jobs) = activated(json!({})).await;
        let producer = Arc::new(TestProducer::default());
        let lease = jobs
            .register_producer(registration("test", producer.clone()))
            .unwrap();
        std::mem::forget(lease);
        (runtime, fiber, jobs, producer)
    });
    let authority = jobs.acquire_scope(scope("outside-runtime")).unwrap();
    assert!(matches!(
        futures_util::FutureExt::now_or_never(jobs.submit(
            &authority,
            submission(
                "test",
                "outside",
                TestControl::new(TestSettlement::Immediate(JobStatus::Completed), b"", b""),
            ),
        )).unwrap(),
        Err(JobsError::Execution(message)) if message == "Tokio runtime is unavailable"
    ));
    assert_eq!(producer.starts.load(Ordering::Acquire), 0);
    asynchronous.block_on(async {
        drop(jobs);
        assert!(fiber.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_complete());
    });
}

#[derive(Debug)]
struct BlockingStartProducer {
    entered: Arc<Notify>,
    release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    control: Arc<TestControl>,
}

#[async_trait::async_trait]

impl JobProducer for BlockingStartProducer {
    async fn start(&self, _request: &JobRequest) -> Result<Arc<dyn JobControl>> {
        self.control.start_task.get_or_init(tokio::task::id);
        self.entered.notify_one();
        let (lock, changed) = &*self.release;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = changed.wait(released).unwrap();
        }
        Ok(self.control.clone())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn producer_readiness_precedes_publication_but_submit_returns_a_visible_job() {
    let (runtime, _fiber, jobs) = activated(json!({})).await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let control = TestControl::new(TestSettlement::OnCancel, b"ready", b"");
    let lease = jobs
        .register_producer(registration(
            "blocking",
            Arc::new(BlockingStartProducer {
                entered: entered.clone(),
                release: release.clone(),
                control: control.clone(),
            }),
        ))
        .unwrap();
    let authority = jobs.acquire_scope(scope("publication")).unwrap();
    let submitting = jobs.clone();
    let scope = authority.clone();
    let submit = tokio::spawn(async move {
        submitting
            .submit(
                &scope,
                JobSubmission {
                    name: "publication".into(),
                    producer: "blocking".into(),
                    origin: None,
                    request: JobRequest::new(()),
                    reporting: rsi_jobs::JobReporting::Required,
                },
            )
            .await
    });
    entered.notified().await;
    let before = jobs.list(&authority).unwrap();
    // Release even if the following assertion fails, so the blocking producer can exit.
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
    assert!(before.is_empty());
    let id = submit.await.unwrap().unwrap();
    let after = jobs.list(&authority).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, id);
    jobs.finalize_scope(&authority).await.unwrap();
    assert_eq!(
        control.start_task.get().unwrap(),
        control.wait_task.get().unwrap(),
        "published work switched tasks"
    );
    drop(lease);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn racing_scope_revocation_cancels_started_work_without_publishing_an_id() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let control = TestControl::new(TestSettlement::IgnoreCancelUntilRelease, b"", b"");
    let _lease = jobs
        .register_producer(registration(
            "blocking",
            Arc::new(BlockingStartProducer {
                entered: entered.clone(),
                release: release.clone(),
                control: control.clone(),
            }),
        ))
        .unwrap();
    let authority = jobs.acquire_scope(scope("race")).unwrap();
    let submitting_jobs = jobs.clone();
    let submitting_authority = authority.clone();
    let submit = tokio::spawn(async move {
        submitting_jobs
            .submit(
                &submitting_authority,
                JobSubmission {
                    name: "racing".into(),
                    producer: "blocking".into(),
                    origin: None,
                    request: JobRequest::new(()),
                    reporting: rsi_jobs::JobReporting::Required,
                },
            )
            .await
    });
    entered.notified().await;
    let finalizing_jobs = jobs.clone();
    let finalizing_authority = authority.clone();
    let finalization =
        tokio::spawn(async move { finalizing_jobs.finalize_scope(&finalizing_authority).await });
    tokio::time::timeout(Duration::from_secs(1), async {
        while authority.is_active() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    {
        let (lock, changed) = &*release;
        *lock.lock().unwrap() = true;
        changed.notify_all();
    }
    assert_eq!(submit.await.unwrap(), Err(JobsError::ScopeClosed));
    assert!(control.cancel_count.load(Ordering::Acquire) >= 1);
    tokio::task::yield_now().await;
    assert!(
        !finalization.is_finished(),
        "scope finalization returned before unpublished work settled"
    );
    control.release.cancel();
    assert_eq!(finalization.await.unwrap().unwrap().unreported, []);

    assert_eq!(
        control.start_task.get().unwrap(),
        control.wait_task.get().unwrap(),
        "unpublished work switched tasks"
    );
    let replacement = jobs.acquire_scope(scope("race")).unwrap();
    let next = jobs
        .submit(
            &replacement,
            JobSubmission {
                name: "next".into(),
                producer: "blocking".into(),
                origin: None,
                request: JobRequest::new(()),
                reporting: rsi_jobs::JobReporting::Automatic,
            },
        )
        .await
        .unwrap();
    assert_eq!(next, "job-1");

    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[derive(Debug)]
struct BlockingDropProducer {
    entered: Arc<Notify>,
    release: Arc<(Mutex<bool>, Condvar)>,
}
#[async_trait::async_trait]
impl JobProducer for BlockingDropProducer {
    async fn start(&self, _: &JobRequest) -> Result<Arc<dyn JobControl>> {
        Err(JobsError::Execution("unused fixture".into()))
    }
}
impl Drop for BlockingDropProducer {
    fn drop(&mut self) {
        self.entered.notify_one();
        let mut released = self.release.0.lock().unwrap();
        while !*released {
            released = self.release.1.wait(released).unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn producer_destruction_releases_registry_before_external_cleanup() {
    for withdraw_all in [false, true] {
        let (_runtime, fiber, jobs) = activated(json!({})).await;
        let scope = jobs.acquire_scope(scope("other")).unwrap();
        let entered = Arc::new(Notify::new());
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let lease = jobs
            .register_producer(registration(
                "blocking",
                Arc::new(BlockingDropProducer {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
            ))
            .unwrap();
        let retired = if withdraw_all {
            tokio::spawn(async move {
                assert!(fiber.dispose().await.is_clean());
                drop(lease);
            })
        } else {
            tokio::spawn(async move {
                drop(lease);
                assert!(fiber.dispose().await.is_clean());
            })
        };
        entered.notified().await;
        let access = tokio::task::spawn_blocking(move || jobs.list(&scope));
        let result = tokio::time::timeout(Duration::from_secs(2), access).await;
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        retired.await.unwrap();
        assert!(
            result.is_ok(),
            "external producer destructor held the registry mutex"
        );
    }
}

#[derive(Debug)]
struct DelayedStart {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    control: Arc<TestControl>,
}
#[async_trait]
impl JobProducer for DelayedStart {
    async fn start(&self, _: &JobRequest) -> Result<Arc<dyn JobControl>> {
        self.entered.notify_one();
        self.release.notified().await;
        Ok(self.control.clone())
    }
}

#[tokio::test]
async fn cancelled_submit_waiter_retains_start_until_revocation_reaps_the_unpublished_job() {
    revocation_during_start(false).await;
    revocation_during_start(true).await;
}

async fn revocation_during_start(attach: bool) {
    let (runtime, _fiber, jobs) = activated(json!({})).await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let control = TestControl::new(TestSettlement::IgnoreCancelUntilRelease, b"", b"");
    let lease = jobs
        .register_producer(registration(
            "delayed",
            Arc::new(DelayedStart {
                entered: entered.clone(),
                release: release.clone(),
                control: control.clone(),
            }),
        ))
        .unwrap();
    let resident = jobs.acquire_scope(scope("resident")).unwrap();
    let scope = jobs.acquire_scope(scope("cancelled-admission")).unwrap();
    let submitting = tokio::spawn({
        let jobs = jobs.clone();
        let (owner, reporting) = if attach {
            (resident.clone(), attached(&scope))
        } else {
            (scope.clone(), rsi_jobs::JobReporting::Required)
        };
        async move {
            jobs.submit(
                &owner,
                JobSubmission {
                    name: "delayed".into(),
                    producer: "delayed".into(),
                    origin: None,
                    request: JobRequest::new(()),
                    reporting,
                },
            )
            .await
        }
    });
    entered.notified().await;
    submitting.abort();
    assert!(submitting.await.unwrap_err().is_cancelled());
    let retiring = tokio::spawn({
        let jobs = jobs.clone();
        let scope = scope.clone();
        async move { jobs.finalize_scope(&scope).await }
    });
    while scope.is_active() {
        tokio::task::yield_now().await;
    }
    assert!(!retiring.is_finished());
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(1), async {
        while control.cancel_count.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!retiring.is_finished());
    control.release.cancel();
    assert!(retiring.await.unwrap().unwrap().unreported.is_empty());
    assert_eq!(jobs.active_count(), 0);
    assert_eq!(control.wait_count.load(Ordering::Acquire), 1);
    assert!(jobs.roster(&resident).unwrap().is_empty());
    drop(lease);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn unknown_settlement_survives_cancellation_reporting_and_scope_finalization() {
    let (_runtime, fiber, jobs) = activated(json!({})).await;
    let lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    for report in [false, true] {
        let authority = jobs
            .acquire_scope(scope(if report { "reported" } else { "unreported" }))
            .unwrap();
        let control = TestControl::new(TestSettlement::UnknownAfterCancel, b"possible effect", b"");
        let id = jobs
            .submit(&authority, submission("test", "uncertain", control))
            .await
            .unwrap();
        if report {
            let read = jobs.kill(&authority, &id).await.unwrap();
            assert_eq!(read.job.status, JobStatus::OutcomeUnknown);
            assert!(read.job.reported);
            let terminal = read.job.terminal.unwrap();
            terminal.validate().unwrap();
            assert_eq!((terminal.exit_code, terminal.signal), (None, None));
            assert_eq!(
                jobs.get(&authority, &id).unwrap().status,
                JobStatus::OutcomeUnknown
            );
        }
        let finalization = jobs.finalize_scope(&authority).await.unwrap();
        assert!(finalization.outcome_unknown);
        if report {
            assert!(finalization.unreported.is_empty());
        } else {
            assert_eq!(finalization.unreported[0].status, JobStatus::OutcomeUnknown);
        }
    }
    lease.retire().await.unwrap();
    drop(jobs);
    assert!(fiber.dispose().await.is_clean());
}

#[derive(Debug)]
struct UncertainStart {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    unpublished: bool,
}
#[async_trait]
impl JobProducer for UncertainStart {
    async fn start(&self, _: &JobRequest) -> Result<Arc<dyn JobControl>> {
        self.entered.notify_one();
        self.release.notified().await;
        if self.unpublished {
            Ok(TestControl::new(
                TestSettlement::UnknownAfterCancel,
                b"",
                b"",
            ))
        } else {
            Err(JobsError::OutcomeUnknown)
        }
    }
}
#[tokio::test]
async fn unknown_unpublished_effect_survives_lost_submit_waiter_and_revocation() {
    let (runtime, _fiber, jobs) = activated(json!({})).await;
    for (unpublished, attach) in [(false, false), (true, false), (false, true), (true, true)] {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let lease = jobs
            .register_producer(registration(
                "uncertain",
                Arc::new(UncertainStart {
                    entered: entered.clone(),
                    release: release.clone(),
                    unpublished,
                }),
            ))
            .unwrap();
        let authority = jobs.acquire_scope(scope("uncertain-admission")).unwrap();
        let resident = jobs.acquire_scope(scope("resident")).unwrap();
        let reporting = if attach {
            attached(&authority)
        } else {
            rsi_jobs::JobReporting::Required
        };
        let submitting = tokio::spawn({
            let jobs = jobs.clone();
            let owner = if attach { &resident } else { &authority }.clone();
            async move {
                jobs.submit(
                    &owner,
                    JobSubmission {
                        name: "uncertain".into(),
                        producer: "uncertain".into(),
                        origin: None,
                        request: JobRequest::new(()),
                        reporting,
                    },
                )
                .await
            }
        });
        entered.notified().await;
        submitting.abort();
        assert!(submitting.await.unwrap_err().is_cancelled());
        let finalizing = tokio::spawn({
            let jobs = jobs.clone();
            let authority = authority.clone();
            async move { jobs.finalize_scope(&authority).await }
        });
        while authority.is_active() {
            tokio::task::yield_now().await;
        }
        assert!(!finalizing.is_finished());
        release.notify_one();
        let report = tokio::time::timeout(Duration::from_secs(2), finalizing)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(report.unreported.is_empty(), "no Job ID was published");
        assert!(report.outcome_unknown);
        assert_eq!(jobs.active_count(), 0);
        assert_eq!(
            jobs.finalize_scope(&resident)
                .await
                .unwrap()
                .outcome_unknown,
            attach
        );
        lease.retire().await.unwrap();
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn attached_start_checks_both_scopes_before_effects_and_releases_failed_admission() {
    let (_runtime, _fiber, jobs) = activated(json!({
        "maximum_active_jobs_per_scope":1,
        "maximum_retained_jobs_per_scope":1
    }))
    .await;
    let producer = Arc::new(TestProducer::default());
    let _lease = jobs
        .register_producer(registration("test", producer.clone()))
        .unwrap();
    let _failing = jobs
        .register_producer(registration("fail", Arc::new(FailingProducer)))
        .unwrap();
    let resident = jobs.acquire_scope(scope("resident")).unwrap();
    let turn = jobs.acquire_scope(scope("turn")).unwrap();
    let closed = jobs.acquire_scope(scope("closed")).unwrap();
    jobs.finalize_scope(&closed).await.unwrap();
    let request = |producer, turn| {
        let mut input = submission(
            producer,
            "attached",
            TestControl::new(TestSettlement::OnCancel, b"", b""),
        );
        input.reporting = attached(turn);
        input
    };
    assert_eq!(
        jobs.submit(&resident, request("test", &closed)).await,
        Err(JobsError::ScopeClosed)
    );
    assert!(matches!(
        jobs.submit(&resident, request("test", &resident)).await,
        Err(JobsError::InvalidInput(_))
    ));
    assert!(matches!(
        jobs.submit(&resident, request("fail", &turn)).await,
        Err(JobsError::Execution(_))
    ));
    assert_eq!(jobs.active_count(), 0);
    let id = jobs
        .submit(&resident, request("test", &turn))
        .await
        .unwrap();
    let other = jobs.acquire_scope(scope("other")).unwrap();
    assert_eq!(
        jobs.submit(&other, request("test", &turn)).await,
        Err(JobsError::Capacity)
    );
    assert_eq!(producer.starts.load(Ordering::Acquire), 1);
    assert_eq!(jobs.active_count(), 1);
    jobs.kill(&turn, &id).await.unwrap();
    assert_eq!(jobs.active_count(), 0);
    assert!(
        jobs.finalize_scope(&turn)
            .await
            .unwrap()
            .unreported
            .is_empty()
    );
}

#[tokio::test]
async fn attached_uncertainty_follows_the_reporting_owner_at_settlement() {
    let (_runtime, _fiber, jobs) = activated(json!({})).await;
    let _lease = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    for promote in [false, true] {
        let resident = jobs.acquire_scope(scope("resident")).unwrap();
        let turn = jobs.acquire_scope(scope("turn")).unwrap();
        let mut input = submission(
            "test",
            "uncertain",
            TestControl::new(TestSettlement::UnknownAfterCancel, b"", b""),
        );
        input.reporting = attached(&turn);
        let id = jobs.submit(&resident, input).await.unwrap();
        if promote {
            assert!(jobs.promote(&turn, &id, &CancellationToken::new()).unwrap());
        }
        let owner = if promote { &resident } else { &turn };
        assert_eq!(
            jobs.kill(owner, &id).await.unwrap().job.status,
            JobStatus::OutcomeUnknown
        );
        let report = jobs.finalize_scope(&turn).await.unwrap();
        assert_eq!(report.outcome_unknown, !promote);
        assert!(report.unreported.is_empty());
        assert!(
            jobs.finalize_scope(&resident)
                .await
                .unwrap()
                .outcome_unknown
        );
    }
}

#[tokio::test]
async fn only_promotion_moves_a_foreground_record_to_its_resident_scope() {
    let (_runtime, _fiber, jobs) = activated(json!({})).await;
    let _producer = jobs
        .register_producer(registration("test", Arc::new(TestProducer::default())))
        .unwrap();
    let resident = jobs.acquire_scope(scope("resident")).unwrap();
    for mode in ["settled", "stopped", "finalized", "promoted"] {
        let foreground = jobs.acquire_scope(scope(mode)).unwrap();
        let stop = CancellationToken::new();
        let (tx, mut notices) = tokio::sync::mpsc::unbounded_channel();
        let control = TestControl::new(
            if mode == "settled" {
                TestSettlement::OnRelease
            } else {
                TestSettlement::OnCancel
            },
            b"sample",
            b"",
        );
        let mut input = submission("test", "gated", control.clone());
        input.origin = Some("effect".into());
        input.reporting = rsi_jobs::JobReporting::Notify {
            completion: Arc::new(Notices(tx)),
            foreground: Some(foreground.clone()),
            description: Some("Read logs".into()),
        };
        let id = jobs.submit(&resident, input).await.unwrap();
        assert_eq!(jobs.active_count(), 1);
        assert!(jobs.roster(&resident).unwrap().is_empty());
        assert!(jobs.read(&resident, &id, 0, 0).is_err());
        assert!(jobs.request_stop(&resident, &id, "effect").is_err());
        assert_eq!(jobs.list(&foreground).unwrap()[0].id, id);
        assert_eq!(
            jobs.peek(&foreground, &id, "effect", [16, 16])
                .unwrap()
                .unwrap()
                .stdout
                .bytes,
            b"sample"
        );
        match mode {
            "settled" => {
                control.release.cancel();
                wait_terminal(&jobs, &foreground, &id).await;
                assert!(!jobs.promote(&foreground, &id, &stop).unwrap());
                assert!(
                    jobs.wait(&foreground, &id, 0, 0)
                        .await
                        .unwrap()
                        .job
                        .reported
                );
            }
            "stopped" => {
                stop.cancel();
                assert!(!jobs.promote(&foreground, &id, &stop).unwrap());
                assert_eq!(
                    jobs.kill(&foreground, &id).await.unwrap().job.status,
                    JobStatus::Cancelled
                );
            }
            "finalized" => {
                let receipt = jobs.finalize_scope(&foreground).await.unwrap();
                assert_eq!(receipt.unreported.len(), 1);
                assert_eq!(receipt.unreported[0].id, id);
            }
            _ => {
                assert!(jobs.promote(&foreground, &id, &stop).unwrap());
                assert!(jobs.list(&foreground).unwrap().is_empty());
                assert!(jobs.kill(&foreground, &id).await.is_err());
                stop.cancel();
                assert!(
                    jobs.finalize_scope(&foreground)
                        .await
                        .unwrap()
                        .unreported
                        .is_empty()
                );
                assert!(!control.cancelled.is_cancelled());
                let rows = jobs.roster(&resident).unwrap();
                assert_eq!(rows[0].id, id);
                assert_eq!(rows[0].description.as_deref(), Some("Read logs"));
                assert_eq!(jobs.active_count(), 1);
                jobs.request_stop(&resident, &id, "effect").unwrap();
                assert_eq!(notices.recv().await.unwrap().id, id);
            }
        }
        assert!(notices.recv().await.is_none());
        assert_eq!(jobs.active_count(), 0);
        if mode != "promoted" {
            assert!(jobs.roster(&resident).unwrap().is_empty());
            assert!(jobs.get(&foreground, &id).is_err());
        }
        assert_eq!(control.wait_count.load(Ordering::Acquire), 1);
        assert_eq!(
            control.cancel_count.load(Ordering::Acquire),
            usize::from(mode != "settled")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exit_turn_stop_deadline_human_kill_and_shutdown_share_one_reaper() {
    for shutdown in [false, true] {
        for _ in 0..16 {
            let (_runtime, _fiber, jobs) = activated(json!({})).await;
            let _producer = jobs
                .register_producer(registration("test", Arc::new(TestProducer::default())))
                .unwrap();
            let resident = jobs.acquire_scope(scope("resident")).unwrap();
            let turn = jobs.acquire_scope(scope("turn")).unwrap();
            let (tx, mut notices) = tokio::sync::mpsc::unbounded_channel();
            let control = TestControl::new(TestSettlement::OnRelease, b"", b"");
            let mut input = submission("test", "gated", control.clone());
            input.origin = Some("effect".into());
            input.reporting = rsi_jobs::JobReporting::Notify {
                completion: Arc::new(Notices(tx)),
                foreground: Some(turn.clone()),
                description: None,
            };
            let id = jobs.submit(&resident, input).await.unwrap();
            let stop = CancellationToken::new();
            let ready = Arc::new(tokio::sync::Barrier::new(5));
            let mut tasks = tokio::task::JoinSet::new();
            for action in 0..4 {
                let jobs = jobs.clone();
                let id = id.clone();
                let resident = resident.clone();
                let ready = ready.clone();
                let stop = stop.clone();
                let control = control.clone();
                tasks.spawn(async move {
                    ready.wait().await;
                    match action {
                        0 => control.release.cancel(),
                        1 => stop.cancel(),
                        2 => {
                            let _ = jobs.request_stop(&resident, &id, "effect");
                        }
                        _ if shutdown => jobs.cancel_all().await.unwrap(),
                        _ => {}
                    }
                });
            }
            ready.wait().await;
            let promoted = jobs.promote(&turn, &id, &stop);
            let foreground = match promoted {
                Ok(false) => jobs.kill(&turn, &id).await.ok(),
                Ok(true) => None,
                Err(error) => {
                    assert!(shutdown && error == JobsError::ShuttingDown);
                    None
                }
            };
            while let Some(task) = tasks.join_next().await {
                task.unwrap();
            }
            let notice = notices.recv().await;
            assert!(notices.recv().await.is_none());
            assert!(!(foreground.is_some() && notice.is_some()));
            if !shutdown {
                assert!(foreground.is_some() || notice.is_some());
            }
            assert_eq!(control.wait_count.load(Ordering::Acquire), 1);
            assert!(control.cancel_count.load(Ordering::Acquire) <= 1);
        }
    }
}
