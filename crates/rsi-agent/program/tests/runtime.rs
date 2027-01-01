#![cfg(any(target_os = "linux", windows))]
use async_trait::async_trait;
use futures_util::FutureExt as _;
use rsi_agent_program::{AdmittedProgram, ProgramRuntimeContract, ProgramRuntimeFactory};
use rsi_agent_turn_protocol::ProgramToolDispatcher;
use rsi_jobs::{JobScopeAuthority, JobScopeId, JobStatus, Jobs, JobsContract};
use rsi_meta::{FiberHandle, PluginFactory, ResolvedFactory, Runtime, UpdateMode};
use rsi_sandbox::{SandboxContract, SandboxMode};
use rsi_tools_protocol::{
    ToolDefinition, ToolError, ToolExecution, ToolExecutionExtensions, ToolExecutionPolicy,
    ToolResult, ToolStart,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
fn worker_running(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(windows)]
fn worker_running(pid: u32) -> bool {
    match rsi_process_native::ProcessHandle::open(pid) {
        Ok(process) => process.is_running().unwrap(),
        // OpenProcess reports ERROR_INVALID_PARAMETER for a PID that no longer exists.
        Err(error) if error.raw_os_error() == Some(87) => false,
        Err(error) => panic!("could not query worker {pid}: {error}"),
    }
}

fn tools<const N: usize>(names: [&str; N]) -> Arc<[ToolDefinition]> {
    Arc::new(names.map(|name| {
        ToolDefinition::new(name, "", json!({"type":"object"}))
            .unwrap()
            .with_program_role(rsi_tools_protocol::ToolProgramRole::Callable)
    }))
}

struct Fixture {
    runtime: Runtime,
    fibers: Vec<FiberHandle>,
    jobs: Arc<dyn Jobs>,
    scope: JobScopeAuthority,
    workspace: tempfile::TempDir,
    bindings: Arc<rsi_agent_turn_protocol::ProgramScope>,
}

#[derive(Debug)]
struct PanickingEffect {
    construction: bool,
    effects: std::sync::atomic::AtomicUsize,
}
impl ProgramToolDispatcher for PanickingEffect {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        tools(["effect"])
    }
    fn call<'life0, 'async_trait>(
        &'life0 self,
        _: String,
        _: Value,
        _: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = rsi_tools_protocol::Result<Arc<ToolResult>>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        if self.construction {
            self.effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            panic!("injected callback construction panic after effect");
        }
        Box::pin(async move {
            self.effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            panic!("injected callback polling panic after effect");
        })
    }
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn actual_node_cannot_retry_panicked_effect_in_construction_or_polling() {
    for construction in [false, true] {
        let fixture = Fixture::new().await;
        let rpc = Arc::new(PanickingEffect {
            construction,
            effects: std::sync::atomic::AtomicUsize::default(),
        });
        let mut program = fixture.prepare(
            "try { await tools.effect({}); } catch { (await import('node:fs')).writeFileSync('retried', 'yes'); await tools.effect({}); } 'continued';", rpc.clone()).await;
        program.start().unwrap();
        let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(program.result(), program.result())
        })
        .await
        .unwrap();
        assert_eq!(first, Err(rsi_agent_program::ProgramError::OutcomeUnknown));
        assert_eq!(second, first);
        assert_eq!(rpc.effects.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!fixture.workspace.path().join("retried").exists());
        assert_eq!(
            fixture
                .jobs
                .wait(&fixture.scope, program.job_id(), 0, 0)
                .await
                .unwrap()
                .job
                .status,
            JobStatus::OutcomeUnknown
        );
        fixture.close().await;
    }
}

#[derive(Debug)]
struct DefinitionsPanic;
#[async_trait]
impl ProgramToolDispatcher for DefinitionsPanic {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        panic!("injected pure definitions panic");
    }
    async fn call(
        &self,
        _: String,
        _: Value,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        unreachable!()
    }
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn definitions_panic_refuses_job_admission() {
    let fixture = Fixture::new().await;
    let execution = fixture.execution(
        CancellationToken::new(),
        fixture
            .runtime
            .root()
            .lookup_local::<SandboxContract>()
            .unwrap(),
    );
    let runtime = fixture
        .runtime
        .root()
        .lookup_local::<ProgramRuntimeContract>()
        .unwrap();
    let process = runtime.prepare_process(&execution).await.unwrap();
    let result = runtime
        .admit(
            "42".into(),
            120_000,
            &execution,
            &fixture.scope,
            Arc::new(DefinitionsPanic),
            process,
        )
        .await;
    assert!(
        matches!(result, Err(rsi_agent_program::ProgramError::Failed(message)) if message.contains("before admission"))
    );
    assert!(fixture.jobs.list(&fixture.scope).unwrap().is_empty());
    fixture.close().await;
}

