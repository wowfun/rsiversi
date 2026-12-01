//! Self-contained native process extension integration using zero-dependency `minimal-plugin-host.mjs`.
use super::*;
use rsi_agent_composition_protocol::{ContributionKind, ContributionRegistration, DomainCatalog};
use rsi_agent_session_protocol::{ContributionId, ExtensionJournal};

#[tokio::test]
#[ignore = "requires explicit Node executable via RSI_EXTENSION_NODE"]
#[allow(clippy::too_many_lines)]
async fn minimal_plugin_host_commits_paged_and_inline_tools_and_restores_without_replay() {
    let node = std::env::var("RSI_EXTENSION_NODE").expect("explicit RSI_EXTENSION_NODE path");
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
    let callbacks = contributions::install(
        &stack,
        vec![ContributionRegistration::new(
            ContributionId::new("fixture.extension.settlement").unwrap(),
            0,
            ContributionKind::ToolSettlement(adapter.clone()),
        )],
    )
    .await;
    let tool = stack
        .tool_registrar
        .register(ToolRegistration {
            definition,
            output: None,
            executor: adapter.tool("ext_note_write".into()),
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
                "{}",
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
        .activate_language("extension.provider", provider)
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
    assert_eq!(inspected["revision"], 2);
    assert_eq!(inspected["receipts"].as_array().unwrap().len(), 2);

    drop((tool, callbacks, adapter, connection));
    assert!(executor.dispose().await.is_clean());
    assert!(language.dispose().await.is_clean());
    assert!(extension.dispose().await.is_clean());
    assert!(process.dispose().await.is_clean());
    assert!(stack.runtime.shutdown().await.is_clean());
}
