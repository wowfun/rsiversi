//! Self-contained native process extension integration using zero-dependency `minimal-plugin-host.mjs`.
use super::*;
use rsi_agent_composition_protocol::{
    ContributionKind, ContributionRegistration, DomainCatalog, ToolSettlementScope,
};
use rsi_agent_session_protocol::{ContributionId, ExtensionJournal};
use std::path::PathBuf;

#[derive(Debug)]
struct SwappableAdapter(Mutex<Option<Arc<rsi_extension_agent::AgentAdapter>>>);

impl SwappableAdapter {
    fn set(&self, next: Option<Arc<rsi_extension_agent::AgentAdapter>>) {
        *self.0.lock().unwrap() = next;
    }
}

#[async_trait]
impl ToolExecutor for SwappableAdapter {
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let tool = self
            .0
            .lock()
            .unwrap()
            .clone()
            .expect("active generation adapter")
            .tool("ext_note_write".into());
        tool.execute(arguments, execution).await
    }
}

impl rsi_agent_composition_protocol::ToolSettlementContributor for SwappableAdapter {
    fn settle(
        &self,
        context: &rsi_agent_composition_protocol::ToolSettlementContext<'_>,
    ) -> rsi_agent_composition_protocol::ContributionResult<
        rsi_agent_composition_protocol::ToolSettlement,
    > {
        assert!(context.domains.is_empty());
        let inner = self
            .0
            .lock()
            .unwrap()
            .clone()
            .expect("active generation adapter");
        inner.settle(context)
    }
}

