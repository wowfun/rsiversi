use super::*;
use rsi_agent_composition_protocol::{
    ContributionKind, ContributionRegistration, DomainCatalog, DomainDefinition, DomainHandle,
    ToolSettlementContext, ToolSettlementContributor, ToolSettlementScope,
};
use rsi_agent_session_protocol::{ContributionId, DomainIdentity, EffectId};

#[derive(Debug)]
struct Settlement {
    conclude: bool,
    state: DomainHandle<u64>,
    calls: AtomicUsize,
    confirmed: Arc<AtomicUsize>,
    unconfirmed: Arc<AtomicUsize>,
    fail_confirmation: Arc<std::sync::atomic::AtomicBool>,
}
#[derive(Debug)]
struct Publication {
    confirmed: Arc<AtomicUsize>,
    unconfirmed: Arc<AtomicUsize>,
    fail: Arc<std::sync::atomic::AtomicBool>,
}
#[async_trait]
impl rsi_agent_composition_protocol::PublicationObserver for Publication {
    async fn committed(
        &self,
        receipt: &rsi_agent_composition_protocol::PublicationReceipt<'_>,
    ) -> rsi_agent_composition_protocol::ContributionResult<()> {
        let (_, commit) = receipt.domain_commit.expect("atomic domain receipt");
        assert_eq!(
            commit.fact_span().unwrap().first_seq(),
            receipt.facts[0].seq()
        );
        assert_eq!(commit.fact_span().unwrap().count(), 1);
        let SessionFactBody::ToolResult { effect_id, .. } = receipt.facts[0].body() else {
            panic!("exact ToolResult")
        };
        assert_eq!(commit.request_id().unwrap().as_str(), effect_id.as_str());
        self.confirmed.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(rsi_agent_composition_protocol::ContributionError::Closed);
        }
        Ok(())
    }
    async fn rejected(&self) -> rsi_agent_composition_protocol::ContributionResult<()> {
        panic!("unexpected rejection")
    }
    fn unconfirmed(&self) {
        self.unconfirmed.fetch_add(1, Ordering::SeqCst);
    }
}
impl ToolSettlementContributor for Settlement {
    fn settle(
        &self,
        context: &ToolSettlementContext<'_>,
    ) -> rsi_agent_composition_protocol::ContributionResult<
        rsi_agent_composition_protocol::ToolSettlement,
    > {
        assert!(
            matches!(context.intent.body(),SessionFactBody::ToolIntent{name,..} if name=="echo")
        );
        assert!(!context.result.is_error);
        self.calls.fetch_add(1, Ordering::SeqCst);
        let view = &context.domains[0];
        let count = self.state.decode(&view.snapshot).unwrap();
        Ok(rsi_agent_composition_protocol::ToolSettlement {
            publications: vec![rsi_agent_composition_protocol::Publication::new(Arc::new(
                Publication {
                    confirmed: self.confirmed.clone(),
                    unconfirmed: self.unconfirmed.clone(),
                    fail: self.fail_confirmation.clone(),
                },
            ))],
            require_uncancelled_turn: false,
            domains: vec![self.state.propose(view.revision, &(count + 1)).unwrap()],
            conclusion: self
                .conclude
                .then_some(rsi_agent_session_protocol::ToolConclusion { structured: None }),
        })
    }
}

async fn setup(stack: &BaseStack) -> (Arc<Settlement>, FiberHandle) {
    setup_conclusion(stack, false).await
}

async fn setup_conclusion(stack: &BaseStack, conclude: bool) -> (Arc<Settlement>, FiberHandle) {
    let definition = DomainDefinition::new(
        DomainIdentity::new("fixture.settlement", 1).unwrap(),
        &0_u64,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_: &u64| Ok(())),
    )
    .unwrap();
    let domains = DomainCatalog::new([definition.registration()]).unwrap();
    let callback = Arc::new(Settlement {
        conclude,
        state: domains.bind(&definition).unwrap(),
        calls: AtomicUsize::new(0),
        confirmed: Arc::new(AtomicUsize::new(0)),
        unconfirmed: Arc::new(AtomicUsize::new(0)),
        fail_confirmation: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });
    *stack.composition.domains.lock().unwrap() = domains;
    let fiber = contributions::install(
        stack,
        vec![ContributionRegistration::new(
            ContributionId::new("fixture.settlement").unwrap(),
            0,
            ContributionKind::ToolSettlement(ToolSettlementScope::All, callback.clone()),
        )],
    )
    .await;
    (callback, fiber)
}

