use async_trait::async_trait;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_sandbox::{
    ConfinedProcess, EnforcementStamp, ProcessRequest, Sandbox, SandboxBackend, SandboxFileSystem,
    SandboxMode, SandboxNetwork, SandboxScratch,
};
use rsi_tools::ToolsFactory;
use rsi_tools_protocol::{
    MAXIMUM_ADMITTED_TOOL_INVOCATIONS, MAXIMUM_REGISTERED_TOOLS, MAXIMUM_TOOL_CATALOGS,
    MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES, MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES, Result,
    RetainedToolFailureKind, RetainedToolResult, ToolArguments, ToolCall, ToolCatalogProvider,
    ToolCatalogProviderContract, ToolDefinition, ToolError, ToolExecution, ToolExecutionExtensions,
    ToolExecutionPolicy, ToolExecutor, ToolRegistration, ToolResult, ToolRuntime, ToolStart,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

#[path = "tools/middleware.rs"]
mod middleware;

#[derive(Debug)]
struct TestSandbox;

#[derive(Debug)]
struct RejectingSandbox;

#[derive(Debug, Default)]
struct ReadSandbox {
    generation: rsi_sandbox::SandboxGeneration,
    calls: AtomicUsize,
}
#[async_trait]
impl Sandbox for ReadSandbox {
    async fn workspace_read(
        &self,
        request: rsi_sandbox::WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        rsi_sandbox::WorkspaceReadScope::new(request, self.generation.clone())
    }
    async fn confine(&self, _: ProcessRequest) -> rsi_sandbox::Result<ConfinedProcess> {
        panic!("workspace reads must not produce a process plan")
    }
}

#[tokio::test]
async fn workspace_read_uses_pinned_tool_policy_without_fabricating_process_enforcement() {
    let sandbox = Arc::new(ReadSandbox::default());
    let root = if cfg!(windows) {
        std::path::PathBuf::from(r"C:\workspace")
    } else {
        std::path::PathBuf::from("/workspace")
    };
    for mode in [
        SandboxMode::ReadOnly,
        SandboxMode::WorkspaceWrite,
        SandboxMode::DangerFullAccess,
    ] {
        let mut start = tool_start(CancellationToken::new());
        start.policy = ToolExecutionPolicy {
            mode,
            cwd: root.join("child"),
            workspace: root.clone(),
        };
        start.sandbox = sandbox.clone();
        let (execution, stamps) = ToolExecution::from_start("read".into(), start).unwrap();
        let scope = execution.workspace_read().await.unwrap();
        assert_eq!(scope.mode(), mode);
        assert_eq!(scope.cwd(), root.join("child"));
        assert_eq!(scope.workspace(), root);
        assert_eq!(scope.generation(), &sandbox.generation);
        assert!(
            stamps
                .attach(ToolResult::new(json!({}), Vec::new(), false).unwrap())
                .unwrap()
                .enforcement
                .is_empty()
        );
        let calls = sandbox.calls.load(Ordering::SeqCst);
        execution.cancellation.cancel();
        assert!(matches!(
            execution.workspace_read().await,
            Err(ToolError::Cancelled)
        ));
        assert_eq!(sandbox.calls.load(Ordering::SeqCst), calls);
    }
}

#[tokio::test]
async fn reviewed_process_is_consumed_once_across_execution_clones() {
    let start = tool_start(CancellationToken::new());
    let (context, _) = ToolExecution::from_start("call".into(), start.clone()).unwrap();
    let exhausted = ToolError::Execution("Tool has no unconsumed prepared process".into());
    assert_eq!(context.take_prepared_process().unwrap_err(), exhausted);

    let process = context
        .prepare_process(
            "fixture",
            async { Ok(("/fixture".into(), Vec::new())) },
            Vec::new(),
        )
        .await
        .unwrap();
    let preparation = rsi_tools_protocol::ToolPreparation::new(
        context,
        rsi_tools_protocol::ToolPlan::default().with_process(process),
    )
    .unwrap();
    let (execution, stamps) = preparation
        .bind(start)
        .unwrap()
        .admit("call".into())
        .unwrap();
    let plan = execution.clone().take_prepared_process().unwrap();
    assert_eq!(execution.take_prepared_process().unwrap_err(), exhausted);
    drop(execution);
    let result = stamps
        .attach(ToolResult::new(json!({}), Vec::new(), false).unwrap())
        .unwrap();
    assert_eq!(result.enforcement, [plan.enforcement().clone()]);
}

#[tokio::test]
async fn settling_with_a_retained_execution_preserves_stamp_capacity_and_evidence() {
    use rsi_tools_protocol::MAXIMUM_TOOL_ENFORCEMENT_STAMPS;

    let (execution, stamps) =
        ToolExecution::from_start("call".into(), tool_start(CancellationToken::new())).unwrap();
    let confine = || execution.confine("/fixture".into(), Vec::new());
    for _ in 1..MAXIMUM_TOOL_ENFORCEMENT_STAMPS {
        confine().await.unwrap();
    }
    let result = stamps
        .attach(ToolResult::new(json!({}), Vec::new(), false).unwrap())
        .unwrap();
    confine().await.unwrap();
    assert!(matches!(confine().await, Err(ToolError::Execution(_))));
    assert_eq!(
        result.enforcement.len(),
        MAXIMUM_TOOL_ENFORCEMENT_STAMPS - 1
    );
}

#[async_trait]
impl Sandbox for TestSandbox {
    async fn workspace_read(
        &self,
        request: rsi_sandbox::WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
        Err(rsi_sandbox::SandboxError::Unsupported(request.mode))
    }
    async fn confine(&self, request: ProcessRequest) -> rsi_sandbox::Result<ConfinedProcess> {
        Ok(ConfinedProcess {
            owner: None,
            stdio: rsi_sandbox::ProcessStdio::Pipes,
            program: request.program,
            arguments: request.arguments.into_iter().map(Into::into).collect(),
            cwd: request.cwd,
            stamp: EnforcementStamp {
                extra_workspaces: vec![],
                requested: request.mode,
                backend: SandboxBackend::Unconfined,
                workspace: request.workspace,
                filesystem: SandboxFileSystem::Unconfined,
                scratch: SandboxScratch::Host,
                network: SandboxNetwork::Host,
            },
        })
    }
}

#[async_trait]
impl Sandbox for RejectingSandbox {
    async fn workspace_read(
        &self,
        request: rsi_sandbox::WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
        Err(rsi_sandbox::SandboxError::Unsupported(request.mode))
    }
    async fn confine(&self, request: ProcessRequest) -> rsi_sandbox::Result<ConfinedProcess> {
        Err(rsi_sandbox::SandboxError::Unsupported(request.mode))
    }
}

fn tool_start(cancellation: CancellationToken) -> ToolStart {
    ToolStart {
        cancellation,
        policy: ToolExecutionPolicy {
            mode: SandboxMode::DangerFullAccess,
            cwd: "/workspace".into(),
            workspace: "/workspace".into(),
        },
        sandbox: Arc::new(TestSandbox),
        job_scope: None,
        extensions: ToolExecutionExtensions::default(),
    }
}

#[derive(Debug)]
struct BlockingTool {
    entered: Arc<Notify>,
}

#[async_trait]
impl ToolExecutor for BlockingTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> Result<ToolResult> {
        self.entered.notify_one();
        execution.cancellation.cancelled().await;
        let _ = arguments;
        Err(ToolError::Cancelled)
    }
}