fn find_node_executable() -> PathBuf {
    if let Ok(explicit) = std::env::var("RSI_EXTENSION_NODE") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }
    let bin_name = if cfg!(windows) { "node.exe" } else { "node" };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        let nvm_dir = PathBuf::from(home).join(".nvm/versions/node");
        if let Ok(entries) = std::fs::read_dir(nvm_dir) {
            let mut candidates: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path().join("bin/node"))
                .filter(|p| p.is_file())
                .collect();
            candidates.sort();
            if let Some(newest) = candidates.pop() {
                return newest;
            }
        }
    }
    panic!("Node executable not found on RSI_EXTENSION_NODE, PATH, or ~/.nvm/versions/node");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn minimal_plugin_host_commits_paged_and_inline_tools_and_restores_without_replay() {
    let node = find_node_executable();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/minimal-plugin-host.mjs");
    assert!(fixture.is_file());

    let stack = BaseStack::activate().await;
    let process = stack
        .runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "extension-process",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_process_local::ProcessLocalFactory),
            ),
            json!({}),
        )
        .await
        .unwrap();
    #[cfg(windows)]
    let environment =
        std::collections::BTreeMap::from([("SystemRoot", std::env::var("SystemRoot").unwrap())]);
    #[cfg(not(windows))]
    let environment = std::collections::BTreeMap::<String, String>::new();

    let root = tempfile::tempdir().unwrap();
    let extension = stack
        .runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "extension",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_extension::ExtensionFactory::new(Arc::new(
                    rsi_extension::RejectRequests,
                ))),
            ),
            json!({
                "program": node,
                "cwd": root.path(),
                "generation": "self-contained-ext-1",
                "environment": environment,
                "arguments": [fixture, "self-contained-ext-1"],
            }),
        )
        .await
        .unwrap();
    let connection = stack
        .runtime
        .root()
        .lookup_local::<rsi_extension::ExtensionContract>()
        .unwrap();

    let catalog = connection
        .request("agent.catalog", Value::Null, CancellationToken::new())
        .await
        .unwrap();
    let definition: ToolDefinition =
        serde_json::from_value(catalog["tools"][0]["definition"].clone()).unwrap();

    let domain_def = rsi_extension_agent::definition().unwrap();
    let domains = DomainCatalog::new([domain_def.registration()]).unwrap();
    let handle = domains.bind(&domain_def).unwrap();
    *stack.composition.domains.lock().unwrap() = domains;

    let adapter = rsi_extension_agent::AgentAdapter::new(
        connection.clone(),
        stack.store.clone(),
        stack
            .runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnExecutionContract>()
            .unwrap(),
        handle.clone(),
    )
    .unwrap();
    let swappable = Arc::new(SwappableAdapter(Mutex::new(Some(adapter.clone()))));
    let callbacks = contributions::install(
        &stack,
        vec![ContributionRegistration::new(
            ContributionId::new("fixture.extension.settlement").unwrap(),
            0,
            ContributionKind::ToolSettlement(ToolSettlementScope::Retained, swappable.clone()),
        )],
    )
    .await;
    let tool = stack
        .tool_registrar
        .register(ToolRegistration {
            definition,
            output: None,
            executor: swappable.clone(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(15),
            ),
        })
        .unwrap();

    let large_arg = json!({"text": "x".repeat(128 * 1024)}).to_string();
    let provider = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(tool_calls_script(&[(
                "invalid-note",
                "ext_note_write",
                r#"{"text":""}"#,
            )])),
            StartOutcome::Stream(tool_calls_script(&[(
                "paged-note",
                "ext_note_write",
                &large_arg,
            )])),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack
        .activate_language("extension.provider", provider.clone())
        .await;
    let executor = stack.activate_executor("extension-executor").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();

    let submitted = turns
        .submit(SubmitTurn {
            session: stack.fresh(header()).await,
            turn_id: client_turn_id(),
            text: "write external note".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            if let Some(outcome) = turns
                .outcome(&submitted.session_id, &submitted.turn_id)
                .await
                .unwrap()
            {
                break outcome;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed);

    let states = stack
        .store
        .read_domain_states(&submitted.session_id, None, None)
        .await
        .unwrap();
    let journal: ExtensionJournal = handle.decode(&states.states[0].snapshot).unwrap();
    assert_eq!(journal.segments.len(), 1);
    let budget = rsi_api_protocol::ByteBudget::new(1024 * 1024).unwrap();
    let events =
        rsi_extension_agent::restore(stack.store.as_ref(), &journal, || budget.clone().into())
            .await
            .unwrap();
    assert_eq!(events.len(), 2);

    let inspected = connection
        .request(
            "fixture.inspect",
            json!({"session_id": submitted.session_id}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(inspected["revision"], 3);
    assert_eq!(inspected["receipts"].as_array().unwrap().len(), 2);

    // Replace real child-process generation (`self-contained-ext-1` -> `self-contained-ext-2`),
    // verify the new process starts cold (`revision == 0`), restores the 2 committed events from
    // SQLite + CAS without replaying old tools, and commits revision 4!
    swappable.set(None);
    drop((adapter, connection));
    assert!(extension.dispose().await.is_clean());
    let extension = stack
        .runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "extension",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_extension::ExtensionFactory::new(Arc::new(
                    rsi_extension::RejectRequests,
                ))),
            ),
            json!({
                "program": node,
                "cwd": root.path(),
                "generation": "self-contained-ext-2",
                "environment": environment,
                "arguments": [fixture, "self-contained-ext-2"],
            }),
        )
        .await
        .unwrap();
    let connection = stack
        .runtime
        .root()
        .lookup_local::<rsi_extension::ExtensionContract>()
        .unwrap();
    let cold_inspect = connection
        .request(
            "fixture.inspect",
            json!({"session_id": submitted.session_id}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        cold_inspect["revision"], 0,
        "replaced child process must start with empty memory before lazy restore"
    );
    let adapter = rsi_extension_agent::AgentAdapter::new(
        connection.clone(),
        stack.store.clone(),
        stack
            .runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnExecutionContract>()
            .unwrap(),
        handle.clone(),
    )
    .unwrap();
    swappable.set(Some(adapter.clone()));

    // Trigger a mid-transfer load failure on generation 2 first to verify `agent.load.abort`
    // deletes partial session state in the child process, then verify the retry succeeds cleanly!
    connection
        .request(
            "fixture.fail_next_load",
            json!({}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    provider.outcomes.lock().unwrap().extend([
        // First tool attempt fails during `agent.load.events`, triggering `agent.load.abort`!
        StartOutcome::Stream(tool_calls_script(&[(
            "gen2-abort-probe",
            "ext_note_write",
            r#"{"text":"triggers-load-abort"}"#,
        )])),
        // Second tool attempt restores the 2 stored events cleanly and commits note 3!
        StartOutcome::Stream(tool_calls_script(&[(
            "gen2-note",
            "ext_note_write",
            r#"{"text":"after-gen-swap"}"#,
        )])),
        StartOutcome::Stream(answer_script()),
    ]);
    let prepared_abort = turns.prepare_resume(&submitted.session_id).await.unwrap();
    let aborted_turn = turns
        .submit(SubmitTurn {
            session: SubmitSession::Resume(prepared_abort),
            turn_id: client_turn_id(),
            text: "probe load abort on generation 2".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let abort_outcome = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            if let Some(outcome) = turns
                .outcome(&submitted.session_id, &aborted_turn.turn_id)
                .await
                .unwrap()
            {
                break outcome;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(abort_outcome, TurnOutcome::Failed { ref code, .. } if code == "tool.execution"),
        "expected tool.execution failure on simulated load failure, got {abort_outcome:?}"
    );
    let aborted_inspect = connection
        .request(
            "fixture.inspect",
            json!({"session_id": submitted.session_id}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(aborted_inspect["present"], false);
    assert_eq!(aborted_inspect["aborted"], json!([submitted.session_id]));

    let prepared_resume = turns.prepare_resume(&submitted.session_id).await.unwrap();
    let resumed = turns
        .submit(SubmitTurn {
            session: SubmitSession::Resume(prepared_resume),
            turn_id: client_turn_id(),
            text: "write note after generation swap".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let outcome_2 = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            if let Some(outcome) = turns
                .outcome(&submitted.session_id, &resumed.turn_id)
                .await
                .unwrap()
            {
                break outcome;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome_2, TurnOutcome::Completed);

    let gen2_inspect = connection
        .request(
            "fixture.inspect",
            json!({"session_id": submitted.session_id}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(gen2_inspect["revision"], 4);
    assert_eq!(gen2_inspect["events"].as_array().unwrap().len(), 3);
    assert_eq!(
        gen2_inspect["aborted"],
        json!([submitted.session_id]),
        "mid-transfer failure must invoke agent.load.abort before retry succeeds"
    );
    assert_eq!(
        gen2_inspect["receipts"].as_array().unwrap().len(),
        1,
        "generation 2 must execute only the new tool call without replaying Turn 1 tools"
    );

    swappable.set(None);
    drop((tool, swappable));
    assert!(callbacks.dispose().await.is_clean());
    drop((adapter, connection));
    assert!(executor.dispose().await.is_clean());
    assert!(language.dispose().await.is_clean());
    assert!(extension.dispose().await.is_clean());
    assert!(process.dispose().await.is_clean());
    assert!(stack.runtime.shutdown().await.is_clean());
}