#[derive(Debug, Default)]
struct Noncooperative {
    entered: Notify,
    release: CancellationToken,
    pid: std::sync::atomic::AtomicU32,
}
#[async_trait]
impl ProgramToolDispatcher for Noncooperative {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        tools(["gate"])
    }
    async fn call(
        &self,
        _: String,
        args: Value,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        self.pid.store(
            u32::try_from(args["pid"].as_u64().unwrap()).unwrap(),
            std::sync::atomic::Ordering::SeqCst,
        );
        self.entered.notify_one();
        self.release.cancelled().await;
        Err(ToolError::Execution("handler released".into()))
    }
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn cancellation_terminates_node_before_noncooperative_rpc_settles() {
    let fixture = Fixture::new().await;
    let gate = Arc::new(Noncooperative::default());
    let mut program = fixture
        .prepare("await tools.gate({pid:process.pid})", gate.clone())
        .await;
    program.start().unwrap();
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    let pid = gate.pid.load(std::sync::atomic::Ordering::SeqCst);
    assert!(worker_running(pid));
    program.cancel();
    tokio::time::timeout(Duration::from_secs(5), async {
        while worker_running(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        program.result().now_or_never().is_none(),
        "unsettled RPC must remain owned"
    );
    gate.release.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), program.result())
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(
        fixture
            .jobs
            .wait(&fixture.scope, program.job_id(), 0, 0)
            .await
            .unwrap()
            .job
            .status,
        JobStatus::Cancelled
    );
    fixture.close().await;
}
impl Fixture {
    async fn new() -> Self {
        Self::with_node(
            std::env::var("RSI_TEST_NODE")
                .expect("explicit absolute Node executable")
                .into(),
        )
        .await
        .unwrap()
    }
    async fn with_node(node: std::path::PathBuf) -> rsi_meta::Result<Self> {
        let runtime = Runtime::default();
        let mut fibers = vec![];
        for (name, factory, config) in [
            (
                "sandbox",
                Arc::new(rsi_sandbox_local::SandboxLocalFactory::default())
                    as Arc<dyn PluginFactory>,
                json!({"bubblewrap":[], "landlock":[]}),
            ),
            (
                "process",
                Arc::new(rsi_process_local::ProcessLocalFactory),
                Value::Null,
            ),
            (
                "jobs",
                Arc::new(rsi_jobs_local::JobsLocalFactory),
                Value::Null,
            ),
            (
                "program",
                Arc::new(ProgramRuntimeFactory::capture(&std::env::temp_dir())),
                if cfg!(windows) {
                    json!({"node":node, "environment":[["SystemRoot",std::env::var("SystemRoot").unwrap()]]})
                } else {
                    json!({"node":node})
                },
            ),
        ] {
            fibers.push(
                runtime
                    .root()
                    .apply(
                        ResolvedFactory::linked(name, "test", UpdateMode::Replayable, factory),
                        config,
                    )
                    .await?,
            );
        }
        let jobs = runtime.root().lookup_local::<JobsContract>().unwrap();
        let scope = jobs
            .acquire_scope(JobScopeId::new("test", ["program"]).unwrap())
            .unwrap();
        Ok(Self {
            runtime,
            fibers,
            jobs,
            scope,
            workspace: tempfile::tempdir().unwrap(),
            bindings: Arc::default(),
        })
    }
    async fn prepare(&self, script: &str, rpc: Arc<dyn ProgramToolDispatcher>) -> AdmittedProgram {
        self.prepare_with_token(script, rpc, CancellationToken::new())
            .await
    }
    fn execution(
        &self,
        cancellation: CancellationToken,
        sandbox: Arc<dyn rsi_sandbox::Sandbox>,
    ) -> ToolExecution {
        let (execution, _) = ToolExecution::from_start(
            "test".into(),
            ToolStart {
                cancellation,
                sandbox,
                policy: ToolExecutionPolicy {
                    mode: SandboxMode::DangerFullAccess,
                    cwd: self.workspace.path().into(),
                    workspace: self.workspace.path().into(),
                },
                job_scope: Some(self.scope.clone()),
                extensions: ToolExecutionExtensions::default()
                    .with(self.bindings.clone())
                    .unwrap(),
            },
        )
        .unwrap();
        execution
    }
    async fn prepare_with_token(
        &self,
        script: &str,
        rpc: Arc<dyn ProgramToolDispatcher>,
        cancellation: CancellationToken,
    ) -> AdmittedProgram {
        let execution = self.execution(
            cancellation,
            self.runtime
                .root()
                .lookup_local::<SandboxContract>()
                .unwrap(),
        );
        let runtime = self
            .runtime
            .root()
            .lookup_local::<ProgramRuntimeContract>()
            .unwrap();
        let process = runtime.prepare_process(&execution).await.unwrap();
        runtime
            .admit(
                script.into(),
                120_000,
                &execution,
                &self.scope,
                rpc,
                process,
            )
            .await
            .unwrap()
    }
    async fn close(self) {
        self.jobs.finalize_scope(&self.scope).await.unwrap();
        for fiber in self.fibers.into_iter().rev() {
            assert!(fiber.dispose().await.is_clean());
        }
    }
}
#[derive(Debug, Default)]
struct Echo;
#[async_trait]
impl ProgramToolDispatcher for Echo {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        tools(["echo"])
    }
    async fn call(
        &self,
        method: String,
        value: Value,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        assert_eq!(method, "echo");
        ToolResult::new(value, vec![], false).map(Arc::new)
    }
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn real_node_frames_large_results_and_keeps_curated_output() {
    let fixture = Fixture::new().await;
    let handler = Arc::new(Echo);
    let retained = Arc::downgrade(&handler);
    let mut program = fixture.prepare("const v = await tools.echo({text:'汉'.repeat(24000)}); ({bytes: Buffer.byteLength(v.value.text), pid: process.pid, inherited: process.env.NODE_OPTIONS ?? null});", handler).await;
    program.start().unwrap();
    let value = tokio::time::timeout(Duration::from_secs(5), program.result())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value["bytes"], 72000);
    assert_eq!(value["inherited"], Value::Null);
    assert!(
        retained.upgrade().is_none(),
        "settled job retained the RPC handler"
    );
    let pid = u32::try_from(value["pid"].as_u64().unwrap()).unwrap();
    assert!(
        !worker_running(pid),
        "result waits for direct child reaping"
    );
    assert_eq!(
        fixture
            .jobs
            .wait(&fixture.scope, program.job_id(), 0, 0)
            .await
            .unwrap()
            .job
            .status,
        JobStatus::Completed
    );
    drop(program);
    fixture.close().await;
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn real_node_routes_concurrent_replies_across_utf8_frame_boundaries() {
    let fixture = Fixture::new().await;
    let mut program = fixture
        .prepare(
            r"
const request = i => ({ i, text: '界'.repeat(i % 2 ? 28000 + i : i) });
const replies = await Promise.all(Array.from({length: 10}, (_, i) => tools.echo(request(i))));
replies.every((row, i) => !row.is_error && row.value.i === i && row.value.text === request(i).text);
",
            Arc::new(Echo),
        )
        .await;
    program.start().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), program.result())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*result, json!(true));
    drop(program);
    fixture.close().await;
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn console_and_stdout_diagnostics_leave_rpc_frames_intact() {
    let fixture = Fixture::new().await;
    let mut program = fixture
        .prepare(
            r"
const logged = console.log('row %d', 7);
console.dir({marker: 42});
const c = await import('node:console');
c.table([{kind: 'entry'}]);
await new Promise(resolve => process.stdout.write(Buffer.from('done'), resolve));
({answer:(await tools.echo({n:6})).value.n, logged:typeof logged})
",
            Arc::new(Echo),
        )
        .await;
    program.start().unwrap();
    assert_eq!(
        *program.result().await.unwrap(),
        json!({"answer":6,"logged":"undefined"})
    );
    let read = fixture
        .jobs
        .wait(&fixture.scope, program.job_id(), 0, 0)
        .await
        .unwrap();
    assert_eq!(read.job.status, JobStatus::Completed);
    let text = String::from_utf8(read.stderr.bytes).unwrap();
    for expected in ["row 7", "marker: 42", "entry", "done"] {
        assert!(text.contains(expected), "missing {expected} in {text:?}");
    }
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn stderr_tail_keeps_whole_stream_coordinates() {
    let fixture = Fixture::new().await;
    let mut program = fixture
        .prepare(
            "await new Promise(resolve => process.stderr.write('x'.repeat(96 * 1024), resolve)); 42;",
            Arc::new(Echo),
        )
        .await;
    program.start().unwrap();
    assert_eq!(*program.result().await.unwrap(), json!(42));
    let read = fixture
        .jobs
        .wait(&fixture.scope, program.job_id(), 0, 0)
        .await
        .unwrap();
    assert_eq!(read.stderr.bytes.len(), 64 * 1024);
    assert_eq!(read.stderr.oldest_offset, 32 * 1024);
    assert_eq!(read.stderr.next_offset, 96 * 1024);
    assert!(read.stderr.lossy);
    drop(program);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn admission_does_not_start_and_cancel_before_latch_never_executes_script() {
    let fixture = Fixture::new().await;
    let mut program = fixture
        .prepare(
            "(await import('node:fs')).writeFileSync('started', 'bad'); 42",
            Arc::new(Echo),
        )
        .await;
    assert!(!fixture.workspace.path().join("started").exists());
    program.cancel();
    assert!(program.start().is_err());
    assert!(
        tokio::time::timeout(Duration::from_secs(2), program.result())
            .await
            .unwrap()
            .is_err()
    );
    assert!(!fixture.workspace.path().join("started").exists());
    fixture.close().await;
}
#[derive(Debug, Default)]
struct Gate {
    entered: Notify,
    joined: CancellationToken,
    effects: std::sync::atomic::AtomicUsize,
}
#[async_trait]
impl ProgramToolDispatcher for Gate {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        tools(["effect", "gate"])
    }
    async fn call(
        &self,
        method: String,
        _: Value,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        if method == "effect" {
            let n = self
                .effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return ToolResult::new(json!(n + 1), vec![], false).map(Arc::new);
        }
        self.entered.notify_one();
        cancellation.cancelled().await;
        self.joined.cancel();
        Err(ToolError::Cancelled)
    }
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn cancellation_joins_admitted_rpc_and_process_before_terminal() {
    use std::sync::atomic::Ordering;
    let mut fixture = Fixture::new().await;
    let gate = Arc::new(Gate::default());
    let mut first = fixture
        .prepare(
            "const retained = (await tools.effect({})).value; retained",
            gate.clone(),
        )
        .await;
    first.start().unwrap();
    assert_eq!(*first.result().await.unwrap(), 1);
    fixture.workspace = tempfile::tempdir().unwrap();
    let mut moved = fixture.prepare("typeof retained", gate.clone()).await;
    moved.start().unwrap();
    assert_eq!(*moved.result().await.unwrap(), "undefined");
    assert_eq!(gate.effects.load(Ordering::SeqCst), 1);

    let mut program = fixture
        .prepare(
            "const partial = (await tools.effect({})).value; await tools.gate({}); partial",
            gate.clone(),
        )
        .await;
    program.start().unwrap();
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    program.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), program.result())
            .await
            .unwrap()
            .is_err()
    );
    assert!(gate.joined.is_cancelled());
    assert_eq!(gate.effects.load(Ordering::SeqCst), 2);
    assert_eq!(
        fixture
            .jobs
            .wait(&fixture.scope, program.job_id(), 0, 0)
            .await
            .unwrap()
            .job
            .status,
        JobStatus::Cancelled
    );
    assert!(program.result().await.is_err());
    let mut next = fixture.prepare("typeof partial", gate.clone()).await;
    next.start().unwrap();
    assert_eq!(*next.result().await.unwrap(), "undefined");
    assert_eq!(gate.effects.load(Ordering::SeqCst), 2);
    fixture.close().await;
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn result_and_rpc_capacity_are_enforced_and_owner_retirement_cancels_unstarted_job() {
    let mut fixture = Fixture::new().await;
    for (script, expected) in [
        ("'x'.repeat(262144)", "result exceeds"),
        (
            "await Promise.all(Array.from({length:11}, () => tools.gate({})))",
            "capacity",
        ),
    ] {
        let mut program = fixture.prepare(script, Arc::new(Gate::default())).await;
        program.start().unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), program.result())
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    let program = fixture.prepare("42", Arc::new(Echo)).await;
    assert!(fixture.fibers.pop().unwrap().dispose().await.is_clean());
    assert!(program.result().await.is_err());
    fixture.close().await;
}