#[derive(Debug)]
struct EchoTool;

#[derive(Debug)]
struct RecursivePanicPayload;

impl Drop for RecursivePanicPayload {
    fn drop(&mut self) {
        panic!("panic payload destructor panicked");
    }
}

#[derive(Debug)]
struct RecursivePanicTool;

#[async_trait]
impl ToolExecutor for RecursivePanicTool {
    async fn execute(
        &self,
        _arguments: ToolArguments,
        _execution: ToolExecution,
    ) -> Result<ToolResult> {
        std::panic::panic_any(RecursivePanicPayload)
    }
}

#[derive(Debug)]
struct ConfineTool;

#[async_trait]
impl ToolExecutor for EchoTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _execution: ToolExecution,
    ) -> Result<ToolResult> {
        ToolResult::new(arguments.into_value(), vec![], false)
    }
}

#[async_trait]
impl ToolExecutor for ConfineTool {
    async fn execute(
        &self,
        _arguments: ToolArguments,
        execution: ToolExecution,
    ) -> Result<ToolResult> {
        execution
            .confine("/bin/sh".into(), vec![])
            .await
            .map(|_| unreachable!("rejecting sandbox cannot return a plan"))
    }
}

#[derive(Debug)]
struct StubbornTool {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

#[derive(Debug)]
struct AdmissionHoldingTool {
    entered: Arc<AtomicUsize>,
    entered_changed: Arc<Notify>,
    release: Arc<Semaphore>,
}

#[async_trait]
impl ToolExecutor for AdmissionHoldingTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _execution: ToolExecution,
    ) -> Result<ToolResult> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        self.entered_changed.notify_waiters();
        let permit = self
            .release
            .acquire()
            .await
            .expect("test release semaphore remains open");
        permit.forget();
        ToolResult::new(arguments.into_value(), vec![], false)
    }
}

async fn wait_for_entered(entered: &AtomicUsize, changed: &Notify, expected: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let notified = changed.notified();
            tokio::pin!(notified);
            let _already_notified = notified.as_mut().enable();
            if entered.load(Ordering::SeqCst) >= expected {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("Tool test body did not enter within 5 seconds");
}

#[async_trait]
impl ToolExecutor for StubbornTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _execution: ToolExecution,
    ) -> Result<ToolResult> {
        self.entered.notify_one();
        self.release.notified().await;
        ToolResult::new(arguments.into_value(), vec![], false)
    }
}

fn invoke(id: &str, call: ToolCall) -> rsi_tools_protocol::ToolInvocation {
    rsi_tools_protocol::ToolInvocation::new(id, call).unwrap()
}

async fn activated() -> (rsi_meta::FiberHandle, Arc<dyn ToolCatalogProvider>) {
    activated_with(Value::Null).await
}

async fn activated_with(config: Value) -> (rsi_meta::FiberHandle, Arc<dyn ToolCatalogProvider>) {
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.tools",
                "test",
                UpdateMode::Replayable,
                Arc::new(ToolsFactory),
            ),
            config,
        )
        .await
        .unwrap();
    let provider = runtime
        .root()
        .lookup_local::<ToolCatalogProviderContract>()
        .unwrap();
    (fiber, provider)
}

fn seal(
    provider: &Arc<dyn ToolCatalogProvider>,
    registrations: Vec<ToolRegistration>,
) -> Arc<dyn ToolRuntime> {
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let lease =
        (!registrations.is_empty()).then(|| registrar.register_batch(registrations).unwrap());
    let tools = stage.seal().unwrap();
    drop(lease);
    tools
}

fn echo_registration(name: &str) -> ToolRegistration {
    ToolRegistration {
        output: None,
        definition: ToolDefinition::new(name, "echo", true.into()).unwrap(),
        run_policy: rsi_tools_protocol::ToolRunPolicy::execution(std::time::Duration::from_secs(1)),
        executor: Arc::new(EchoTool),
    }
}

