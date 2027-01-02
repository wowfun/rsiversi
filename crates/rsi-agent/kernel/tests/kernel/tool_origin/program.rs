use super::*;
use rsi_agent_session_protocol::ToolOrigin;
use rsi_tools_protocol::ToolProgramRole;

const PROGRAM_ROLES: [(&str, ToolProgramRole); 4] = [
    ("run_code", ToolProgramRole::Coordinator),
    ("fixture_control", ToolProgramRole::Unavailable),
    ("file_read", ToolProgramRole::Callable),
    ("wait_agent", ToolProgramRole::Callable),
];

#[derive(Debug, Default)]
struct ProgramTools {
    visits: AtomicUsize,
}
#[async_trait]
impl ToolRuntime for ProgramTools {
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        self.visits.fetch_add(1, Ordering::Relaxed);
        for (name, role) in PROGRAM_ROLES {
            let definition =
                ToolDefinition::new(name, "fixture", serde_json::json!({"type":"object"}))
                    .unwrap()
                    .with_program_role(role);
            visitor(&definition);
        }
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.definition(name)
            .map(|definition| definition.scheduling())
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        PROGRAM_ROLES
            .into_iter()
            .find_map(|(tool, role)| (name == tool).then_some(role))
    }
    fn definition(&self, name: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        self.definitions()
            .into_iter()
            .find(|definition| definition.name() == name)
    }
    fn prepare(
        &self,
        invocation: rsi_tools_protocol::ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
        SourceOnlyTools.prepare(invocation)
    }
    fn query(
        &self,
        identity: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        SourceOnlyTools.query(identity)
    }
    async fn wait(
        &self,
        identity: &ToolResultIdentity,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        SourceOnlyTools.wait(identity, cancellation).await
    }
    fn commit(&self, identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        SourceOnlyTools.commit(identity)
    }
}
#[derive(Debug)]
struct ProgramComposition(AgentCompositionPin);

pub(super) fn program_pin() -> AgentCompositionPin {
    pin_tools(Arc::new(ProgramTools::default()))
}

fn pin_tools(tools: Arc<ProgramTools>) -> AgentCompositionPin {
    AgentCompositionPin::new(
        AgentPresetId::new("test-agent").unwrap(),
        "a".repeat(64),
        tools,
        Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
        rsi_agent_composition_protocol::DomainCatalog::default(),
        rsi_agent_composition_protocol::ContributionCatalog::default(),
        Arc::new(()),
    )
    .unwrap()
}

#[async_trait]
impl AgentComposition for ProgramComposition {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        Ok(self.0.preset_id().clone())
    }
    async fn pin(
        &self,
        _: &AgentPresetId,
        _: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        Ok(self.0.clone())
    }
}
fn identity(id: &str) -> ToolResultIdentity {
    ToolResultIdentity::new("program-test", id, id, "a".repeat(64)).unwrap()
}
fn intent(
    turn_id: &TurnId,
    id: &str,
    origin: ToolOrigin,
    name: &str,
    role: ToolProgramRole,
) -> SessionFactBody {
    SessionFactBody::ToolIntent {
        turn_id: turn_id.clone(),
        effect_id: EffectId::new(id).unwrap(),
        origin,
        program_role: role,
        identity: identity(id),
        name: name.into(),
        arguments: serde_json::json!({}).try_into().unwrap(),
        approval: None,
        parallel_safe: false,
    }
}
fn started(turn_id: &TurnId, id: &str) -> SessionFactBody {
    SessionFactBody::ToolStarted {
        turn_id: turn_id.clone(),
        effect_id: EffectId::new(id).unwrap(),
        identity: identity(id),
    }
}
pub(crate) fn result(turn_id: &TurnId, id: &str, text: &str) -> SessionFactBody {
    SessionFactBody::ToolResult {
        turn_id: turn_id.clone(),
        effect_id: EffectId::new(id).unwrap(),
        identity: identity(id),
        result: rsi_tools_protocol::ToolResult::new(
            serde_json::json!({"text":text}),
            vec![rsi_tools_protocol::ToolContent::Text { text: text.into() }],
            false,
        )
        .unwrap()
        .into(),
        conclusion: None,
    }
}

