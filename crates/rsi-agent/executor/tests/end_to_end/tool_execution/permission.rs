use super::*;
use rsi_agent_composition_protocol::{DomainBaseline, DomainCatalog, session_permission_domain};
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, PermissionState, SessionPermission, ToolRejection,
};

#[derive(Debug, Default)]
struct Allow(AtomicUsize);

#[derive(Debug, Default)]
struct CountCalls(AtomicUsize, bool);

#[async_trait]
impl ToolExecutor for CountCalls {
    fn read_only(&self) -> bool {
        self.1
    }
    async fn execute(
        &self,
        arguments: ToolArguments,
        _: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ToolResult::new(arguments.into_value(), vec![], false)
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
    counting_tool(stack, false, ToolScheduling::Exclusive)
}

fn counting_tool(
    stack: &BaseStack,
    read_only: bool,
    scheduling: ToolScheduling,
) -> (Arc<CountCalls>, rsi_tools_protocol::ToolLease) {
    let bodies = Arc::new(CountCalls(AtomicUsize::new(0), read_only));
    let lease = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "echo", json!({"type":"object"}))
                .unwrap()
                .with_scheduling(scheduling),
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

use rsi_agent_session_protocol::auto_review::{Decision, Failure, Head};
use rsi_agent_turn_protocol::{
    ModelSupport, ModelSupportContract, ResponseFallback, ResponseFallbackContract,
    ResponseFallbackPrompt, ReviewerRoute,
};
use rsi_settings_protocol::{
    SettingsApply, SettingsContract, SettingsMetadata, SettingsRegistration, SettingsSpec,
    ValidateWith,
};

#[derive(Debug)]
struct Support;
impl ModelSupport for Support {
    fn first_prompt(&self, _: &SessionHeader, _: &TurnId, _: &ModelRef, _: &str) {}
    fn reviewer(&self, _: &SessionHeader, primary: ModelRef) -> Option<ReviewerRoute> {
        Some(ReviewerRoute {
            selection: rsi_agent_session_protocol::ModelSelection {
                model: primary,
                reasoning_effort: None,
            },
            calibration: rsi_ai_protocol::ReviewCalibration::Strict,
        })
    }
}

#[derive(Debug, Default)]
struct Choices {
    answer: Option<bool>,
    prompts: Mutex<Vec<ResponseFallbackPrompt>>,
    hold: std::sync::atomic::AtomicBool,
    entered: Notify,
}
#[async_trait]
impl ResponseFallback for Choices {
    async fn request(&self, prompt: ResponseFallbackPrompt) -> Option<bool> {
        self.prompts.lock().unwrap().push(prompt);
        if self.hold.load(Ordering::Relaxed) {
            self.entered.notify_one();
            std::future::pending::<()>().await;
        }
        self.answer
    }
}

#[derive(Debug)]
struct ReviewServices(Arc<Choices>);
#[async_trait]
impl PluginFactory for ReviewServices {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<ModelSupportContract>(Arc::new(Support))?;
        plan.provide_local::<ResponseFallbackContract>(self.0.clone())
    }
}

async fn enable(
    stack: &mut BaseStack,
    answer: Option<bool>,
) -> (SettingsRegistration, Arc<Choices>) {
    activate_fixture(
        &stack.runtime,
        "test.settings-memory",
        "test",
        Arc::new(rsi_settings_testkit::MemorySettingsProviderFactory::new(
            json!({}),
        )),
    )
    .await;
    activate_fixture(
        &stack.runtime,
        "test.settings",
        "test",
        Arc::new(rsi_settings::SettingsFactory),
    )
    .await;
    let registry = stack
        .runtime
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap();
    let registered = registry
        .register(SettingsSpec {
            namespace: "rsi.auto-review".into(),
            defaults: json!({"enabled":true,"safe_calls":true}),
            base: json!({}),
            metadata: SettingsMetadata {
                applies: SettingsApply::Live,
                description: "Auto".into(),
                schema: json!({"type":"object"}),
                sensitive_fields: vec![],
            },
            validator: Arc::new(ValidateWith(|_: &Value| Ok(()))),
        })
        .unwrap();
    let choices = Arc::new(Choices {
        answer,
        ..Default::default()
    });
    activate_fixture(
        &stack.runtime,
        "test.review-services",
        "review",
        Arc::new(ReviewServices(choices.clone())),
    )
    .await;
    stack.restart_kernel().await;
    (registered, choices)
}