#[tokio::test]
async fn output_catalog_admission_is_atomic_and_withdrawal_releases_its_budget() {
    use rsi_tools_protocol::ToolOutputDeclaration;
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let output = ToolOutputDeclaration::new(
        "fixture.large",
        1,
        json!({"type":"object","description":"a".repeat(60 * 1024)}),
    )
    .unwrap();
    let registration = |name: &str| {
        let mut registration = echo_registration(name);
        registration.output = Some(output.clone());
        registration
    };
    let count = MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES / output.encoded_len();
    let first = registrar
        .register_batch(
            (0..count)
                .map(|i| registration(&format!("old-{i}")))
                .collect(),
        )
        .unwrap();
    assert!(matches!(
        registrar.register_batch(vec![
            echo_registration("must-not-leak"),
            registration("overflow")
        ]),
        Err(ToolError::Capacity)
    ));
    drop(first);
    let second = registrar.register_batch(vec![registration("new")]).unwrap();
    let tools = stage.seal().unwrap();
    drop(second);
    assert_eq!(
        tools.definition("new"),
        tools.definitions().into_iter().next()
    );
    assert_eq!(
        tools.scheduling("new"),
        tools
            .definition("new")
            .map(|definition| definition.scheduling())
    );
    assert!(tools.scheduling("old-0").is_none());
    assert!(tools.definition("old-0").is_none());
    assert!(tools.definition("must-not-leak").is_none());
    assert_eq!(
        tools
            .definitions()
            .iter()
            .map(rsi_tools_protocol::ToolDefinition::name)
            .collect::<Vec<_>>(),
        ["new"]
    );
    assert_eq!(
        tools
            .output_declarations()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["new"]
    );
    assert_eq!(tools.output_declarations()["new"], output);
    drop(tools);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn sealed_catalog_is_an_immutable_exact_authority_snapshot() {
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let _lease = registrar
        .register_batch(vec![echo_registration("before-seal")])
        .unwrap();
    let tools = stage.seal().unwrap();

    assert_eq!(
        tools
            .definitions()
            .into_iter()
            .map(|definition| definition.name().to_owned())
            .collect::<Vec<_>>(),
        vec!["before-seal"]
    );
    assert!(matches!(
        registrar.register(echo_registration("after-seal")),
        Err(ToolError::Sealed)
    ));
    assert_eq!(tools.definitions()[0].name(), "before-seal");

    drop(tools);
    drop(registrar);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn sealing_after_provider_shutdown_fails_without_reentering_the_provider_lock() {
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let _lease = registrar
        .register(echo_registration("unpublished"))
        .unwrap();
    drop(provider);
    assert!(fiber.dispose().await.is_clean());

    let (settled, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        settled.send(stage.seal()).unwrap();
    });
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("seal must not deadlock while abandoning a stopped provider stage");
    assert!(matches!(result, Err(ToolError::ShuttingDown)));
}

#[tokio::test]
async fn retiring_a_registration_lease_after_seal_cannot_mutate_the_catalog() {
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let lease = registrar.register(echo_registration("published")).unwrap();
    let tools = stage.seal().unwrap();

    lease.retire().unwrap();
    assert_eq!(
        tools
            .definitions()
            .into_iter()
            .map(|definition| definition.name().to_owned())
            .collect::<Vec<_>>(),
        ["published"]
    );
    let prepared = tools
        .prepare(invoke(
            "published-effect",
            ToolCall {
                id: "published-call".into(),
                name: "published".into(),
                arguments: json!({"authority":"catalog"}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    assert_eq!(
        prepared
            .start(tool_start(CancellationToken::new()))
            .await
            .unwrap()
            .value,
        json!({"authority":"catalog"})
    );
    tools.commit(&identity).unwrap();

    drop(tools);
    drop(registrar);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn retiring_a_registration_lease_withdraws_its_batch_while_the_stage_is_open() {
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let lease = registrar
        .register_batch(vec![
            echo_registration("withdrawn-a"),
            echo_registration("withdrawn-b"),
        ])
        .unwrap();

    lease.retire().unwrap();
    let replacement = registrar
        .register(echo_registration("withdrawn-a"))
        .expect("open-stage retirement must release the exact names");
    let tools = stage.seal().unwrap();
    assert_eq!(
        tools
            .definitions()
            .into_iter()
            .map(|definition| definition.name().to_owned())
            .collect::<Vec<_>>(),
        ["withdrawn-a"]
    );
    assert!(matches!(
        tools.prepare(invoke("withdrawn-effect",
            ToolCall {
                id: "withdrawn-call".into(),
                name: "withdrawn-b".into(),
                arguments: json!({}).try_into().unwrap(),
            })),
        Err(ToolError::Unknown(name)) if name == "withdrawn-b"
    ));

    drop(replacement);
    drop(tools);
    drop(registrar);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn batch_registration_is_atomic_and_abandoned_stages_publish_nothing() {
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    let existing = registrar
        .register_batch(vec![echo_registration("existing")])
        .unwrap();
    assert!(matches!(
        registrar.register_batch(vec![
            echo_registration("candidate"),
            echo_registration("existing"),
        ]),
        Err(ToolError::Duplicate(name)) if name == "existing"
    ));
    drop(existing);
    let tools = stage.seal().unwrap();
    assert!(tools.definitions().is_empty());

    let abandoned = provider.begin_stage().unwrap();
    let stale_registrar = abandoned.registrar();
    let _lease = stale_registrar
        .register(echo_registration("unpublished"))
        .unwrap();
    drop(abandoned);
    assert!(matches!(
        stale_registrar.register(echo_registration("late")),
        Err(ToolError::Sealed)
    ));

    drop(stale_registrar);
    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn stale_registrars_do_not_retain_abandoned_catalog_capacity() {
    let (fiber, provider) = activated().await;
    let mut stale_registrars = Vec::with_capacity(MAXIMUM_TOOL_CATALOGS);
    for _ in 0..MAXIMUM_TOOL_CATALOGS {
        let stage = provider.begin_stage().unwrap();
        stale_registrars.push(stage.registrar());
        drop(stage);
    }
    let final_stage = provider
        .begin_stage()
        .expect("abandon must release capacity even while stale registrars escape");

    drop(final_stage);
    drop(stale_registrars);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn independent_catalogs_can_reuse_names_without_schema_or_dispatch_drift() {
    let (fiber, provider) = activated().await;
    let old = seal(&provider, vec![echo_registration("echo")]);
    let new = seal(&provider, vec![echo_registration("echo")]);
    let old_call = old
        .prepare(invoke(
            "old-effect",
            ToolCall {
                id: "old-call".into(),
                name: "echo".into(),
                arguments: json!({"generation":"old"}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let new_call = new
        .prepare(invoke(
            "new-effect",
            ToolCall {
                id: "new-call".into(),
                name: "echo".into(),
                arguments: json!({"generation":"new"}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let old_identity = old_call.identity().clone();
    let new_identity = new_call.identity().clone();
    assert_ne!(old_identity.owner_id(), new_identity.owner_id());
    assert_eq!(
        old_call
            .start(tool_start(CancellationToken::new()))
            .await
            .unwrap()
            .value,
        json!({"generation":"old"})
    );
    assert_eq!(
        new_call
            .start(tool_start(CancellationToken::new()))
            .await
            .unwrap()
            .value,
        json!({"generation":"new"})
    );
    assert!(matches!(
        new.query(&old_identity),
        Err(ToolError::InvalidInput(message)) if message.contains("different catalog generation")
    ));
    assert!(matches!(
        old.commit(&new_identity),
        Err(ToolError::InvalidInput(message)) if message.contains("different catalog generation")
    ));
    old.commit(&old_identity).unwrap();
    new.commit(&new_identity).unwrap();

    drop(old);
    drop(new);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn retained_result_capacity_is_shared_across_catalog_generations() {
    let (fiber, provider) = activated().await;
    let old = seal(&provider, vec![echo_registration("echo")]);
    let new = seal(&provider, vec![echo_registration("echo")]);
    let mut retained = Vec::with_capacity(MAXIMUM_ADMITTED_TOOL_INVOCATIONS);

    for index in 0..MAXIMUM_ADMITTED_TOOL_INVOCATIONS {
        let tools = if index % 2 == 0 { &old } else { &new };
        let prepared = tools
            .prepare(invoke(
                &format!("effect-{index}"),
                ToolCall {
                    id: format!("call-{index}"),
                    name: "echo".into(),
                    arguments: json!({"index":index}).try_into().unwrap(),
                },
            ))
            .unwrap();
        let identity = prepared.identity().clone();
        prepared
            .start(tool_start(CancellationToken::new()))
            .await
            .unwrap();
        retained.push((index % 2, identity));
    }

    let overflow = new
        .prepare(invoke(
            "effect-overflow",
            ToolCall {
                id: "call-overflow".into(),
                name: "echo".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    assert!(matches!(
        overflow.start(tool_start(CancellationToken::new())).await,
        Err(ToolError::Capacity)
    ));

    let (owner, identity) = retained.pop().unwrap();
    (if owner == 0 { &old } else { &new })
        .commit(&identity)
        .unwrap();
    let replacement = new
        .prepare(invoke(
            "effect-replacement",
            ToolCall {
                id: "call-replacement".into(),
                name: "echo".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let replacement_identity = replacement.identity().clone();
    replacement
        .start(tool_start(CancellationToken::new()))
        .await
        .unwrap();
    new.commit(&replacement_identity).unwrap();
    for (owner, identity) in retained {
        (if owner == 0 { &old } else { &new })
            .commit(&identity)
            .unwrap();
    }

    drop(old);
    drop(new);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn catalog_withdrawal_cannot_recycle_admission_owned_by_active_bodies() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(AtomicUsize::new(0));
    let entered_changed = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let mut invocations = Vec::with_capacity(MAXIMUM_ADMITTED_TOOL_INVOCATIONS);

    for index in 0..MAXIMUM_ADMITTED_TOOL_INVOCATIONS {
        let tools = seal(
            &provider,
            vec![ToolRegistration {
                output: None,
                definition: ToolDefinition::new("hold", "hold admission", true.into()).unwrap(),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_mins(10),
                ),
                executor: Arc::new(AdmissionHoldingTool {
                    entered: Arc::clone(&entered),
                    entered_changed: Arc::clone(&entered_changed),
                    release: Arc::clone(&release),
                }),
            }],
        );
        let prepared = tools
            .prepare(invoke(
                &format!("held-effect-{index}"),
                ToolCall {
                    id: format!("held-call-{index}"),
                    name: "hold".into(),
                    arguments: json!({"index":index}).try_into().unwrap(),
                },
            ))
            .unwrap();
        invocations.push(tokio::spawn(
            prepared.start(tool_start(CancellationToken::new())),
        ));
        wait_for_entered(&entered, &entered_changed, index + 1).await;
        drop(tools);
    }

    let overflow_tools = seal(&provider, vec![echo_registration("echo")]);
    let overflow = overflow_tools
        .prepare(invoke(
            "overflow-effect",
            ToolCall {
                id: "overflow-call".into(),
                name: "echo".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    assert_eq!(
        overflow.start(tool_start(CancellationToken::new())).await,
        Err(ToolError::Capacity)
    );

    release.add_permits(1);
    invocations
        .remove(0)
        .await
        .expect("first held invocation task")
        .expect("body result remains authoritative after catalog withdrawal");

    let replacement = overflow_tools
        .prepare(invoke(
            "replacement-effect",
            ToolCall {
                id: "replacement-call".into(),
                name: "echo".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let replacement_identity = replacement.identity().clone();
    replacement
        .start(tool_start(CancellationToken::new()))
        .await
        .unwrap();
    overflow_tools.commit(&replacement_identity).unwrap();

    release.add_permits(invocations.len());
    for invocation in invocations {
        invocation
            .await
            .expect("held invocation task")
            .expect("late body result");
    }

    drop(overflow_tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn retained_wait_observes_settlement_without_an_unrelated_notification() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("stubborn", "stubborn", true.into()).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(1),
            ),
            executor: Arc::new(StubbornTool {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            }),
        }],
    );
    let prepared = tools
        .prepare(invoke(
            "effect-wait",
            ToolCall {
                id: "call-wait".into(),
                name: "stubborn".into(),
                arguments: json!({"settled":true}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    let caller = tokio::spawn(prepared.start(tool_start(CancellationToken::new())));
    entered.notified().await;
    caller.abort();
    let waiter = tokio::spawn({
        let tools = Arc::clone(&tools);
        let identity = identity.clone();
        async move { tools.wait(&identity, CancellationToken::new()).await }
    });
    tokio::task::yield_now().await;

    release.notify_one();
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        RetainedToolResult::Returned(_)
    ));
    tools.commit(&identity).unwrap();

    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn dropping_a_catalog_reclaims_settled_and_late_retained_results() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(Notify::new());
    let old = seal(
        &provider,
        vec![
            echo_registration("echo"),
            ToolRegistration {
                output: None,
                definition: ToolDefinition::new("blocking", "blocking", true.into()).unwrap(),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: Arc::new(BlockingTool {
                    entered: Arc::clone(&entered),
                }),
            },
        ],
    );
    let settled = old
        .prepare(invoke(
            "old-settled-effect",
            ToolCall {
                id: "old-settled-call".into(),
                name: "echo".into(),
                arguments: json!({"generation":"old"}).try_into().unwrap(),
            },
        ))
        .unwrap();
    settled
        .start(tool_start(CancellationToken::new()))
        .await
        .unwrap();
    let active = old
        .prepare(invoke(
            "old-active-effect",
            ToolCall {
                id: "old-active-call".into(),
                name: "blocking".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let active = tokio::spawn(active.start(tool_start(CancellationToken::new())));
    entered.notified().await;

    drop(old);
    assert!(matches!(active.await.unwrap(), Err(ToolError::Cancelled)));

    let current = seal(&provider, vec![echo_registration("echo")]);
    let mut identities = Vec::with_capacity(MAXIMUM_ADMITTED_TOOL_INVOCATIONS);
    for index in 0..MAXIMUM_ADMITTED_TOOL_INVOCATIONS {
        let prepared = current
            .prepare(invoke(
                &format!("current-effect-{index}"),
                ToolCall {
                    id: format!("current-call-{index}"),
                    name: "echo".into(),
                    arguments: json!({"index":index}).try_into().unwrap(),
                },
            ))
            .unwrap();
        identities.push(prepared.identity().clone());
        prepared
            .start(tool_start(CancellationToken::new()))
            .await
            .unwrap();
    }
    for identity in identities {
        current.commit(&identity).unwrap();
    }

    drop(current);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn sandbox_rejection_remains_structured_across_tool_execution() {
    let (fiber, provider) = activated().await;
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("confine", "confine", true.into()).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(1),
            ),
            executor: Arc::new(ConfineTool),
        }],
    );
    let prepared = tools
        .prepare(invoke(
            "effect-1",
            ToolCall {
                id: "call-1".into(),
                name: "confine".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let mut start = tool_start(CancellationToken::new());
    start.policy.mode = SandboxMode::ReadOnly;
    start.sandbox = Arc::new(RejectingSandbox);
    assert_eq!(
        prepared.start(start).await,
        Err(ToolError::Sandbox(rsi_sandbox::SandboxError::Unsupported(
            SandboxMode::ReadOnly
        )))
    );

    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn dropping_a_catalog_withdraws_prepared_calls_and_cancels_admitted_calls() {
    let (fiber, provider) = activated().await;
    let prepared_tools = seal(&provider, vec![echo_registration("echo")]);
    let prepared = prepared_tools
        .prepare(invoke(
            "prepared-effect",
            ToolCall {
                id: "prepared-call".into(),
                name: "echo".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    drop(prepared_tools);
    assert_eq!(
        prepared.start(tool_start(CancellationToken::new())).await,
        Err(ToolError::Withdrawn("echo".into()))
    );

    let entered = Arc::new(Notify::new());
    let active_tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("wait", "wait", true.into()).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(10),
            ),
            executor: Arc::new(BlockingTool {
                entered: entered.clone(),
            }),
        }],
    );
    let active = active_tools
        .prepare(invoke(
            "active-effect",
            ToolCall {
                id: "active-call".into(),
                name: "wait".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let invocation =
        tokio::spawn(async move { active.start(tool_start(CancellationToken::new())).await });
    entered.notified().await;
    drop(active_tools);
    assert_eq!(invocation.await.unwrap(), Err(ToolError::Cancelled));

    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn catalog_bounds_tool_count_and_per_call_timeout_before_seal() {
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    for deadline in [std::time::Duration::ZERO, std::time::Duration::MAX] {
        assert!(
            registrar
                .register(ToolRegistration {
                    output: None,
                    definition: ToolDefinition::new("invalid-deadline", "", json!({})).unwrap(),
                    run_policy: rsi_tools_protocol::ToolRunPolicy::execution(deadline),
                    executor: Arc::new(EchoTool),
                })
                .is_err()
        );
    }
    let registrations = (0..MAXIMUM_REGISTERED_TOOLS)
        .map(|index| echo_registration(&format!("tool-{index}")))
        .collect();
    let _lease = registrar.register_batch(registrations).unwrap();
    assert!(
        registrar
            .register(echo_registration("tool-overflow"))
            .is_err()
    );
    let tools = stage.seal().unwrap();
    assert_eq!(tools.definitions().len(), MAXIMUM_REGISTERED_TOOLS);

    drop(tools);
    drop(registrar);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(start_paused = true)]
async fn timeout_is_retained_until_the_orchestrator_commits_it() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(Notify::new());
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new(
                "wait",
                "wait until cancelled",
                json!({"type":"object"}),
            )
            .unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_millis(100),
            ),
            executor: Arc::new(BlockingTool {
                entered: entered.clone(),
            }),
        }],
    );
    let prepared = tools
        .prepare(invoke(
            "turn-1:effect-1",
            ToolCall {
                id: "call-1".into(),
                name: "wait".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    let invocation =
        tokio::spawn(async move { prepared.start(tool_start(CancellationToken::new())).await });
    entered.notified().await;
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);
    tokio::time::advance(std::time::Duration::from_millis(100)).await;
    assert_eq!(invocation.await.unwrap(), Err(ToolError::Timeout));
    assert!(matches!(
        tools.query(&identity).unwrap(),
        RetainedToolResult::Failed(failure)
            if failure.kind == RetainedToolFailureKind::Timeout
    ));
    tools.commit(&identity).unwrap();
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Absent);

    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(start_paused = true)]
async fn automatic_tools_without_deadlines_and_long_deadlines_do_not_gain_a_600_second_timer() {
    use rsi_tools_protocol::{ToolInteraction, ToolProgramRole, ToolRunPolicy};
    use std::time::Duration;
    let (fiber, provider) = activated().await;
    for deadline in [None, Some(Duration::from_mins(15))] {
        let entered = Arc::new(Notify::new());
        let tools = seal(
            &provider,
            vec![ToolRegistration {
                output: None,
                definition: ToolDefinition::new("wait", "wait", json!({}))
                    .unwrap()
                    .with_program_role(ToolProgramRole::Callable),
                run_policy: ToolRunPolicy {
                    interaction: ToolInteraction::Automatic,
                    deadline,
                },
                executor: Arc::new(BlockingTool {
                    entered: entered.clone(),
                }),
            }],
        );
        let prepared = tools
            .prepare(invoke(
                "effect",
                ToolCall {
                    id: "call".into(),
                    name: "wait".into(),
                    arguments: json!({}).try_into().unwrap(),
                },
            ))
            .unwrap();
        let identity = prepared.identity().clone();
        let stop = CancellationToken::new();
        let start = tool_start(stop.clone());
        let invocation = tokio::spawn(async move { prepared.start(start).await });
        entered.notified().await;
        tokio::time::advance(Duration::from_millis(600_001)).await;
        assert!(!invocation.is_finished());
        assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);
        if deadline.is_some() {
            tokio::time::advance(Duration::from_mins(5)).await;
            assert_eq!(invocation.await.unwrap(), Err(ToolError::Timeout));
        } else {
            stop.cancel();
            assert_eq!(invocation.await.unwrap(), Err(ToolError::Cancelled));
        }
        tools.commit(&identity).unwrap();
    }
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(start_paused = true)]
async fn deadline_cancels_then_joins_and_preserves_a_non_cancelled_settled_result() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("settle", "settle", json!({})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_micros(250),
            ),
            executor: Arc::new(StubbornTool {
                entered: entered.clone(),
                release: release.clone(),
            }),
        }],
    );
    let prepared = tools
        .prepare(invoke(
            "effect",
            ToolCall {
                id: "call".into(),
                name: "settle".into(),
                arguments: json!({"completed":true}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    let invocation =
        tokio::spawn(async move { prepared.start(tool_start(CancellationToken::new())).await });
    entered.notified().await;
    tokio::time::advance(std::time::Duration::from_millis(5)).await;
    assert!(!invocation.is_finished());
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);
    release.notify_one();
    assert_eq!(
        invocation.await.unwrap().unwrap().value,
        json!({"completed":true})
    );
    assert!(matches!(
        tools.query(&identity).unwrap(),
        RetainedToolResult::Returned(_)
    ));
    tools.commit(&identity).unwrap();
    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test(start_paused = true)]
async fn human_interaction_waits_beyond_execution_timeout_and_cancels_quiescently() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(Notify::new());
    let stage = provider.begin_stage().unwrap();
    let registrar = stage.registrar();
    assert!(
        registrar
            .register(ToolRegistration {
                output: None,
                definition: ToolDefinition::new("invalid-human", "", json!({})).unwrap(),
                run_policy: rsi_tools_protocol::ToolRunPolicy::human_interaction(),
                executor: Arc::new(EchoTool),
            })
            .is_err()
    );
    let _lease = registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("human", "wait", json!({"type":"object"}))
                .unwrap()
                .with_scheduling(rsi_tools_protocol::ToolScheduling::ExclusiveFinal),
            run_policy: rsi_tools_protocol::ToolRunPolicy::human_interaction(),
            executor: Arc::new(BlockingTool {
                entered: entered.clone(),
            }),
        })
        .unwrap();
    let tools = stage.seal().unwrap();
    let prepared = tools
        .prepare(invoke(
            "human-effect",
            ToolCall {
                id: "human-call".into(),
                name: "human".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    let cancellation = CancellationToken::new();
    let start = tool_start(cancellation.clone());
    let invocation = tokio::spawn(async move { prepared.start(start).await });
    entered.notified().await;
    tokio::time::advance(std::time::Duration::from_hours(24)).await;
    assert!(!invocation.is_finished());
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);
    cancellation.cancel();
    assert_eq!(invocation.await.unwrap(), Err(ToolError::Cancelled));
    assert!(
        matches!(tools.query(&identity).unwrap(), RetainedToolResult::Failed(failure) if failure.kind == RetainedToolFailureKind::Cancelled)
    );
    tools.commit(&identity).unwrap();
    drop(tools);
    drop(registrar);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn recursive_panic_payload_destruction_cannot_abandon_settlement() {
    let (fiber, provider) = activated().await;
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("panic", "panic", true.into()).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(1),
            ),
            executor: Arc::new(RecursivePanicTool),
        }],
    );
    let prepared = tools
        .prepare(invoke(
            "effect-recursive-panic",
            ToolCall {
                id: "call-recursive-panic".into(),
                name: "panic".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();

    assert!(matches!(
        prepared.start(tool_start(CancellationToken::new())).await,
        Err(ToolError::Execution(message)) if message.contains("panicked")
    ));
    assert!(matches!(
        tools.query(&identity).unwrap(),
        RetainedToolResult::Failed(failure)
            if failure.kind == RetainedToolFailureKind::Execution
    ));
    tools.commit(&identity).unwrap();

    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn canonical_identity_duplicate_start_and_retained_outcome_are_exact() {
    let (fiber, provider) = activated().await;
    let tools = seal(&provider, vec![echo_registration("echo")]);
    let left = tools
        .prepare(invoke(
            "turn-a:effect-1",
            ToolCall {
                id: "same-call".into(),
                name: "echo".into(),
                arguments: json!({"b":[{"z":9_007_199_254_740_993_u64,"a":1},2],"a":1})
                    .try_into()
                    .unwrap(),
            },
        ))
        .unwrap();
    let duplicate = tools
        .prepare(invoke(
            "turn-a:effect-1",
            ToolCall {
                id: "same-call".into(),
                name: "echo".into(),
                arguments: json!({"a":1,"b":[{"a":1,"z":9_007_199_254_740_993_u64},2]})
                    .try_into()
                    .unwrap(),
            },
        ))
        .unwrap();
    let canonical = br#"{"arguments":{"a":1,"b":[{"a":1,"z":9007199254740993},2]},"name":"echo"}"#;
    assert_eq!(
        left.identity().request_sha256(),
        hex::encode(Sha256::digest(canonical))
    );
    assert_eq!(left.identity(), duplicate.identity());
    let independent = tools
        .prepare(invoke(
            "turn-b:effect-1",
            ToolCall {
                id: "same-call".into(),
                name: "echo".into(),
                arguments: json!({"a":1,"b":[{"a":1,"z":9_007_199_254_740_993_u64},2]})
                    .try_into()
                    .unwrap(),
            },
        ))
        .unwrap();
    assert_ne!(left.identity(), independent.identity());
    let identity = left.identity().clone();
    let result = left
        .start(tool_start(CancellationToken::new()))
        .await
        .unwrap();
    assert!(matches!(
        duplicate.start(tool_start(CancellationToken::new())).await,
        Err(ToolError::Execution(message)) if message.contains("already started")
    ));
    let RetainedToolResult::Returned(queried) = tools.query(&identity).unwrap() else {
        panic!("the completed invocation must remain available");
    };
    let RetainedToolResult::Returned(waited) = tools
        .wait(&identity, CancellationToken::new())
        .await
        .unwrap()
    else {
        panic!("waiting must return the same outcome");
    };
    assert!(Arc::ptr_eq(&result, &queried));
    assert!(Arc::ptr_eq(&result, &waited));
    tools.commit(&identity).unwrap();
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Absent);
    assert_eq!(result.value["a"], 1);

    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn precancelled_invocation_never_polls_an_immediately_successful_tool() {
    let (fiber, provider) = activated().await;
    let tools = seal(&provider, vec![echo_registration("echo")]);
    let prepared = tools
        .prepare(invoke(
            "precancelled",
            ToolCall {
                id: "precancelled".into(),
                name: "echo".into(),
                arguments: json!({"value":42}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert!(matches!(
        prepared.start(tool_start(cancellation)).await,
        Err(ToolError::Cancelled)
    ));
    assert!(
        matches!(tools.query(&identity).unwrap(), RetainedToolResult::Failed(failure)
        if failure.kind == RetainedToolFailureKind::Cancelled)
    );
    tools.commit(&identity).unwrap();
    drop((tools, provider));
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn caller_drop_during_native_post_hook_retains_only_the_final_result() {
    #[derive(Debug, Default, Clone)]
    struct Render {
        entered: Arc<Notify>,
        release: Arc<Notify>,
        calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl rsi_tools_protocol::AroundTool for Render {
        async fn execute(
            self: Box<Self>,
            body: rsi_tools_protocol::ToolBody<'_>,
        ) -> Result<ToolResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut result = body.run().await?;
            self.entered.notify_one();
            self.release.notified().await;
            let mut content = result.take_content();
            content.push(rsi_tools_protocol::ToolContent::Text {
                text: "rendered".into(),
            });
            result.replace_content(content)?;
            Ok(result)
        }
    }
    let (fiber, provider) = activated().await;
    let tools = seal(&provider, vec![echo_registration("echo")]);
    let call = ToolCall {
        id: "call".into(),
        name: "echo".into(),
        arguments: json!({"n":9_007_199_254_740_993_u64}).try_into().unwrap(),
    };
    let mut prepared = tools.prepare(invoke("effect", call)).unwrap();
    let identity = prepared.identity().clone();
    let hook = Render::default();
    let start = tool_start(CancellationToken::new());
    *prepared.native_plan().unwrap().continuation = Some(Box::new(hook.clone()));
    let waiter = tokio::spawn(async move { prepared.start(start).await });
    hook.entered.notified().await;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);
    hook.release.notify_one();
    let retained = tools
        .wait(&identity, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tools.query(&identity).unwrap(), retained);
    let RetainedToolResult::Returned(result) = retained else {
        panic!("expected rendered result");
    };
    assert_eq!(result.value, json!({"n":9_007_199_254_740_993_u64}));
    assert_eq!(
        result.content,
        vec![rsi_tools_protocol::ToolContent::Text {
            text: "rendered".into()
        }]
    );
    assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
    tools.commit(&identity).unwrap();
    drop((tools, provider));
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn cancellation_and_dropped_waiters_do_not_abandon_tool_settlement() {
    let (fiber, provider) = activated().await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("stubborn", "stubborn", true.into()).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(10),
            ),
            executor: Arc::new(StubbornTool {
                entered: entered.clone(),
                release: release.clone(),
            }),
        }],
    );
    let prepared = tools
        .prepare(invoke(
            "effect-1",
            ToolCall {
                id: "call-1".into(),
                name: "stubborn".into(),
                arguments: json!({"value":1}).try_into().unwrap(),
            },
        ))
        .unwrap();
    let identity = prepared.identity().clone();
    let cancellation = CancellationToken::new();
    let invocation_cancellation = cancellation.clone();
    let invocation =
        tokio::spawn(async move { prepared.start(tool_start(invocation_cancellation)).await });
    entered.notified().await;
    cancellation.cancel();
    tokio::task::yield_now().await;
    assert!(!invocation.is_finished());
    invocation.abort();
    assert!(invocation.await.unwrap_err().is_cancelled());
    release.notify_one();

    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if matches!(
                tools.query(&identity).unwrap(),
                RetainedToolResult::Returned(_)
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("provider-owned settlement should complete");
    tools.commit(&identity).unwrap();

    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn provider_cleanup_reports_unsettled_noncooperative_tools_within_its_bound() {
    let (fiber, provider) = activated_with(json!({"shutdown_timeout_ms":5})).await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let registration = || ToolRegistration {
        output: None,
        definition: ToolDefinition::new("stubborn", "stubborn", true.into()).unwrap(),
        run_policy: rsi_tools_protocol::ToolRunPolicy::execution(std::time::Duration::from_secs(
            10,
        )),
        executor: Arc::new(StubbornTool {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    };
    let prepare = |tools: &Arc<dyn ToolRuntime>| {
        tools
            .prepare(invoke(
                "effect-1",
                ToolCall {
                    id: "call-1".into(),
                    name: "stubborn".into(),
                    arguments: json!({}).try_into().unwrap(),
                },
            ))
            .unwrap()
    };
    let tools = seal(&provider, vec![registration()]);
    let prepared = prepare(&tools);
    let identity = prepared.identity().clone();
    let invocation = tokio::spawn(prepared.start(tool_start(CancellationToken::new())));
    entered.notified().await;

    let withdrawn = seal(&provider, vec![registration()]);
    let late = tokio::spawn(prepare(&withdrawn).start(tool_start(CancellationToken::new())));
    entered.notified().await;
    drop(withdrawn);
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);

    let report = tokio::time::timeout(std::time::Duration::from_secs(1), fiber.dispose())
        .await
        .expect("provider cleanup must have a finite wait bound");
    assert!(!report.is_clean());
    assert!(
        report.failures()[0]
            .error
            .contains("unsettled work: 2 invocation(s), 0 preparation(s)")
    );
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Pending);

    release.notify_waiters();
    assert_eq!(invocation.await.unwrap().unwrap().value, json!({}));
    assert_eq!(late.await.unwrap().unwrap().value, json!({}));
    assert_eq!(tools.query(&identity).unwrap(), RetainedToolResult::Absent);
    drop(tools);
    drop(provider);
}

#[path = "tools/portable.rs"]
mod portable;

#[tokio::test]
async fn output_catalog_admits_the_exact_encoded_limit() {
    use rsi_tools_protocol::ToolOutputDeclaration;
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let empty = ToolOutputDeclaration::new("fixture", 1, json!({"type":"object","description":""}))
        .unwrap();
    let mut outputs = std::collections::BTreeMap::new();
    let mut registrations = Vec::new();
    let count = MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES.div_ceil(MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES);
    for index in 0..count {
        let name = format!("t{index}");
        let size = if index + 1 == count {
            outputs.insert(name.clone(), empty.clone());
            let base = serde_json::to_vec(&outputs).unwrap().len();
            empty.encoded_len() + MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES - base
        } else {
            MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES
        };
        let output = ToolOutputDeclaration::new(
            "fixture",
            1,
            json!({"type":"object","description":"a".repeat(size - empty.encoded_len())}),
        )
        .unwrap();
        assert_eq!(output.encoded_len(), size);
        outputs.insert(name.clone(), output.clone());
        let mut registration = echo_registration(&name);
        registration.output = Some(output);
        registrations.push(registration);
    }
    assert_eq!(
        serde_json::to_vec(&outputs).unwrap().len(),
        MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES
    );
    let registrar = stage.registrar();
    let last = registrations.pop().unwrap();
    let lease = registrar.register_batch(registrations).unwrap();
    let mut overflow = echo_registration(last.definition.name());
    let length = last.output.as_ref().unwrap().encoded_len() - empty.encoded_len() + 1;
    overflow.output = Some(
        ToolOutputDeclaration::new(
            "fixture",
            1,
            json!({"type":"object","description":"a".repeat(length)}),
        )
        .unwrap(),
    );
    assert!(matches!(
        registrar.register(overflow),
        Err(ToolError::Capacity)
    ));
    let _last = registrar.register(last).unwrap();
    let tools = stage.seal().unwrap();
    drop(lease);
    assert_eq!(tools.output_declarations(), outputs);
    drop(tools);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn program_roles_reject_human_wait_recursion_and_parallel_coordinators() {
    use rsi_tools_protocol::{ToolProgramRole, ToolRunPolicy, ToolScheduling};
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    for (role, scheduling, timeout) in [
        (
            ToolProgramRole::Callable,
            ToolScheduling::ExclusiveFinal,
            ToolRunPolicy::human_interaction(),
        ),
        (
            ToolProgramRole::Coordinator,
            ToolScheduling::ParallelSafe,
            ToolRunPolicy::execution(std::time::Duration::from_secs(1)),
        ),
    ] {
        assert!(
            stage
                .registrar()
                .register(ToolRegistration {
                    output: None,
                    definition: ToolDefinition::new("invalid", "", json!({}))
                        .unwrap()
                        .with_program_role(role)
                        .with_scheduling(scheduling),
                    run_policy: timeout,
                    executor: Arc::new(EchoTool)
                })
                .is_err()
        );
    }
    drop(stage);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn role_lookup_matches_the_sealed_catalog() {
    use rsi_tools_protocol::ToolProgramRole;
    let (fiber, provider) = activated().await;
    let stage = provider.begin_stage().unwrap();
    let mut leases = vec![];
    let expected = [
        ("unavailable", ToolProgramRole::Unavailable),
        ("callable", ToolProgramRole::Callable),
        ("wait", ToolProgramRole::Callable),
        ("coordinator", ToolProgramRole::Coordinator),
    ];
    for (name, role) in expected {
        let mut registration = echo_registration(name);
        registration.definition = registration.definition.with_program_role(role);
        if name == "wait" {
            registration.definition = registration
                .definition
                .with_scheduling(rsi_tools_protocol::ToolScheduling::ExclusiveFinal);
        }
        leases.push(stage.registrar().register(registration).unwrap());
    }
    let tools = stage.seal().unwrap();
    for (name, role) in expected {
        assert_eq!(tools.program_role(name), Some(role));
        assert_eq!(tools.definition(name).unwrap().program_role(), role);
    }
    assert_eq!(tools.program_role("missing"), None);
    drop(leases);
    drop(tools);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn plans_waiting_for_approval_share_the_provider_bound_and_transfer_start_admission() {
    let (fiber, provider) = activated().await;
    let tools = seal(&provider, vec![echo_registration("echo")]);
    let mut held = Vec::new();
    for index in 0..MAXIMUM_ADMITTED_TOOL_INVOCATIONS {
        let id = format!("prepared-{index}");
        let mut prepared = tools
            .prepare(invoke(
                &id,
                ToolCall {
                    id: id.clone(),
                    name: "echo".into(),
                    arguments: json!({}).try_into().unwrap(),
                },
            ))
            .unwrap();
        let start = tool_start(CancellationToken::new());
        assert!(
            prepared
                .prepare_execution(start.clone())
                .await
                .unwrap()
                .is_none()
        );
        held.push((prepared, start));
    }
    let mut overflow = tools
        .prepare(invoke(
            "overflow",
            ToolCall {
                id: "overflow".into(),
                name: "echo".into(),
                arguments: json!({}).try_into().unwrap(),
            },
        ))
        .unwrap();
    assert_eq!(
        overflow
            .prepare_execution(tool_start(CancellationToken::new()))
            .await
            .unwrap_err(),
        ToolError::Capacity
    );
    let (prepared, start) = held.pop().unwrap();
    let identity = prepared.identity().clone();
    prepared.start(start).await.unwrap();
    assert_eq!(
        overflow
            .prepare_execution(tool_start(CancellationToken::new()))
            .await
            .unwrap_err(),
        ToolError::Capacity
    );
    tools.commit(&identity).unwrap();
    overflow
        .prepare_execution(tool_start(CancellationToken::new()))
        .await
        .unwrap();
    drop((overflow, held, tools, provider));
    assert!(fiber.dispose().await.is_clean());
}

#[derive(Debug, Default)]
struct PreparingTool {
    entered: Notify,
    cancelling: Notify,
    release: Notify,
}
#[async_trait]
impl ToolExecutor for PreparingTool {
    async fn prepare(
        &self,
        _: &Value,
        execution: &ToolExecution,
    ) -> Result<rsi_tools_protocol::ToolPlan> {
        self.entered.notify_one();
        execution.cancellation.cancelled().await;
        self.cancelling.notify_one();
        self.release.notified().await;
        Err(ToolError::Cancelled)
    }
    async fn execute(&self, _: ToolArguments, _: ToolExecution) -> Result<ToolResult> {
        panic!("timed-out preparation must not execute a Tool")
    }
}
#[tokio::test(start_paused = true)]
async fn preparation_timeout_waits_for_callback_settlement_without_holding_registry_lock() {
    use futures_util::FutureExt as _;
    use std::time::Duration;
    for deadline in [
        Some(Duration::from_millis(100)),
        None,
        Some(Duration::from_mins(15)),
    ] {
        let cap = deadline
            .unwrap_or(Duration::from_secs(30))
            .min(Duration::from_secs(30));
        let (fiber, provider) = activated().await;
        let body = Arc::new(PreparingTool::default());
        let tools = seal(
            &provider,
            vec![ToolRegistration {
                output: None,
                definition: ToolDefinition::new("prepare", "", json!({})).unwrap(),
                run_policy: rsi_tools_protocol::ToolRunPolicy {
                    interaction: rsi_tools_protocol::ToolInteraction::Automatic,
                    deadline,
                },
                executor: body.clone(),
            }],
        );
        let mut prepared = tools
            .prepare(invoke(
                "preparing",
                ToolCall {
                    id: "preparing".into(),
                    name: "prepare".into(),
                    arguments: json!({}).try_into().unwrap(),
                },
            ))
            .unwrap();
        let work = tokio::spawn(async move {
            prepared
                .prepare_execution(tool_start(CancellationToken::new()))
                .await
        });
        body.entered.notified().await;
        assert_eq!(tools.definitions().len(), 1);
        tokio::time::advance(cap.checked_sub(Duration::from_millis(1)).unwrap()).await;
        tokio::task::yield_now().await;
        assert!(body.cancelling.notified().now_or_never().is_none());
        tokio::time::advance(Duration::from_millis(1)).await;
        body.cancelling.notified().await;
        assert!(!work.is_finished());
        body.release.notify_one();
        assert_eq!(work.await.unwrap().unwrap_err(), ToolError::Timeout);
        drop((body, tools, provider));
        assert!(fiber.dispose().await.is_clean());
    }
}

#[tokio::test]
async fn shutdown_waits_for_explicit_preparation_and_caller_drop_releases_it() {
    for abandon in [false, true] {
        let (fiber, provider) = activated().await;
        let body = Arc::new(PreparingTool::default());
        let tools = seal(
            &provider,
            vec![ToolRegistration {
                output: None,
                definition: ToolDefinition::new("prepare", "", json!({})).unwrap(),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(30),
                ),
                executor: body.clone(),
            }],
        );
        let mut prepared = tools
            .prepare(invoke(
                "preparing",
                ToolCall {
                    id: "preparing".into(),
                    name: "prepare".into(),
                    arguments: json!({}).try_into().unwrap(),
                },
            ))
            .unwrap();
        let work = tokio::spawn(async move {
            prepared
                .prepare_execution(tool_start(CancellationToken::new()))
                .await
        });
        body.entered.notified().await;
        let cleanup = tokio::spawn(async move { fiber.dispose().await });
        body.cancelling.notified().await;
        assert!(!cleanup.is_finished());
        if abandon {
            work.abort();
            assert!(work.await.unwrap_err().is_cancelled());
        } else {
            body.release.notify_one();
            assert_eq!(work.await.unwrap().unwrap_err(), ToolError::Cancelled);
        }
        assert!(cleanup.await.unwrap().is_clean());
    }
}

#[derive(Debug)]
struct ArgumentAllocation(AtomicUsize);
#[async_trait]
impl ToolExecutor for ArgumentAllocation {
    async fn execute(&self, arguments: ToolArguments, _: ToolExecution) -> Result<ToolResult> {
        assert_eq!(
            arguments["large"].as_str().unwrap().as_ptr() as usize,
            self.0.load(Ordering::SeqCst)
        );
        ToolResult::new(json!({}), vec![], false)
    }
}
#[tokio::test]
async fn provider_and_caller_share_the_large_argument_allocation_through_execution() {
    let (fiber, provider) = activated().await;
    let value = Value::String("x".repeat(256 * 1024));
    let pointer = value.as_str().unwrap().as_ptr() as usize;
    let tools = seal(
        &provider,
        vec![ToolRegistration {
            output: None,
            definition: ToolDefinition::new("move", "", json!({})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(30),
            ),
            executor: Arc::new(ArgumentAllocation(AtomicUsize::new(pointer))),
        }],
    );
    let invocation = invoke(
        "move",
        ToolCall {
            id: "move".into(),
            name: "move".into(),
            arguments: Value::Object([("large".into(), value)].into_iter().collect())
                .try_into()
                .unwrap(),
        },
    );
    let prepared = tools.prepare(invocation.clone()).unwrap();
    assert!(invocation.matches(prepared.identity()));
    prepared
        .start(tool_start(CancellationToken::new()))
        .await
        .unwrap();
    assert_eq!(
        invocation.call().arguments["large"]
            .as_str()
            .unwrap()
            .as_ptr() as usize,
        pointer
    );
    drop((tools, provider));
    assert!(fiber.dispose().await.is_clean());
}