#[tokio::test]
async fn manual_publication_cannot_start_an_sdk_binding_or_scan_the_catalog() {
    for (read_pin, role) in [
        (true, ToolProgramRole::Callable),
        (false, ToolProgramRole::Unavailable),
    ] {
        let kernel = kernel(Arc::new(MemoryStore::new())).await;
        let workers = kernel.start_workers();
        let tools = Arc::new(ProgramTools::default());
        let session =
            PreparedFreshSession::new(header("manual-sdk"), pin_tools(tools.clone())).unwrap();
        submit_in(&kernel, SubmitSession::Fresh(session), "work").await;
        let lease = kernel.register("sdk".into()).unwrap();
        let claim = kernel
            .claim("sdk", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        tools.visits.store(0, Ordering::Relaxed);
        if read_pin {
            assert!(kernel.composition(&claim).unwrap().uses_sdk_bindings(None));
        }
        publish_model_source(&kernel, &claim, "direct", "file_read", &snapshot()).await;
        let direct = intent(
            claim.turn_id(),
            "direct",
            ToolOrigin::Model {
                effect_id: EffectId::new("source-model").unwrap(),
            },
            "file_read",
            role,
        );
        let result = kernel.publish(&claim, vec![direct]).await;
        assert_eq!(
            (
                matches!(result, Err(TurnError::Invalid(_))),
                tools.visits.load(Ordering::Relaxed)
            ),
            (true, 0),
            "direct intent refusal and full catalog visit count for {role:?}",
        );
        drop(lease);
        kernel.shutdown(workers).await.unwrap();
    }
}

#[tokio::test]
async fn first_turn_siblings_share_one_cold_reopen_cut_despite_steering_and_tool_effects() {
    use rsi_agent_session_protocol::{ForkPoint, MessageDelivery};
    use rsi_agent_store_sqlite::SqliteStore;

    let temp = tempfile::tempdir().unwrap();
    let open = || Arc::new(SqliteStore::open(temp.path().join("store")).unwrap());
    let store = open();
    let composition = Arc::new(ProgramComposition(program_pin()));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition.clone(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    let parent = header("first-turn-parent");
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(
                PreparedFreshSession::new(parent.clone(), composition.0.clone()).unwrap(),
            ),
            message: mailbox_message("first"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let executor = kernel.register("sibling-worker".into()).unwrap();
    let claim = kernel
        .claim("sibling-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel.composition(&claim).unwrap();
    let calls = [
        ("sibling-a", "fixture_control"),
        ("sibling-b", "fixture_control"),
    ];
    publish_model_calls(&kernel, &claim, &calls, &snapshot()).await;
    let mut cut = None;
    for (id, name) in calls {
        let turn = claim.turn_id();
        flush_bodies(
            &kernel,
            &claim,
            vec![intent(
                turn,
                id,
                ToolOrigin::Model {
                    effect_id: EffectId::new("source-model").unwrap(),
                },
                name,
                ToolProgramRole::Unavailable,
            )],
        )
        .await;
        flush_bodies(&kernel, &claim, vec![started(turn, id)]).await;
        let child = SessionId::new(id).unwrap();
        kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller: kernel
                    .tool_caller(
                        &claim,
                        invocation(&kernel, &claim, &EffectId::new(id).unwrap()).await,
                    )
                    .unwrap(),
                child_session_id: child.clone(),
                task_name: id.into(),
                message_id: MessageId::new(id).unwrap(),
                message: format!("task {id}"),
                fork_turns: ForkTurnSelection::All,
            })
            .await
            .unwrap();
        let header = store.header(&child).await.unwrap();
        let origin = header.history_origin().unwrap();
        let ForkPoint::BeforeStep {
            turn_id,
            model_intent_seq,
        } = &origin.point
        else {
            panic!("missing pre-Step origin")
        };
        assert_eq!(turn_id, turn);
        assert_eq!(origin.effective_turns, 0);
        assert_eq!(origin.resolved_fact_seq + 1, *model_intent_seq);
        assert_eq!(origin.resolved_after_seq, 0);
        assert_ne!(origin.resolved_control_seq, 0);
        if let Some(first) = &cut {
            assert_eq!(first, origin);
        } else {
            let receipt = kernel
                .submit_message(SubmitMessage {
                    session: resume(&kernel, parent.session_id().clone()).await,
                    message: mailbox_message("pending-parent-steer"),
                    delivery: MessageDelivery::Steer,
                })
                .await
                .unwrap();
            assert!(origin.resolved_control_seq < receipt.accepted_control_seq);
            cut = Some(origin.clone());
        }
        flush_bodies(&kernel, &claim, vec![result(turn, id, "child started")]).await;
    }
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(claim);
    drop(executor);
    kernel.shutdown(workers).await.unwrap();
    drop(kernel);
    drop(store);
    let reopened = open();
    for (id, _) in calls {
        let child = SessionId::new(id).unwrap();
        let child_header = reopened.header(&child).await.unwrap();
        assert_eq!(child_header.history_origin(), cut.as_ref());
        let intervals =
            rsi_agent_store_protocol::capture_inherited_intervals(&*reopened, &child_header)
                .await
                .unwrap();
        assert_eq!(intervals.len(), 1);
        let child_inbox = reopened
            .read_agent_mailbox(&child, MailboxRead::All)
            .await
            .unwrap();
        assert_eq!(child_inbox.pending_count, 1);
        assert_eq!(child_inbox.pending[0].message.message_id.as_str(), id);
    }
    let parent_inbox = reopened
        .read_agent_mailbox(parent.session_id(), MailboxRead::All)
        .await
        .unwrap();
    assert_eq!(parent_inbox.pending_count, 1);
    assert_eq!(
        parent_inbox.pending[0].message.message_id.as_str(),
        "pending-parent-steer"
    );
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "One exact claim proves source admission, nested lifecycle, checkpoint and cold recovery together."
)]
async fn nested_program_calls_bind_frozen_catalog_parent_and_ordinals_and_stay_out_of_context() {
    let store = Arc::new(MemoryStore::new());
    let composition = Arc::new(ProgramComposition(program_pin()));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition.clone(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: SubmitSession::Fresh(
                PreparedFreshSession::new(header("program"), composition.0.clone()).unwrap(),
            ),
            turn_id: TurnId::new("program-turn").unwrap(),
            text: "work".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let executor = kernel.register("program".into()).unwrap();
    let claim = kernel
        .claim("program", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel.composition(&claim).unwrap();
    flush_bodies(
        &kernel,
        &claim,
        vec![SessionFactBody::StepStarted {
            turn_id: claim.turn_id().clone(),
            step_id: rsi_agent_session_protocol::StepId::new("program-step").unwrap(),
        }],
    )
    .await;
    publish_model_source(&kernel, &claim, "outer", "run_code", &snapshot()).await;
    let model = |id: &str| ToolOrigin::Model {
        effect_id: EffectId::new(id).unwrap(),
    };
    let program = |parent: &str, ordinal| ToolOrigin::Program {
        parent_effect_id: EffectId::new(parent).unwrap(),
        ordinal,
    };
    kernel
        .tool_policy_context(&claim, &model("source-model"), CancellationToken::new())
        .await
        .unwrap();
    assert!(
        kernel
            .tool_policy_context(&claim, &model("foreign"), CancellationToken::new())
            .await
            .is_err()
    );
    let turn = claim.turn_id();
    let outer = intent(
        turn,
        "outer",
        model("source-model"),
        "run_code",
        ToolProgramRole::Coordinator,
    );
    let mut forged = outer.clone();
    if let SessionFactBody::ToolIntent { name, .. } = &mut forged {
        *name = "unregistered".into();
    }
    assert!(kernel.publish(&claim, vec![forged]).await.is_err());
    flush_bodies(&kernel, &claim, vec![outer]).await;
    assert!(
        kernel
            .tool_policy_context(&claim, &model("source-model"), CancellationToken::new())
            .await
            .is_err()
    );
    let nested = |id: &str, ordinal| {
        intent(
            turn,
            id,
            program("outer", ordinal),
            "file_read",
            ToolProgramRole::Callable,
        )
    };
    assert!(
        kernel
            .publish(&claim, vec![nested("one", 1)])
            .await
            .is_err(),
        "parent not started"
    );
    assert!(
        kernel
            .tool_policy_context(&claim, &program("outer", 1), CancellationToken::new())
            .await
            .is_err()
    );
    flush_bodies(&kernel, &claim, vec![started(turn, "outer")]).await;
    assert!(
        kernel
            .contribution_context(&claim, Vec::new(), CancellationToken::new())
            .await
            .is_err()
    );
    assert!(
        kernel
            .tool_policy_context(&claim, &program("foreign", 1), CancellationToken::new())
            .await
            .is_err()
    );
    kernel
        .tool_policy_context(&claim, &program("outer", 1), CancellationToken::new())
        .await
        .unwrap();
    assert!(
        kernel
            .publish(&claim, vec![nested("skip", 2)])
            .await
            .is_err(),
        "ordinal cannot skip"
    );
    let mut recursive = nested("recursive", 1);
    if let SessionFactBody::ToolIntent {
        name, program_role, ..
    } = &mut recursive
    {
        *name = "run_code".into();
        *program_role = ToolProgramRole::Coordinator;
    }
    assert!(kernel.publish(&claim, vec![recursive]).await.is_err());
    flush_bodies(&kernel, &claim, vec![nested("one", 1)]).await;
    assert!(
        kernel
            .tool_policy_context(&claim, &program("outer", 1), CancellationToken::new())
            .await
            .is_err()
    );
    assert!(
        kernel
            .publish(&claim, vec![nested("overlap", 2)])
            .await
            .is_err(),
        "exclusive nested call is a barrier"
    );
    assert!(
        kernel
            .publish(&claim, vec![result(turn, "outer", "early")])
            .await
            .is_err(),
        "parent cannot abandon its nested effect"
    );
    flush_bodies(&kernel, &claim, vec![started(turn, "one")]).await;
    let outer = kernel
        .tool_start_authorities(
            &claim,
            invocation(&kernel, &claim, &EffectId::new("outer").unwrap()).await,
        )
        .unwrap();
    let inner = kernel
        .tool_start_authorities(
            &claim,
            invocation(&kernel, &claim, &EffectId::new("one").unwrap()).await,
        )
        .unwrap();
    assert!(outer.background.is_some() && outer.program.is_some());
    assert!(std::sync::Arc::ptr_eq(
        outer.background.as_ref().unwrap(),
        inner.background.as_ref().unwrap()
    ));
    assert!(inner.program.is_none());
    let cut = outer.caller.fork_point(ForkTurnSelection::All);
    assert!(matches!(
        cut,
        rsi_agent_session_protocol::ForkPoint::BeforeStep { .. }
    ));
    assert_eq!(inner.caller.fork_point(ForkTurnSelection::All), cut);
    let prefix = store
        .read_facts(
            claim.session_id(),
            0,
            128,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    let limits = rsi_agent_context::ContextLimits::default();
    let open = || {
        rsi_agent_context::ModelContextState::open(
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            claim.header().clone(),
            limits,
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap()
    };
    let mut fold = open();
    let prefix: Vec<_> = prefix.into_iter().map(Arc::new).collect();
    fold.ingest(rsi_agent_context::ContextPage::Canonical(&prefix))
        .unwrap();
    let checkpoint = fold.checkpoint().unwrap();
    let mut restored = open();
    restored.restore(&checkpoint).unwrap();
    flush_bodies(
        &kernel,
        &claim,
        vec![result(turn, "one", "INTERNAL_RESULT_ONLY")],
    )
    .await;
    assert!(
        kernel
            .publish(&claim, vec![nested("reused", 1)])
            .await
            .is_err()
    );
    flush_bodies(&kernel, &claim, vec![nested("two", 2)]).await;
    flush_bodies(&kernel, &claim, vec![started(turn, "two")]).await;
    flush_bodies(
        &kernel,
        &claim,
        vec![result(turn, "two", "SECOND_INTERNAL_RESULT")],
    )
    .await;
    flush_bodies(
        &kernel,
        &claim,
        vec![result(turn, "outer", "CURATED_FINAL")],
    )
    .await;
    assert!(
        kernel
            .publish(&claim, vec![nested("retired", 3)])
            .await
            .is_err()
    );
    assert!(
        kernel
            .tool_policy_context(&claim, &program("outer", 1), CancellationToken::new())
            .await
            .is_err()
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let suffix = store
        .read_facts(
            claim.session_id(),
            prefix.last().unwrap().seq(),
            128,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    let suffix: Vec<_> = suffix.into_iter().map(Arc::new).collect();
    fold.ingest(rsi_agent_context::ContextPage::Canonical(&suffix))
        .unwrap();
    restored
        .ingest(rsi_agent_context::ContextPage::Canonical(&suffix))
        .unwrap();
    let profile = rsi_ai_protocol::LanguageProfile::new(
        8192,
        1024,
        2048,
        rsi_ai_protocol::ToolDialect::Responses,
        false,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    let model =
        rsi_agent_session_protocol::ModelSelection::baseline(fold.header().settings()).model;
    let request = fold
        .build(
            rsi_ai_protocol::LanguageRequestOptions::default(),
            &model,
            &profile,
        )
        .unwrap();
    let visible = serde_json::to_string(request.messages()).unwrap();
    assert!(visible.contains("CURATED_FINAL"));
    assert!(!visible.contains("INTERNAL_RESULT"));
    assert!(!visible.contains("file_read"));
    assert_eq!(
        request,
        restored
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &profile,
            )
            .unwrap()
    );
    drop(executor);
    kernel.shutdown(workers).await.unwrap();
    let cold = AgentKernel::recover_with_clock(store, composition, Arc::new(FixedClock))
        .await
        .unwrap();
    let workers = cold.start_workers();
    cold.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn repeated_wait_inside_one_program_reports_only_new_message_identities() {
    use rsi_agent_session_protocol::MessageDelivery;
    use rsi_agent_turn_protocol::AgentWaitResult;

    let store = Arc::new(MemoryStore::new());
    let composition = Arc::new(ProgramComposition(program_pin()));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition.clone(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    let session = header("program-wait");
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(
                PreparedFreshSession::new(session.clone(), composition.0.clone()).unwrap(),
            ),
            message: mailbox_message("first"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _executor = kernel.register("program".into()).unwrap();
    let claim = kernel
        .claim("program", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel.composition(&claim).unwrap();
    publish_model_calls(
        &kernel,
        &claim,
        &[("outer", "run_code"), ("second", "run_code")],
        &snapshot(),
    )
    .await;
    let turn = claim.turn_id();
    for parent in ["outer", "second"] {
        flush_bodies(
            &kernel,
            &claim,
            vec![intent(
                turn,
                parent,
                ToolOrigin::Model {
                    effect_id: EffectId::new("source-model").unwrap(),
                },
                "run_code",
                ToolProgramRole::Coordinator,
            )],
        )
        .await;
        flush_bodies(&kernel, &claim, vec![started(turn, parent)]).await;
        let invocations = if parent == "outer" { 3 } else { 1 };
        for ordinal in 1..=invocations {
            if parent == "outer" && ordinal != 2 {
                kernel
                    .submit_message(SubmitMessage {
                        session: resume(&kernel, claim.session_id().clone()).await,
                        message: mailbox_message(if ordinal == 1 { "steer-a" } else { "steer-b" }),
                        delivery: MessageDelivery::Steer,
                    })
                    .await
                    .unwrap();
            }
            let id = format!("{parent}-wait-{ordinal}");
            flush_bodies(
                &kernel,
                &claim,
                vec![intent(
                    turn,
                    &id,
                    ToolOrigin::Program {
                        parent_effect_id: EffectId::new(parent).unwrap(),
                        ordinal,
                    },
                    "wait_agent",
                    ToolProgramRole::Callable,
                )],
            )
            .await;
            flush_bodies(&kernel, &claim, vec![started(turn, &id)]).await;
            let caller = kernel
                .tool_caller(
                    &claim,
                    invocation(&kernel, &claim, &EffectId::new(&id).unwrap()).await,
                )
                .unwrap();
            let waiting = kernel
                .wait_agent(
                    &caller,
                    std::time::Duration::from_millis(50),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(
                waiting,
                if ordinal == 2 {
                    AgentWaitResult::TimedOut
                } else {
                    AgentWaitResult::Input
                }
            );
            flush_bodies(&kernel, &claim, vec![result(turn, &id, "wait")]).await;
        }
        flush_bodies(&kernel, &claim, vec![result(turn, parent, "program")]).await;
    }
    assert_eq!(kernel.claim_pending_step_messages(&claim).await.unwrap(), 2);
    kernel.shutdown(workers).await.unwrap();
}