fn automatic(stack: &BaseStack, approval: ApprovalPromptPolicy) -> DomainBaseline {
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
                        selection: Some(SessionPermission {
                            preset: "auto".into(),
                            sandbox: SandboxMode::WorkspaceWrite,
                            approval,
                        }),
                        ..PermissionState::default()
                    }),
                )
                .unwrap(),
        )
        .unwrap();
    *stack.composition.domains.lock().unwrap() = domains;
    baseline
}

async fn automatic_turn(stack: &BaseStack, baseline: DomainBaseline, required: bool) -> SubmitTurn {
    let header = header_for_session("automatic")
        .with_execution_policy(SandboxMode::WorkspaceWrite, required)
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
        text: "Read the file, then edit only the named file.".into(),
        model: None,
        reasoning_effort: None,
        sandbox: None,
    }
}

async fn head(stack: &BaseStack, turn: &SubmittedTurn) -> Head {
    let page = stack
        .store
        .read_domain_states(&turn.session_id, None, Some("rsi.auto-review"))
        .await
        .unwrap();
    Head::from_snapshot(&page.states[0].snapshot).unwrap()
}

fn verdict(entries: &Value) -> StartOutcome {
    StartOutcome::Stream(tool_calls_script(&[(
        "check",
        "verdict",
        &format!(r#"{{"verdicts":{entries}}}"#),
    )]))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_unclassified_tool_gets_one_correction_and_a_pre_start_outcome() {
    let manual = Arc::new(Allow::default());
    let mut stack = BaseStack::activate_with_answerer(manual.clone()).await;
    let (_settings, choices) = enable(&mut stack, Some(false)).await;
    let baseline = automatic(&stack, ApprovalPromptPolicy::Never);
    let (bodies, lease) = counting_echo(&stack);
    let scripted = language_fixture(
        &stack,
        vec![
            StartOutcome::Stream(tool_calls_script(&[("unknown", "echo", "{}")])),
            verdict(&json!([{"index":5,"risk":"low","outcome":"allow"}])),
            verdict(&json!([{"index":1,"risk":"low","outcome":"allow"}])),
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
        .submit(automatic_turn(&stack, baseline, false).await)
        .await
        .unwrap();
    assert_eq!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Completed
    );
    assert_eq!(bodies.0.load(Ordering::SeqCst), 1);
    assert_eq!(manual.0.load(Ordering::SeqCst), 0);
    assert!(choices.prompts.lock().unwrap().is_empty());
    let state = head(&stack, &turn).await;
    assert_eq!((state.segments, state.records), (1, 2));
    assert_eq!(state.outcome.unwrap().badge.decision, Decision::Allowed);
    {
        let requests = scripted.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        use rsi_ai_protocol::{MessageContent, MessageRole};
        let original = requests[1].messages();
        let correction = requests[2].messages().strip_prefix(original).unwrap();
        assert_eq!(
            correction
                .iter()
                .map(rsi_ai_protocol::Message::role)
                .collect::<Vec<_>>(),
            [MessageRole::Assistant, MessageRole::Tool, MessageRole::User]
        );
        assert!(
            matches!(correction[0].content(), [MessageContent::ToolCall(call)] if call.id=="check" && call.name=="verdict")
        );
        assert!(
            matches!(correction[1].content(), [MessageContent::ToolResult {call_id, is_error: true, ..}] if call_id=="check")
        );
        assert!(
            matches!(correction[2].content(), [MessageContent::Text{text}] if text.contains("review feedback") && text.contains("pending call indices"))
        );
        for review in &requests[1..3] {
            assert_eq!(review.tools().len(), 1);
            assert_eq!(review.tools()[0].name(), "verdict");
        }
        assert!(
            serde_json::to_string(&requests[1])
                .unwrap()
                .contains("Read the file")
        );
        assert_complete_tool_groups(requests.last().unwrap());
    }
    drop(lease);
    stack.dispose(language, executor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_retries_an_incomplete_answer_once_without_resetting_provider_retries() {
    let transient = || {
        StartOutcome::Error(
            AiError::new(
                ErrorKind::RateLimited,
                ErrorPhase::Connect,
                DispatchStatus::NotDispatched,
                "retry",
            )
            .unwrap(),
        )
    };
    let partial = || StartOutcome::Stream(answer_script()[..2].to_vec());
    let mut truncated = tool_calls_script(&[("unfinished", "verdict", "{")]);
    *truncated.last_mut().unwrap() = LanguageEvent::Finished {
        reason: FinishReason::MaxTokens,
        replay: None,
    };
    let accepted = || verdict(&json!([{"index":1,"risk":"low","outcome":"allow"}]));
    for (responses, expected) in [
        (
            vec![
                transient(),
                StartOutcome::Stream(answer_script()),
                transient(),
            ],
            Decision::Failed,
        ),
        (vec![partial(), accepted()], Decision::Allowed),
        (
            vec![
                StartOutcome::Error(
                    AiError::new(
                        ErrorKind::EmptyResponse,
                        ErrorPhase::Assemble,
                        DispatchStatus::Dispatched,
                        "empty answer",
                    )
                    .unwrap(),
                ),
                accepted(),
            ],
            Decision::Allowed,
        ),
        (
            vec![StartOutcome::Stream(truncated), accepted()],
            Decision::Allowed,
        ),
        (vec![partial(), partial()], Decision::Failed),
    ] {
        let mut stack = BaseStack::activate().await;
        let (_settings, choices) = enable(&mut stack, None).await;
        let baseline = automatic(&stack, ApprovalPromptPolicy::Never);
        let (bodies, lease) = counting_echo(&stack);
        let mut script = vec![StartOutcome::Stream(tool_calls_script(&[(
            "action", "echo", "{}",
        )]))];
        let attempts = responses.len();
        script.extend(responses);
        script.push(StartOutcome::Stream(answer_script()));
        let mut provider = language_fixture(&stack, script);
        Arc::get_mut(&mut provider).unwrap().retry_policy =
            RetryPolicy::new(1, vec![ErrorKind::RateLimited], 1, 1, 0).unwrap();
        let language = stack
            .activate_language("test.language", provider.clone())
            .await;
        let executor = stack.activate_executor("reviewer").await;
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let turn = turns
            .submit(automatic_turn(&stack, baseline, false).await)
            .await
            .unwrap();
        assert_eq!(
            wait_for_outcome(&turns, &turn).await,
            TurnOutcome::Completed
        );
        let state = head(&stack, &turn).await;
        assert_eq!(state.outcome.unwrap().badge.decision, expected);
        assert_eq!((state.segments, state.records), (1, 2));
        assert_eq!(
            bodies.0.load(Ordering::SeqCst),
            usize::from(expected == Decision::Allowed)
        );
        assert!(choices.prompts.lock().unwrap().is_empty());
        {
            let requests = provider.requests.lock().unwrap();
            assert_eq!(requests.len(), attempts + 2);
            assert_eq!(requests[1], requests[2]);
        }
        drop(lease);
        stack.dispose(language, executor).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_denial_of_call_three_starts_zero_parallel_or_exclusive_siblings() {
    let mut stack = BaseStack::activate().await;
    let (_settings, choices) = enable(&mut stack, Some(true)).await;
    let baseline = automatic(&stack, ApprovalPromptPolicy::Ask);
    let bodies = Arc::new(CountCalls::default());
    let leases = ["read", "write", "run_code"].map(|name| {
        let definition = ToolDefinition::new(name, name, json!({"type":"object"})).unwrap();
        let definition = if name == "run_code" {
            definition.with_program_role(rsi_tools_protocol::ToolProgramRole::Coordinator)
        } else {
            definition.with_scheduling(ToolScheduling::ParallelSafe)
        };
        stack
            .tool_registrar
            .register(ToolRegistration {
                output: None,
                definition,
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: bodies.clone(),
            })
            .unwrap()
    });
    let scripted = language_fixture(
        &stack,
        vec![
            StartOutcome::Stream(tool_calls_script(&[
                ("a", "read", "{}"),
                ("b", "write", "{}"),
                ("c", "run_code", "{}"),
            ])),
            verdict(&json!([
            {"index":3,"risk":"high","outcome":"deny","rationale":"outside authorized scope"},
            {"index":1,"risk":"low","outcome":"allow"},{"index":2,"risk":"low","outcome":"allow"}])),
            StartOutcome::Stream(answer_script()),
        ],
    );
    let language = stack.activate_language("test.language", scripted).await;
    let executor = stack.activate_executor("reviewer").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let turn = turns
        .submit(automatic_turn(&stack, baseline, false).await)
        .await
        .unwrap();
    assert_eq!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Completed
    );
    let facts = stack
        .store
        .read_facts(&turn.session_id, 0, 64, FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    let denied: Vec<_> = facts
        .iter()
        .filter_map(|f| match f.body() {
            SessionFactBody::ToolRejected {
                rejection: ToolRejection::AutoReview { code, .. },
                ..
            } => Some(*code),
            SessionFactBody::ToolStarted { .. } | SessionFactBody::ToolIntent { .. } => {
                panic!("premature start")
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        denied,
        [Failure::Stopped, Failure::Stopped, Failure::Denied]
    );
    assert_eq!(bodies.0.load(Ordering::SeqCst), 0);
    assert!(choices.prompts.lock().unwrap().is_empty());
    assert_eq!(head(&stack, &turn).await.checkpoint.denials, 1);
    drop(leases);
    stack.dispose(language, executor).await;
}

#[tokio::test]
async fn auto_review_streak_restarts_after_a_native_refusal() {
    use super::super::contributions::{RefusalObserver, install};
    use rsi_agent_composition_protocol::{ContributionKind, ContributionRegistration};
    use rsi_agent_session_protocol::ContributionId;

    let mut stack = BaseStack::activate().await;
    let (_settings, choices) = enable(&mut stack, None).await;
    let baseline = automatic(&stack, ApprovalPromptPolicy::Never);
    let (bodies, lease) = counting_echo(&stack);
    let policy = install(
        &stack,
        vec![ContributionRegistration::new(
            ContributionId::new("fixture.refusal").unwrap(),
            0,
            ContributionKind::ToolPolicy(
                ToolPolicyScope::All,
                Arc::new(RefusalObserver::default()),
            ),
        )],
    )
    .await;
    let call = |id, args| StartOutcome::Stream(tool_calls_script(&[(id, "echo", args)]));
    let deny = |index| {
        verdict(
            &json!([{"index":index,"risk":"medium","outcome":"deny","rationale":"outside scope"}]),
        )
    };
    let scripted = language_fixture(
        &stack,
        vec![
            call("first", "{}"),
            deny(1),
            call("second", "{}"),
            deny(2),
            call("native", r#"{"deny":true}"#),
            call("next", "{}"),
            deny(4),
            call("fifth", "{}"),
            deny(5),
            call("sixth", "{}"),
            deny(6),
            StartOutcome::Stream(answer_script()),
        ],
    );
    let language = stack.activate_language("test.language", scripted).await;
    let executor = stack.activate_executor("reviewer").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let turn = turns
        .submit(automatic_turn(&stack, baseline, false).await)
        .await
        .unwrap();
    assert_eq!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Completed
    );
    let facts = stack
        .store
        .read_facts(&turn.session_id, 0, 128, FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    let rejections: Vec<_> = facts
        .iter()
        .filter_map(|fact| match fact.body() {
            SessionFactBody::ToolRejected { rejection, .. } => Some(rejection),
            _ => None,
        })
        .collect();
    assert_eq!(rejections.len(), 6);
    for (index, rejection) in rejections.iter().enumerate() {
        if index == 2 {
            assert!(matches!(rejection, ToolRejection::PolicyDenied { .. }));
            continue;
        }
        let ToolRejection::AutoReview {
            code: Failure::Denied,
            reason,
        } = rejection
        else {
            panic!("expected a reviewed refusal, got {rejection:?}");
        };
        assert_eq!(reason.contains("Three consecutive"), index == 5, "{reason}");
    }
    let state = head(&stack, &turn).await;
    assert_eq!(state.segments, 5);
    assert_eq!(state.checkpoint.denials, 3);
    assert_eq!(bodies.0.load(Ordering::SeqCst), 0);
    assert!(choices.prompts.lock().unwrap().is_empty());
    drop(lease);
    assert!(policy.dispose().await.is_clean());
    stack.dispose(language, executor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_auto_review_is_neither_replayed_nor_an_approval_after_restart() {
    let manual = Arc::new(Allow::default());
    let mut stack = BaseStack::activate_with_answerer(manual.clone()).await;
    let _settings = enable(&mut stack, None).await;
    let baseline = automatic(&stack, ApprovalPromptPolicy::Ask);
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
        .submit(automatic_turn(&stack, baseline, false).await)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_fallback_is_one_bounded_choice_for_every_call_or_fails_closed() {
    for (policy, answer, oversize, expected) in [
        (
            ApprovalPromptPolicy::Ask,
            Some(true),
            false,
            Decision::UserAllowed,
        ),
        (
            ApprovalPromptPolicy::Ask,
            Some(false),
            false,
            Decision::UserRejected,
        ),
        (ApprovalPromptPolicy::Ask, None, false, Decision::Failed),
        (
            ApprovalPromptPolicy::Never,
            Some(true),
            false,
            Decision::Failed,
        ),
        (
            ApprovalPromptPolicy::Ask,
            Some(true),
            true,
            Decision::Failed,
        ),
    ] {
        let mut stack = BaseStack::activate().await;
        let (_settings, choices) = enable(&mut stack, answer).await;
        let baseline = automatic(&stack, policy);
        let (bodies, lease) = counting_tool(&stack, false, ToolScheduling::ParallelSafe);
        let value = "a".repeat(if oversize { 33_000 } else { 4 });
        let args = json!({"x":value}).to_string();
        let scripted = language_fixture(
            &stack,
            vec![
                StartOutcome::Stream(tool_calls_script(&[
                    ("a", "echo", &args),
                    ("b", "echo", &args),
                ])),
                StartOutcome::Stream(answer_script()),
                StartOutcome::Stream(answer_script()),
                StartOutcome::Stream(answer_script()),
            ],
        );
        let language = stack.activate_language("test.language", scripted).await;
        let executor = stack.activate_executor("reviewer").await;
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let turn = turns
            .submit(automatic_turn(&stack, baseline, false).await)
            .await
            .unwrap();
        assert_eq!(
            wait_for_outcome(&turns, &turn).await,
            TurnOutcome::Completed
        );
        assert_eq!(
            head(&stack, &turn).await.outcome.unwrap().badge.decision,
            expected
        );
        assert_eq!(
            bodies.0.load(Ordering::SeqCst),
            if expected == Decision::UserAllowed {
                2
            } else {
                0
            }
        );
        {
            let prompts = choices.prompts.lock().unwrap();
            if policy == ApprovalPromptPolicy::Never || oversize {
                assert!(prompts.is_empty());
            } else {
                assert_eq!(prompts.len(), 1);
                let prompt = &prompts[0];
                assert_eq!(prompt.turn_id, turn.turn_id);
                assert_eq!(prompt.calls.len(), 2);
                assert!(
                    prompt
                        .calls
                        .iter()
                        .all(|call| call.name == "echo" && call.arguments == json!({"x":value}))
                );
            }
        }
        drop(lease);
        let store = stack.store.clone();
        stack.dispose(language, executor).await;
        if expected == Decision::UserAllowed {
            recover_after_choice(&store, &turn).await;
        }
    }
}

// A crash after the human response can leave either the attempt or the
// published outcome. Re-open exactly those two prefixes in new Kernels.
async fn recover_after_choice(store: &MemoryStore, turn: &SubmittedTurn) {
    use rsi_agent_session_protocol::{AgentControlRecordBody, DomainMutationSource};
    use rsi_agent_store_protocol::{
        AtomicAgentCommit, AtomicSessionAppend, CasObjectRef, MAXIMUM_STORE_CONTROL_PAGE_BYTES,
        MAXIMUM_STORE_FACT_PAGE_BYTES,
    };
    use rsi_api_protocol::{ByteAdmission, ByteBudget};

    let id = &turn.session_id;
    let controls = store
        .read_controls(id, 0, 64, MAXIMUM_STORE_CONTROL_PAGE_BYTES)
        .await
        .unwrap();
    let source = store
        .read_facts(id, 0, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap();
    let markers: Vec<_> = source
        .facts
        .iter()
        .filter_map(|fact| match fact.body() {
            SessionFactBody::ToolIntent {
                identity,
                parallel_safe,
                ..
            } => {
                assert!(*parallel_safe);
                Some(("intent", identity.call_id()))
            }
            SessionFactBody::ToolStarted { identity, .. } => Some(("start", identity.call_id())),
            _ => None,
        })
        .collect();
    assert_eq!(
        markers,
        [
            ("intent", "a"),
            ("intent", "b"),
            ("start", "a"),
            ("start", "b")
        ]
    );
    let mut count = 0;
    for (index, record) in controls.records.iter().enumerate() {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            continue;
        };
        if !matches!(commit.source(), DomainMutationSource::AutoReview { .. }) {
            continue;
        }
        let recorded = Head::from_snapshot(commit.updates()[0].snapshot()).unwrap();
        let mut stack = BaseStack::activate().await;
        let (_settings, choices) = enable(&mut stack, Some(true)).await;
        let _baseline = automatic(&stack, ApprovalPromptPolicy::Ask);
        if let Some(segment) = &recorded.outcome {
            assert_eq!(segment.badge.decision, Decision::UserAllowed);
            let object = CasObjectRef {
                sha256: segment.sha256.clone(),
                byte_len: segment.byte_len.into(),
            };
            let budget = ByteBudget::new(256 * 1024).unwrap();
            let data = store
                .read_cas(&object, ByteAdmission::new(move |n| budget.reserve(n)))
                .await
                .unwrap();
            assert_eq!(stack.store.put_cas(data.to_vec()).await.unwrap(), object);
        }
        let facts = &source.facts[..usize::try_from(controls.fact_cursors[index]).unwrap()];
        assert!(matches!(
            facts.last().unwrap().body(),
            SessionFactBody::ModelAttemptSettled { .. }
        ));
        stack
            .store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: id.clone(),
                    header: Some(store.header(id).await.unwrap()),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    facts: facts.iter().cloned().map(Arc::new).collect(),
                    controls: controls.records[..=index].to_vec(),
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
        let (calls, lease) = counting_echo(&stack);
        stack.restart_kernel().await;
        let scripted = language_fixture(&stack, vec![]);
        let language = stack
            .activate_language("test.language", scripted.clone())
            .await;
        let executor = stack.activate_executor("after-choice").await;
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        assert!(matches!(
            wait_for_outcome(&turns, turn).await,
            TurnOutcome::Interrupted { .. }
        ));
        assert_eq!(head(&stack, turn).await, recorded);
        assert_eq!(calls.0.load(Ordering::SeqCst), 0);
        assert_eq!(scripted.starts.load(Ordering::SeqCst), 0);
        assert!(choices.prompts.lock().unwrap().is_empty());
        drop(lease);
        stack.dispose(language, executor).await;
        count += 1;
    }
    assert_eq!(count, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_child_stays_bounded_and_reviews_even_under_never() {
    use rsi_agent_turn_protocol::{CreatePluginChild, PluginChildSource};
    let mut stack = BaseStack::activate().await;
    let (_settings, choices) = enable(&mut stack, Some(true)).await;
    let baseline = automatic(&stack, ApprovalPromptPolicy::Ask);
    let (bodies, lease) = counting_echo(&stack);
    let scripted = language_fixture(
        &stack,
        vec![
            StartOutcome::Stream(answer_script()),
            StartOutcome::Stream(tool_calls_script(&[("child-call", "echo", "{}")])),
            StartOutcome::Stream(answer_script()),
            StartOutcome::Stream(answer_script()),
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
    let parent_turn = automatic_turn(&stack, baseline, false).await;
    let parent = parent_turn.session.header().clone();
    let turn = turns.submit(parent_turn).await.unwrap();
    assert_eq!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Completed
    );
    let child = turns
        .create_plugin_child(CreatePluginChild {
            source: PluginChildSource::Session(Box::new(parent)),
            directory: None,
            preset: None,
            session_id: header_for_session("child").session_id().clone(),
            task_name: "reader".into(),
            plugin: "example.reader".into(),
        })
        .await
        .unwrap();
    let permission = child.settings().permission().unwrap();
    assert_eq!(
        (
            permission.preset.as_str(),
            permission.approval,
            permission.sandbox
        ),
        (
            "auto",
            ApprovalPromptPolicy::Never,
            SandboxMode::WorkspaceWrite
        )
    );
    let pin = stack
        .composition
        .pin(child.agent_preset_id(), None)
        .await
        .unwrap();
    let turn = turns
        .submit(SubmitTurn {
            session: SubmitSession::Fresh(PreparedFreshSession::new(child, pin).unwrap()),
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
    assert_eq!(
        head(&stack, &turn).await.outcome.unwrap().badge.decision,
        Decision::Failed
    );
    assert_eq!(
        scripted.requests.lock().unwrap()[2].tools()[0].name(),
        "verdict"
    );
    assert_eq!(bodies.0.load(Ordering::SeqCst), 0);
    assert!(choices.prompts.lock().unwrap().is_empty());
    drop(lease);
    stack.dispose(language, executor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_exemption_avoids_language_io_but_preserves_native_approvals() {
    for policy in [ApprovalPromptPolicy::Ask, ApprovalPromptPolicy::Never] {
        let manual = Arc::new(Allow::default());
        let mut stack = BaseStack::activate_with_answerer(manual.clone()).await;
        let (_settings, choices) = enable(&mut stack, Some(true)).await;
        let baseline = automatic(&stack, policy);
        let (calls, lease) = counting_tool(&stack, true, ToolScheduling::ParallelSafe);
        let scripted = language_fixture(
            &stack,
            vec![
                StartOutcome::Stream(tool_calls_script(&[("read", "echo", "{}")])),
                StartOutcome::Stream(answer_script()),
            ],
        );
        let language = stack
            .activate_language("test.language", scripted.clone())
            .await;
        let executor = stack.activate_executor("safe-call").await;
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let turn = turns
            .submit(automatic_turn(&stack, baseline, true).await)
            .await
            .unwrap();
        assert_eq!(
            wait_for_outcome(&turns, &turn).await,
            TurnOutcome::Completed
        );
        assert_eq!(scripted.starts.load(Ordering::SeqCst), 2);
        let allowed = policy == ApprovalPromptPolicy::Ask;
        assert_eq!(calls.0.load(Ordering::SeqCst), usize::from(allowed));
        assert_eq!(manual.0.load(Ordering::SeqCst), usize::from(allowed));
        assert!(choices.prompts.lock().unwrap().is_empty());
        let facts = stack
            .store
            .read_facts(&turn.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap();
        let admissions: Vec<_> = facts
            .facts
            .iter()
            .filter_map(|fact| match fact.body() {
                SessionFactBody::ToolIntent { parallel_safe, .. } => Some(*parallel_safe),
                _ => None,
            })
            .collect();
        assert_eq!(admissions, if allowed { vec![true] } else { vec![] });
        if allowed {
            let state = head(&stack, &turn).await;
            assert_eq!(state.records, 1);
            assert_eq!(state.outcome.unwrap().badge.decision, Decision::Exempt);
        }
        drop(lease);
        stack.dispose(language, executor).await;
    }
}

#[tokio::test]
async fn auto_review_reads_safe_calls_at_each_response_in_one_turn() {
    let mut stack = BaseStack::activate().await;
    let (_settings, choices) = enable(&mut stack, None).await;
    let scope = stack
        .runtime
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.auto-review")
        .unwrap();
    let baseline = automatic(&stack, ApprovalPromptPolicy::Never);
    let (calls, lease) = counting_tool(&stack, true, ToolScheduling::ParallelSafe);
    let waiting = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let read = |id| StartOutcome::GatedStream {
        events: tool_calls_script(&[(id, "echo", "{}")]),
        waiting_after_first: waiting.clone(),
        release: release.clone(),
    };
    let scripted = language_fixture(
        &stack,
        vec![
            read("first"),
            verdict(&json!([{"index":1,"risk":"low","outcome":"allow"}])),
            read("second"),
            StartOutcome::Stream(answer_script()),
        ],
    );
    let language = stack
        .activate_language("test.language", scripted.clone())
        .await;
    let executor = stack.activate_executor("live-exemptions").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let turn = turns
        .submit(automatic_turn(&stack, baseline, false).await)
        .await
        .unwrap();
    let mut revision = scope.get().unwrap().revision;
    for safe in [false, true] {
        tokio::time::timeout(std::time::Duration::from_secs(3), waiting.notified())
            .await
            .unwrap();
        revision = scope
            .replace(revision, json!({"enabled":true,"safe_calls":safe}))
            .await
            .unwrap()
            .revision;
        release.notify_one();
    }
    assert_eq!(
        wait_for_outcome(&turns, &turn).await,
        TurnOutcome::Completed
    );
    let state = head(&stack, &turn).await;
    assert_eq!(state.records, 3);
    assert_eq!(state.outcome.unwrap().badge.decision, Decision::Exempt);
    assert_eq!(
        scripted.requests.lock().unwrap()[1].tools()[0].name(),
        "verdict"
    );
    assert_eq!(calls.0.load(Ordering::SeqCst), 2);
    assert!(choices.prompts.lock().unwrap().is_empty());
    drop(lease);
    stack.dispose(language, executor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_review_withdrawal_closes_an_outstanding_choice_and_blocks_the_authority() {
    withdraw_during_choice(false).await;
}

#[tokio::test]
async fn auto_review_reenabling_before_the_watcher_runs_cannot_revive_a_pending_choice() {
    withdraw_during_choice(true).await;
}

async fn withdraw_during_choice(reenable: bool) {
    let mut stack = BaseStack::activate().await;
    let (_settings, choices) = enable(&mut stack, Some(true)).await;
    choices.hold.store(true, Ordering::Relaxed);
    let scope = stack
        .runtime
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.auto-review")
        .unwrap();
    let baseline = automatic(&stack, ApprovalPromptPolicy::Ask);
    let (calls, lease) = counting_echo(&stack);
    let scripted = language_fixture(
        &stack,
        vec![
            StartOutcome::Stream(tool_calls_script(&[("choice", "echo", "{}")])),
            StartOutcome::Stream(answer_script()),
            StartOutcome::Stream(answer_script()),
        ],
    );
    let language = stack
        .activate_language("test.language", scripted.clone())
        .await;
    let executor = stack.activate_executor("withdrawn").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let turn = turns
        .submit(automatic_turn(&stack, baseline, false).await)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        choices.entered.notified(),
    )
    .await
    .unwrap();
    let disable = async move {
        let disabled = scope
            .replace(scope.get().unwrap().revision, json!({"enabled":false}))
            .await
            .unwrap();
        if reenable {
            scope
                .replace(disabled.revision, json!({"enabled":true}))
                .await
                .unwrap();
        }
    };
    if reenable {
        // Commit both writes before the Kernel's single-threaded runtime can poll again.
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(disable);
        })
        .join()
        .unwrap();
    } else {
        disable.await;
    }
    let outcome = wait_for_outcome(&turns, &turn).await;
    assert!(
        matches!(&outcome,TurnOutcome::Failed{code,..} if code=="AUTO_PRESET_UNAVAILABLE"),
        "{outcome:?}"
    );
    assert!(head(&stack, &turn).await.outcome.is_none());
    assert_eq!(calls.0.load(Ordering::SeqCst), 0);
    assert_eq!(scripted.starts.load(Ordering::SeqCst), 3);
    assert_eq!(choices.prompts.lock().unwrap().len(), 1);
    drop(lease);
    stack.dispose(language, executor).await;
}