#[derive(Debug, Default)]
struct Seen(Mutex<Vec<(bool, usize)>>);
impl ToolSettlementContributor for Seen {
    fn settle(
        &self,
        context: &ToolSettlementContext<'_>,
    ) -> rsi_agent_composition_protocol::ContributionResult<
        rsi_agent_composition_protocol::ToolSettlement,
    > {
        self.0
            .lock()
            .unwrap()
            .push((context.result.is_error, context.domains.len()));
        Ok(rsi_agent_composition_protocol::ToolSettlement::default())
    }
}
#[derive(Debug)]
struct ResultTool;
#[async_trait]
impl ToolExecutor for ResultTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        let error = arguments["fail"] == true;
        ToolResult::new(arguments.into_value(), Vec::new(), error)
    }
}

#[tokio::test]
async fn settlement_uses_the_final_result_and_only_supplies_requested_domains() {
    let stack = BaseStack::activate().await;
    let definition = DomainDefinition::new(
        DomainIdentity::new("fixture.domain", 1).unwrap(),
        &0_u64,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    *stack.composition.domains.lock().unwrap() =
        DomainCatalog::new([definition.registration()]).unwrap();
    let all = Arc::new(Seen::default());
    let retained = Arc::new(Seen::default());
    let matching = Arc::new(Seen::default());
    let unrelated = Arc::new(Seen::default());
    let callbacks = contributions::install(
        &stack,
        [
            ("all", ToolSettlementScope::All, &all),
            ("retained", ToolSettlementScope::Retained, &retained),
            (
                "matching",
                ToolSettlementScope::Successful(&["other", "echo"]),
                &matching,
            ),
            (
                "unrelated",
                ToolSettlementScope::Successful(&["other"]),
                &unrelated,
            ),
        ]
        .into_iter()
        .map(|(id, scope, callback)| {
            ContributionRegistration::new(
                ContributionId::new(id).unwrap(),
                0,
                ContributionKind::ToolSettlement(scope, callback.clone()),
            )
        })
        .collect(),
    )
    .await;
    let lease = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "echo", json!({"type":"object"})).unwrap(),
            executor: Arc::new(ResultTool),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
        })
        .unwrap();
    let script = tool_calls_script(&[("ok", "echo", "{}"), ("failed", "echo", r#"{"fail":true}"#)]);
    let language = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(script),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let fiber = stack.activate_language("test.language", language).await;
    let executor = stack.activate_executor("settlement-selection").await;
    assert_eq!(
        stack.submit_and_wait("work").await.1,
        TurnOutcome::Completed
    );
    assert_eq!(*all.0.lock().unwrap(), [(false, 1), (true, 1)]);
    assert_eq!(*retained.0.lock().unwrap(), [(false, 0), (true, 0)]);
    assert_eq!(*matching.0.lock().unwrap(), [(false, 1)]);
    assert!(unrelated.0.lock().unwrap().is_empty());
    drop(lease);
    assert!(callbacks.dispose().await.is_clean());
    stack.dispose(fiber, executor).await;
}

#[tokio::test]
async fn serial_and_parallel_results_invoke_settlement_once_per_effect() {
    for parallel in [false, true] {
        let stack = BaseStack::activate().await;
        let (callback, callbacks) = setup(&stack).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let lease = stack
            .tool_registrar
            .register(ToolRegistration {
                output: None,
                definition: ToolDefinition::new("echo", "echo JSON", json!({"type":"object"}))
                    .unwrap()
                    .with_scheduling(if parallel {
                        rsi_tools_protocol::ToolScheduling::ParallelSafe
                    } else {
                        rsi_tools_protocol::ToolScheduling::Exclusive
                    }),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(2),
                ),
                executor: Arc::new(EchoTool {
                    store: stack.store.clone(),
                    calls: calls.clone(),
                }),
            })
            .unwrap();
        let script = if parallel {
            tool_calls_script(&[("a", "echo", "{}"), ("b", "echo", "{}")])
        } else {
            tool_script()
        };
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(script),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.language", language).await;
        let executor = stack.activate_executor("settlement-effects").await;
        let (submitted, outcome) = stack.submit_and_wait("work").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        let expected = if parallel { 2 } else { 1 };
        assert_eq!(calls.load(Ordering::SeqCst), expected);
        assert_eq!(callback.calls.load(Ordering::SeqCst), expected);
        assert_eq!(callback.confirmed.load(Ordering::SeqCst), expected);
        assert_eq!(callback.unconfirmed.load(Ordering::SeqCst), 0);
        let page = stack
            .store
            .read_domain_states(&submitted.session_id, None, None)
            .await
            .unwrap();
        assert_eq!(
            callback.state.decode(&page.states[0].snapshot).unwrap(),
            expected as u64
        );
        let cursors = stack.store.take_fact_read_cursors();
        let facts = stack
            .store
            .read_facts(
                &submitted.session_id,
                0,
                64,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap()
            .facts;
        let results = facts
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
            .collect::<Vec<_>>();
        assert_eq!(results.len(), expected);
        let controls = stack
            .store
            .read_controls(
                &submitted.session_id,
                0,
                64,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap()
            .records;
        for fact in results {
            assert!(
                !cursors.contains(&(fact.seq() - 1)),
                "committed Tool result {} was fetched again: {cursors:?}",
                fact.seq()
            );
            assert!(controls.iter().any(|record|matches!(record.body(),rsi_agent_session_protocol::AgentControlRecordBody::DomainStateCommitted{commit} if commit.fact_span().is_some_and(|span|span.first_seq()==fact.seq() && span.count()==1))));
        }
        drop(lease);
        assert!(callbacks.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }
}

async fn publish(execution: &dyn TurnExecution, claim: &TurnClaim, bodies: Vec<SessionFactBody>) {
    let PublishAttempt::Published(facts) = execution.publish(claim, bodies).await.unwrap() else {
        panic!("bounded fixture batch");
    };
    execution
        .flush(claim, facts.facts().last().unwrap().seq())
        .await
        .unwrap();
}

#[derive(Debug)]
struct RecoveryTool {
    echo: EchoTool,
    uncertain: bool,
}
#[async_trait]
impl ToolExecutor for RecoveryTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        let result = self.echo.execute(arguments, execution).await?;
        if self.uncertain {
            Err(ToolError::OutcomeUnknown)
        } else {
            Ok(result)
        }
    }
}
#[tokio::test]
async fn a_retained_returned_result_settles_without_reexecuting_the_tool() {
    retained_settlement(false).await;
}
#[tokio::test]
async fn a_retained_uncertain_effect_interrupts_without_reexecuting_or_publishing_a_result() {
    retained_settlement(true).await;
}
#[allow(clippy::too_many_lines)] // One retained identity crosses actual start, retained recovery and durable terminal.
async fn retained_settlement(uncertain: bool) {
    let stack = BaseStack::activate().await;
    let (callback, callbacks) = setup(&stack).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let tool_lease = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "echo JSON", json!({"type":"object"})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: Arc::new(RecoveryTool {
                echo: EchoTool {
                    store: stack.store.clone(),
                    calls: calls.clone(),
                },
                uncertain,
            }),
        })
        .unwrap();
    let language = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(answer_script())])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack
        .activate_language("test.language", language.clone())
        .await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let execution = stack
        .runtime
        .root()
        .lookup_local::<TurnExecutionContract>()
        .unwrap();
    let submitted = turns
        .submit(SubmitTurn {
            session: stack.fresh(header()).await,
            turn_id: TurnId::new("retained-settlement").unwrap(),
            text: "work".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let lease = execution.register("fixture-source".into()).unwrap();
    let claim = execution
        .claim("fixture-source", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let composition = execution.composition(&claim).unwrap();
    let model = claim.header().settings().default_model();
    let source = EffectId::new("source-model").unwrap();
    let snapshot = PreparedCallSnapshot {
        call_id: "source".into(),
        deployment_id: model.deployment().into(),
        model: model.model().into(),
        provider_family: "fixture".into(),
        capability: AiCapability::Language,
        protocol: "fixture".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "fixture".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
        language_settings: Some(
            rsi_ai_protocol::PreparedLanguageSettings::new(
                language.describe(model).unwrap().into_profile(),
                None,
            )
            .unwrap(),
        ),
    };
    let step_id = rsi_agent_session_protocol::StepId::new("source-step").unwrap();
    publish(
        execution.as_ref(),
        &claim,
        vec![
            SessionFactBody::StepStarted {
                turn_id: claim.turn_id().clone(),
                step_id: step_id.clone(),
            },
            SessionFactBody::StepInputsPrepared {
                turn_id: claim.turn_id().clone(),
                step_id,
                decision: rsi_agent_session_protocol::StepInputDecision::enter(vec![
                    rsi_agent_session_protocol::PreparedInput::Claimed {
                        claim: rsi_agent_session_protocol::InputClaimRef::new(
                            claim.accepted_seq(),
                            0,
                        )
                        .unwrap(),
                    },
                ])
                .unwrap(),
            },
        ],
    )
    .await;
    publish(
        execution.as_ref(),
        &claim,
        vec![SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: claim.turn_id().clone(),
            effect_id: source.clone(),
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            snapshot,
        }],
    )
    .await;
    publish(
        execution.as_ref(),
        &claim,
        vec![SessionFactBody::ModelStarted {
            turn_id: claim.turn_id().clone(),
            effect_id: source.clone(),
        }],
    )
    .await;
    publish(
        execution.as_ref(),
        &claim,
        vec![SessionFactBody::ModelAttemptSettled {
            turn_id: claim.turn_id().clone(),
            effect_id: source.clone(),
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                tool_script().into_iter().map(|event| (0, event)),
                true,
            )
            .unwrap(),
        }],
    )
    .await;
    let effect = EffectId::new("retained-tool").unwrap();
    let prepared = composition
        .tools()
        .prepare(
            rsi_tools_protocol::ToolInvocation::new(
                effect.as_str(),
                rsi_tools_protocol::ToolCall {
                    id: "tool-call-1".into(),
                    name: "echo".into(),
                    arguments: json!({"value":42}).try_into().unwrap(),
                },
            )
            .unwrap(),
        )
        .unwrap();
    let identity = prepared.identity().clone();
    publish(
        execution.as_ref(),
        &claim,
        vec![SessionFactBody::ToolIntent {
            turn_id: claim.turn_id().clone(),
            effect_id: effect.clone(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model { effect_id: source },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            identity: identity.clone(),
            name: "echo".into(),
            arguments: json!({"value":42}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        }],
    )
    .await;
    publish(
        execution.as_ref(),
        &claim,
        vec![SessionFactBody::ToolStarted {
            turn_id: claim.turn_id().clone(),
            effect_id: effect,
            identity: identity.clone(),
        }],
    )
    .await;
    let result = prepared
        .start(rsi_tools_protocol::ToolStart {
            cancellation: CancellationToken::new(),
            policy: rsi_tools_protocol::ToolExecutionPolicy {
                mode: SandboxMode::WorkspaceWrite,
                cwd: "/workspace".into(),
                workspace: "/workspace".into(),
            },
            sandbox: Arc::new(TestSandbox),
            job_scope: None,
            extensions: rsi_tools_protocol::ToolExecutionExtensions::default(),
        })
        .await;
    if uncertain {
        assert_eq!(result.unwrap_err(), ToolError::OutcomeUnknown);
        assert!(matches!(composition.tools().query(&identity).unwrap(),
            RetainedToolResult::Failed(failure) if failure.kind == rsi_tools_protocol::RetainedToolFailureKind::OutcomeUnknown));
    } else {
        result.unwrap();
    }

    execution.release(&claim).unwrap();
    drop(lease);
    let executor = stack.activate_executor("recover-settlement").await;
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(outcome) = turns
                .outcome(&submitted.session_id, &submitted.turn_id)
                .await
                .unwrap()
            {
                break outcome;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    if uncertain {
        assert!(matches!(
            outcome,
            TurnOutcome::Interrupted {
                effect: Some(rsi_agent_session_protocol::EffectKind::Tool),
                ..
            }
        ));
        let facts = stack
            .store
            .read_facts(
                &submitted.session_id,
                0,
                64,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap()
            .facts;
        assert!(
            !facts
                .iter()
                .any(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
        );
    } else {
        assert_eq!(outcome, TurnOutcome::Completed);
    }
    assert_eq!(
        language.starts.load(Ordering::SeqCst),
        usize::from(!uncertain)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        callback.calls.load(Ordering::SeqCst),
        usize::from(!uncertain)
    );
    assert!(matches!(
        composition.tools().query(&identity).unwrap(),
        RetainedToolResult::Absent
    ));
    let page = stack
        .store
        .read_domain_states(&submitted.session_id, None, None)
        .await
        .unwrap();
    assert_eq!(
        callback.state.decode(&page.states[0].snapshot).unwrap(),
        u64::from(!uncertain)
    );
    drop(tool_lease);
    assert!(callbacks.dispose().await.is_clean());
    stack.dispose(language_fiber, executor).await;
}

#[tokio::test]
async fn conclusion_and_domain_update_share_the_exact_result_commit_after_region_settlement() {
    use rsi_agent_session_protocol::ModelSelection;
    use rsi_agent_turn_protocol::{CompactionRegion, ManualCompactorContract};
    let stack = BaseStack::activate().await;
    let (callback, callbacks) = setup_conclusion(&stack, true).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let lease = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "echo", json!({"type":"object"})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: Arc::new(EchoTool {
                store: stack.store.clone(),
                calls: calls.clone(),
            }),
        })
        .unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let summarizing = Arc::new(Notify::new());
    let provider = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::GatedStream {
                events: tool_calls_script(&[("first", "echo", "{}"), ("never", "echo", "{}")]),
                waiting_after_first: Arc::clone(&entered),
                release: Arc::clone(&release),
            },
            gated_answer(&summarizing, &Arc::new(Notify::new())),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack
        .activate_language("concluding.provider", provider.clone())
        .await;
    let executor = stack.activate_executor("concluding-executor").await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let compactor = stack
        .runtime
        .root()
        .lookup_local::<ManualCompactorContract>()
        .unwrap();
    let submitted = stack
        .submit_fresh(
            &turns,
            "tool-conclusion",
            &"conclude after one result ".repeat(200),
        )
        .await;
    entered.notified().await;
    let prefix = stack
        .store
        .read_facts(
            &submitted.session_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let region = CompactionRegion {
        turn_id: submitted.turn_id.clone(),
        through_seq: prefix.facts.last().unwrap().seq(),
        start: 0,
        end: 0,
    };
    let mut summary = compactor.compact_region(
        &submitted.session_id,
        region,
        ModelSelection::baseline(header().settings()),
    );
    tokio::select! {
        result = &mut summary => panic!("summary finished before the tool: {result:?}"),
        () = summarizing.notified() => {}
    }
    release.notify_one();
    assert!(summary.await.is_err());
    let outcome = wait_for_outcome(&turns, &submitted).await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(callback.calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    let facts = stack
        .store
        .read_facts(
            &submitted.session_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    let fact = facts
        .iter()
        .find(|fact| {
            matches!(
                fact.body(),
                SessionFactBody::ToolResult {
                    conclusion: Some(_),
                    ..
                }
            )
        })
        .unwrap();
    assert!(facts.iter().any(|record| record.seq() < fact.seq()
        && matches!(record.body(),
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::ContextCompaction,
            attempt, ..
        } if matches!(attempt.terminal(), LanguageEvent::Failed { .. }))));
    let controls = stack
        .store
        .read_controls(
            &submitted.session_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .records;
    assert!(controls.iter().any(|record| matches!(record.body(), rsi_agent_session_protocol::AgentControlRecordBody::DomainStateCommitted { commit } if commit.fact_span().is_some_and(|span| span.first_seq() == fact.seq() && span.count() == 1))));
    drop(lease);
    assert!(callbacks.dispose().await.is_clean());
    stack.dispose(language, executor).await;
}

#[tokio::test]
async fn failed_publication_notification_preserves_the_atomic_result_without_replay() {
    let stack = BaseStack::activate().await;
    let (callback, callbacks) = setup(&stack).await;
    callback.fail_confirmation.store(true, Ordering::SeqCst);
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = stack
        .tool_registrar
        .register(ToolRegistration {
            definition: ToolDefinition::new("echo", "echo", json!({"type":"object"})).unwrap(),
            output: None,
            executor: Arc::new(EchoTool {
                store: stack.store.clone(),
                calls: calls.clone(),
            }),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
        })
        .unwrap();
    let provider = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(tool_script())])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack
        .activate_language("notification.provider", provider.clone())
        .await;
    let executor = stack.activate_executor("notification-executor").await;
    let (submitted, outcome) = stack
        .submit_and_wait("commit before notification failure")
        .await;
    assert!(matches!(outcome, TurnOutcome::Failed { .. }), "{outcome:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(callback.confirmed.load(Ordering::SeqCst), 1);
    assert_eq!(callback.unconfirmed.load(Ordering::SeqCst), 1);
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    let states = stack
        .store
        .read_domain_states(&submitted.session_id, None, None)
        .await
        .unwrap();
    assert_eq!(
        callback.state.decode(&states.states[0].snapshot).unwrap(),
        1
    );
    let facts = stack
        .store
        .read_facts(
            &submitted.session_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    assert_eq!(
        facts
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
            .count(),
        1
    );
    drop(tool);
    assert!(callbacks.dispose().await.is_clean());
    stack.dispose(language, executor).await;
}
