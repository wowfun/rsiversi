use super::*;
use rsi_agent_composition_protocol::{DomainBaseline, DomainCatalog, session_permission_domain};
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, PermissionState, SessionPermission, ToolRejection,
};

#[derive(Debug, Default)]
struct Allow(AtomicUsize);

#[derive(Debug, Default)]
struct CountCalls(AtomicUsize);

#[async_trait]
impl ToolExecutor for CountCalls {
    async fn execute(&self, arguments: Value, _: ToolExecution) -> ToolResultType<ToolResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ToolResult::new(arguments, vec![], false)
    }
}

#[async_trait]
impl Approval for Allow {
    async fn ask(
        &self,
        _: ApprovalRequest,
        _: CancellationToken,
    ) -> rsi_approval_protocol::Result<ApprovalOutcome> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ApprovalOutcome {
            decision: ApprovalDecision::AllowOnce,
            answerer: "fixture".into(),
            reason: None,
        })
    }
}

fn counting_echo(stack: &BaseStack) -> (Arc<CountCalls>, rsi_tools_protocol::ToolLease) {
    let bodies = Arc::new(CountCalls::default());
    let lease = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "echo", json!({"type":"object"})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: bodies.clone(),
        })
        .unwrap();
    (bodies, lease)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_access_denies_only_required_approvals_in_its_session_after_restart() {
    let approval = Arc::new(Allow::default());
    let mut stack = BaseStack::activate_with_answerer(approval.clone()).await;
    let definition = session_permission_domain().unwrap();
    let domains = DomainCatalog::new([definition.registration()]).unwrap();
    let selected = |preset: &str, sandbox, approval| {
        let mut selected = DomainBaseline::new(domains.clone()).unwrap();
        selected
            .apply(
                &domains
                    .bind(&definition)
                    .unwrap()
                    .propose(
                        rsi_agent_session_protocol::DomainRevision::default(),
                        &Some(PermissionState {
                            selection: Some(SessionPermission {
                                preset: preset.into(),
                                sandbox,
                                approval,
                            }),
                            ..PermissionState::default()
                        }),
                    )
                    .unwrap(),
            )
            .unwrap();
        selected
    };
    let full = selected(
        "danger-full-access",
        SandboxMode::DangerFullAccess,
        ApprovalPromptPolicy::Never,
    );
    let restricted = selected(
        "read-only",
        SandboxMode::ReadOnly,
        ApprovalPromptPolicy::Ask,
    );
    *stack.composition.domains.lock().unwrap() = domains;
    let (bodies, lease) = counting_echo(&stack);
    let scripted = Arc::new(LanguageFixture {
        outcomes: Mutex::new(
            [
                "first",
                "other",
                "reopened",
                "safe",
                "restricted",
                "child",
                "global",
            ]
            .into_iter()
            .flat_map(|call_id| {
                [
                    StartOutcome::Stream(tool_calls_script(&[(call_id, "echo", r#"{"value":1}"#)])),
                    StartOutcome::Stream(answer_script()),
                ]
            })
            .collect(),
        ),
        requests: Mutex::default(),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let mut language = stack
        .activate_language("test.language", scripted.clone())
        .await;
    let mut executor = stack.activate_executor("permission").await;
    for (index, (id, required, expected_asks, expected_bodies)) in [
        ("selected", true, 0, 0),
        ("other", true, 1, 1),
        ("selected", true, 1, 1),
        ("safe", false, 1, 2),
        ("restricted", true, 2, 3),
        ("child", true, 2, 3),
        ("global", true, 2, 3),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 2 {
            assert!(executor.dispose().await.is_clean());
            assert!(language.dispose().await.is_clean());
            stack.restart_kernel().await;
            language = stack
                .activate_language("test.language", scripted.clone())
                .await;
            executor = stack.activate_executor("permission-restarted").await;
        }
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let header = header_for_session(id)
            .with_execution_policy(SandboxMode::WorkspaceWrite, required)
            .unwrap();
        let header = if id == "global" {
            let mut wire = serde_json::to_value(header).unwrap();
            wire["settings"]["sandbox"] =
                json!(SessionPermission::standard("danger-full-access").unwrap());
            serde_json::from_value(wire).unwrap()
        } else {
            header
        };
        let session = if index == 2 {
            SubmitSession::Resume(turns.prepare_resume(header.session_id()).await.unwrap())
        } else if id == "child" {
            use rsi_agent_turn_protocol::{CreatePluginChild, PluginChildSource};
            let parent = header_for_session("restricted")
                .with_execution_policy(SandboxMode::WorkspaceWrite, true)
                .unwrap();
            let child = turns
                .create_plugin_child(CreatePluginChild {
                    source: PluginChildSource::Session(Box::new(parent)),
                    directory: None,
                    preset: None,
                    session_id: header.session_id().clone(),
                    task_name: "reader".into(),
                    plugin: "example.reader".into(),
                })
                .await
                .unwrap();
            assert_eq!(child.settings().sandbox(), SandboxMode::ReadOnly);
            let pin = stack
                .composition
                .pin(child.agent_preset_id(), None)
                .await
                .unwrap();
            let prepared = PreparedFreshSession::new(child.clone(), pin.clone()).unwrap();
            let refused = turns
                .submit(SubmitTurn {
                    session: SubmitSession::Fresh(prepared),
                    turn_id: client_turn_id(),
                    text: "echo".into(),
                    model: None,
                    reasoning_effort: None,
                    sandbox: Some(SandboxMode::WorkspaceWrite),
                })
                .await;
            assert!(matches!(
                refused,
                Err(rsi_agent_turn_protocol::TurnError::Invalid(_))
            ));
            SubmitSession::Fresh(PreparedFreshSession::new(child, pin).unwrap())
        } else {
            let pin = stack
                .composition
                .pin(header.agent_preset_id(), None)
                .await
                .unwrap();
            let fresh = PreparedFreshSession::new(header, pin).unwrap();
            SubmitSession::Fresh(match id {
                "other" | "global" => fresh,
                "restricted" => fresh.with_baseline(restricted.clone()).unwrap(),
                _ => fresh.with_baseline(full.clone()).unwrap(),
            })
        };
        let turn = turns
            .submit(SubmitTurn {
                session,
                turn_id: client_turn_id(),
                text: "echo".into(),
                model: None,
                reasoning_effort: None,
                sandbox: None,
            })
            .await
            .unwrap();
        assert_eq!(
            wait_for_outcome(&turns, &turn).await,
            TurnOutcome::Completed
        );
        assert_eq!(approval.0.load(Ordering::SeqCst), expected_asks);
        assert_eq!(bodies.0.load(Ordering::SeqCst), expected_bodies);
        let facts = stack
            .store
            .read_facts(&turn.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        let expected_mode = match id {
            "other" => SandboxMode::WorkspaceWrite,
            "restricted" | "child" => SandboxMode::ReadOnly,
            _ => SandboxMode::DangerFullAccess,
        };
        assert!(facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::TurnAccepted {
            turn_id, sandbox, require_approval, ..
        } if turn_id == &turn.turn_id && *sandbox == expected_mode && *require_approval == required)));
        if matches!(id, "selected" | "child" | "global") {
            assert!(facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::ToolRejected { turn_id,
                rejection: ToolRejection::ApprovalDenied { outcome }, .. } if turn_id == &turn.turn_id && outcome.answerer == "rsi.permission.never")));
        }
    }
    drop(lease);
    stack.dispose(language, executor).await;
}

fn automatic(stack: &BaseStack) -> DomainBaseline {
    let definition = session_permission_domain().unwrap();
    let domains = DomainCatalog::new([definition.registration()]).unwrap();
    let mut baseline = DomainBaseline::new(domains.clone()).unwrap();
    baseline
        .apply(
            &domains
                .bind(&definition)
                .unwrap()
                .propose(
                    rsi_agent_session_protocol::DomainRevision::default(),
                    &Some(PermissionState {
                        auto_review: true,
                        ..PermissionState::default()
                    }),
                )
                .unwrap(),
        )
        .unwrap();
    *stack.composition.domains.lock().unwrap() = domains;
    baseline
}

async fn automatic_turn(stack: &BaseStack, baseline: DomainBaseline) -> SubmitTurn {
    let header = header_for_session("automatic")
        .with_execution_policy(SandboxMode::WorkspaceWrite, true)
        .unwrap();
    let pin = stack
        .composition
        .pin(header.agent_preset_id(), None)
        .await
        .unwrap();
    SubmitTurn {
        session: SubmitSession::Fresh(
            PreparedFreshSession::new(header, pin)
                .unwrap()
                .with_baseline(baseline)
                .unwrap(),
        ),
        turn_id: client_turn_id(),
        text: "echo".into(),
        model: None,
        reasoning_effort: None,
        sandbox: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_starts_durably_and_an_unavailable_reviewer_cannot_invoke_the_tool() {
    let manual = Arc::new(Allow::default());
    let stack = BaseStack::activate_with_answerer(manual.clone()).await;
    let baseline = automatic(&stack);
    let (bodies, lease) = counting_echo(&stack);
    let mut allow = answer_script();
    allow[1] = LanguageEvent::ContentDelta {
        index: 0,
        delta: ContentDelta::Text(r#"{"risk":"low","decision":"allow"}"#.into()),
    };
    let scripted = language_fixture(
        &stack,
        vec![
            StartOutcome::Stream(tool_calls_script(&[
                ("approved", "echo", r#"{"value":1}"#),
                ("offline", "echo", r#"{"value":2}"#),
            ])),
            StartOutcome::Stream(allow),
            StartOutcome::Error(
                AiError::new(
                    ErrorKind::RateLimited,
                    ErrorPhase::Connect,
                    DispatchStatus::NotDispatched,
                    "fixture offline",
                )
                .unwrap(),
            ),
            StartOutcome::Stream(answer_script()),
        ],
    );
    let language = stack
        .activate_language("test.language", scripted.clone())
        .await;
    let executor = stack.activate_executor("reviewer").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let turn = turns
        .submit(automatic_turn(&stack, baseline).await)
        .await
        .unwrap();
    assert_eq!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Completed
    );
    assert_eq!(manual.0.load(Ordering::SeqCst), 0);
    assert_eq!(bodies.0.load(Ordering::SeqCst), 1);
    let facts = stack
        .store
        .read_facts(&turn.session_id, 0, 64, FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    let reviewed = facts
        .iter()
        .filter_map(|f| match f.body() {
            SessionFactBody::ToolReviewStarted { identity, .. } => Some(identity.call_id()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reviewed, ["approved", "offline"]);
    assert!(facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::ToolIntent { identity, approval: Some(outcome), .. }
        if identity.call_id() == "approved" && outcome.answerer == "rsi.permission.auto-review" && outcome.decision == ApprovalDecision::AllowOnce)));
    assert!(facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::ToolRejected { identity, rejection: ToolRejection::ApprovalDenied { outcome }, .. }
        if identity.call_id() == "offline" && outcome.answerer == "rsi.permission.auto-review" && outcome.decision == ApprovalDecision::Deny)));
    {
        let requests = scripted.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        for review in &requests[1..3] {
            assert!(review.tools().is_empty());
            assert_eq!(review.messages().len(), 2);
        }
        assert_complete_tool_groups(requests.last().unwrap());
    }
    drop(lease);
    stack.dispose(language, executor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_auto_review_is_neither_replayed_nor_an_approval_after_restart() {
    let manual = Arc::new(Allow::default());
    let mut stack = BaseStack::activate_with_answerer(manual.clone()).await;
    let baseline = automatic(&stack);
    let (bodies, lease) = counting_echo(&stack);
    let waiting = Arc::new(Notify::new());
    let scripted = language_fixture(
        &stack,
        vec![
            StartOutcome::Stream(tool_calls_script(&[("interrupted", "echo", "{}")])),
            StartOutcome::GatedStream {
                events: answer_script(),
                waiting_after_first: waiting.clone(),
                release: Arc::new(Notify::new()),
            },
        ],
    );
    let language = stack
        .activate_language("test.language", scripted.clone())
        .await;
    let executor = stack.activate_executor("review-interrupt").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let turn = turns
        .submit(automatic_turn(&stack, baseline).await)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(4), waiting.notified())
        .await
        .expect("review not started");
    drop(turns);
    assert!(executor.dispose().await.is_clean());
    stack.restart_kernel().await;
    let executor = stack.activate_executor("review-resume").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    assert!(matches!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Interrupted { .. }
    ));
    assert_eq!(manual.0.load(Ordering::SeqCst), 0);
    assert_eq!(scripted.starts.load(Ordering::SeqCst), 2);
    assert_eq!(bodies.0.load(Ordering::SeqCst), 0);
    drop(lease);
    drop(turns);
    stack.dispose(language, executor).await;
}