#[derive(Debug)]
struct GatedSandbox {
    inner: Arc<dyn rsi_sandbox::Sandbox>,
    entered: Notify,
    release: Notify,
}
#[async_trait]
impl rsi_sandbox::Sandbox for GatedSandbox {
    async fn workspace_read(
        &self,
        request: rsi_sandbox::WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
        self.inner.workspace_read(request).await
    }
    async fn confine(
        &self,
        request: rsi_sandbox::ProcessRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
        self.entered.notify_one();
        self.release.notified().await;
        self.inner.confine(request).await
    }
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn tool_cancellation_during_confinement_or_after_admission_cannot_launch_node() {
    let fixture = Fixture::new().await;
    let sandbox = Arc::new(GatedSandbox {
        inner: fixture
            .runtime
            .root()
            .lookup_local::<SandboxContract>()
            .unwrap(),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let cancellation = CancellationToken::new();
    let execution = fixture.execution(cancellation.clone(), sandbox.clone());
    let runtime = fixture
        .runtime
        .root()
        .lookup_local::<ProgramRuntimeContract>()
        .unwrap();
    let script = "(await import('node:fs')).writeFileSync('started', 'bad'); 42";
    {
        let preparing = runtime.prepare_process(&execution);
        tokio::pin!(preparing);
        tokio::select! {
            () = sandbox.entered.notified() => {}
            result = &mut preparing => panic!("preparation passed closed confinement: {result:?}"),
        }
        cancellation.cancel();
        sandbox.release.notify_one();
        assert!(preparing.await.is_err());
    }
    assert!(fixture.jobs.list(&fixture.scope).unwrap().is_empty());
    let cancellation = CancellationToken::new();
    let mut program = fixture
        .prepare_with_token(script, Arc::new(Echo), cancellation.clone())
        .await;
    cancellation.cancel();
    assert!(program.start().is_err());
    assert!(
        tokio::time::timeout(Duration::from_secs(2), program.result())
            .await
            .unwrap()
            .is_err()
    );
    assert!(!fixture.workspace.path().join("started").exists());
    fixture.close().await;
}

#[derive(Debug)]
struct UncertainRpc;
#[async_trait]
impl ProgramToolDispatcher for UncertainRpc {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        tools(["effect"])
    }
    async fn call(
        &self,
        _: String,
        _: Value,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        Err(ToolError::OutcomeUnknown)
    }
}
#[derive(Debug)]
struct KnownRefusalRpc(ToolError);
#[async_trait]
impl ProgramToolDispatcher for KnownRefusalRpc {
    fn definitions(&self) -> Arc<[ToolDefinition]> {
        tools(["effect"])
    }
    async fn call(
        &self,
        _: String,
        _: Value,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        Err(self.0.clone())
    }
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn actual_node_can_catch_known_rpc_refusals_and_return_a_curated_result() {
    let fixture = Fixture::new().await;
    for refusal in [
        ToolError::Cancelled,
        ToolError::Capacity,
        ToolError::InvalidInput("known invalid request".into()),
    ] {
        let mut program = fixture
            .prepare(
                "await tools.effect({}).catch(() => 'caught known refusal')",
                Arc::new(KnownRefusalRpc(refusal)),
            )
            .await;
        program.start().unwrap();
        assert_eq!(
            *tokio::time::timeout(Duration::from_secs(5), program.result())
                .await
                .unwrap()
                .unwrap(),
            json!("caught known refusal"),
        );
        let read = fixture
            .jobs
            .wait(&fixture.scope, program.job_id(), 0, 0)
            .await
            .unwrap();
        assert_eq!(read.job.status, JobStatus::Completed);
    }
    fixture.close().await;
}
#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn actual_node_cannot_catch_uncertain_rpc_and_continue() {
    let fixture = Fixture::new().await;
    let mut program = fixture.prepare(
        "try { await tools.effect({}); } catch { (await import('node:fs')).writeFileSync('retried', 'unsafe'); } 'continued';",
        Arc::new(UncertainRpc),
    ).await;
    program.start().unwrap();
    assert_eq!(
        program.result().await.unwrap_err(),
        rsi_agent_program::ProgramError::OutcomeUnknown
    );
    let read = fixture
        .jobs
        .wait(&fixture.scope, program.job_id(), 0, 0)
        .await
        .unwrap();
    assert_eq!(read.job.status, JobStatus::OutcomeUnknown);
    assert!(!fixture.workspace.path().join("retried").exists());
    fixture.close().await;
}

#[tokio::test]
async fn missing_or_non_regular_node_is_rejected_before_job_admission() {
    let root = tempfile::tempdir().unwrap();
    for node in [root.path().to_path_buf(), root.path().join("absent")] {
        let fixture = Fixture::with_node(node).await.unwrap();
        assert!(
            fixture
                .runtime
                .root()
                .lookup_local::<ProgramRuntimeContract>()
                .is_none()
        );
        fixture.close().await;
    }
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn typescript_repl_is_local_to_one_agent_and_workspace_with_no_idle_worker() {
    async fn run(fixture: &Fixture, code: &str) -> Value {
        let mut program = fixture.prepare(code, Arc::new(Echo)).await;
        program.start().unwrap();
        let value = program.result().await.unwrap();
        let pid = u32::try_from(value["pid"].as_u64().unwrap()).unwrap();
        assert!(!worker_running(pid));
        value["answer"].clone()
    }

    let mut fixture = Fixture::new().await;
    let mut invalid = fixture
        .prepare("return await tools.echo({count:41})", Arc::new(Echo))
        .await;
    invalid.start().unwrap();
    assert!(matches!(
        invalid.result().await,
        Err(rsi_agent_program::ProgramError::Failed(message)) if message.to_lowercase().contains("return")
    ));
    let first = run(&fixture, "const item: { count: number } = (await tools.echo({count:41})).value; ({answer:item.count,pid:process.pid})").await;
    assert_eq!(first, 41);
    assert_eq!(
        run(
            &fixture,
            "const {count} = item; ({answer:count + 1,pid:process.pid})"
        )
        .await,
        42
    );
    let mixed = run(&fixture, "const lib = await import('node:fs'); const cyclic = {}; cyclic.same = cyclic; const kept = item.count; ({answer:kept,pid:process.pid})").await;
    assert_eq!(mixed, 41);
    assert_eq!(
        run(
            &fixture,
            "({answer:[kept,typeof lib,typeof cyclic],pid:process.pid})"
        )
        .await,
        json!([41, "undefined", "undefined"])
    );
    assert_eq!(
        run(
            &fixture,
            "const huge = 'x'.repeat(1048000); ({answer:huge.length,pid:process.pid})"
        )
        .await,
        1_048_000
    );
    let larger = format!(
        "/*{}*/ ({{answer:typeof huge,pid:process.pid}})",
        "y".repeat(4096)
    );
    assert_eq!(run(&fixture, &larger).await, "undefined");
    assert_eq!(
        run(&fixture, "const tree = Array.from({length:256}).reduce(acc => [acc], 7); const full = Array(470000).fill(9); ({answer:42,pid:process.pid})").await,
        42
    );
    assert_eq!(
        run(
            &fixture,
            "({answer:[tree.flat(Infinity)[0],full.length,full.at(-1)],pid:process.pid})"
        )
        .await,
        json!([7, 470_000, 9])
    );
    let other = Fixture::new().await;
    assert_eq!(
        run(&other, "({answer:typeof tree,pid:process.pid})").await,
        "undefined"
    );
    other.close().await;
    fixture.workspace = tempfile::tempdir().unwrap();
    assert_eq!(
        run(&fixture, "({answer:typeof tree,pid:process.pid})").await,
        "undefined"
    );
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicit RSI_TEST_NODE and a 512 MiB heap"]
async fn old_space_exhaustion_reaps_worker_and_preserves_the_host() {
    let fixture = Fixture::new().await;
    let mut program = fixture
        .prepare(
            r"
        const fs = await import('node:fs');
        fs.writeFileSync('worker-pid', String(process.pid));
        const heap: number[][] = [];
        for (;;) heap.push(new Array(1_048_576).fill(42))
    ",
            Arc::new(Echo),
        )
        .await;
    program.start().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(45), program.result())
        .await
        .unwrap();
    assert!(result.is_err(), "{result:?}");
    let pid: u32 = std::fs::read_to_string(fixture.workspace.path().join("worker-pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(!worker_running(pid));
    let read = fixture
        .jobs
        .wait(&fixture.scope, program.job_id(), 0, 0)
        .await
        .unwrap();
    assert_eq!(read.job.status, JobStatus::Failed);
    assert!(
        String::from_utf8_lossy(&read.stderr.bytes).contains("heap limit"),
        "{:?}",
        read.job
    );
    drop(program);
    let mut next = fixture
        .prepare("const n: number = 40; n + 2", Arc::new(Echo))
        .await;
    next.start().unwrap();
    assert_eq!(*next.result().await.unwrap(), 42);
    fixture.close().await;
}
