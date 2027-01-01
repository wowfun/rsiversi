use super::*;
use rsi_agent_session_protocol::ToolOrigin;
use rsi_agent_turn_protocol::ProgramToolCalls;
use rsi_tools_protocol::ToolProgramRole;

#[derive(Debug)]
struct Coordinator {
    abandoned: Option<Arc<Abandoned>>,
    denied: bool,
}
#[derive(Debug, Default)]
struct Abandoned {
    entered: CancellationToken,
    release: CancellationToken,
}
#[derive(Debug)]
struct AbandonedTool(Arc<Abandoned>);
#[async_trait]
impl ToolExecutor for AbandonedTool {
    async fn execute(
        &self,
        _: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        self.0.entered.cancel();
        tokio::select! { biased;
            () = execution.cancellation.cancelled() => Err(ToolError::Cancelled),
            () = self.0.release.cancelled() => ToolResult::new(json!({"settled":true}), vec![], false),
        }
    }
}

#[async_trait]
impl ToolExecutor for Coordinator {
    async fn execute(
        &self,
        _: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        let calls = execution
            .extension::<ProgramToolCalls>()
            .expect("exact coordinator capability");
        let definitions = calls.0.definitions();
        assert!(Arc::ptr_eq(&definitions, &calls.0.definitions()));
        assert_eq!(
            definitions
                .iter()
                .map(ToolDefinition::name)
                .collect::<Vec<_>>(),
            ["echo"]
        );
        assert!(matches!(
            calls
                .0
                .call("run_code".into(), json!({}), CancellationToken::new())
                .await,
            Err(ToolError::Unknown(_))
        ));
        if let Some(abandoned) = &self.abandoned {
            let call = calls
                .0
                .call("echo".into(), json!({}), CancellationToken::new());
            tokio::pin!(call);
            tokio::select! {
                _ = &mut call => panic!("nested call must remain unsettled"),
                () = abandoned.entered.cancelled() => {},
            }
            // Drop the dispatch waiter after actual Tool start, then complete the script.
            return ToolResult::new(json!({"summary":"CURATED_PROGRAM_OUTPUT"}), vec![], false);
        }
        let result = calls
            .0
            .call(
                "echo".into(),
                json!({"private":"INTERNAL_RESULT_NOT_MODEL_INPUT"}),
                CancellationToken::new(),
            )
            .await?;
        assert_eq!(result.is_error, self.denied);
        if self.denied {
            assert_eq!(result.value["rejected"], true);
            assert!(
                result.value["message"]
                    .as_str()
                    .unwrap()
                    .contains("nested call denied")
            );
            assert!(result.enforcement.is_empty());
        }
        ToolResult::new(json!({"summary":"CURATED_PROGRAM_OUTPUT"}), vec![], false)
    }
}

#[tokio::test]
async fn internal_calls_use_durable_program_provenance_and_only_curated_output_reaches_model() {
    check_program_policy(None, false).await;
}

#[derive(Debug)]
struct NestedPolicy(bool);
#[async_trait]
impl rsi_agent_composition_protocol::ToolPolicy for NestedPolicy {
    async fn decide(
        &self,
        _: &rsi_agent_composition_protocol::ContributionContext,
        request: &rsi_agent_composition_protocol::ToolPolicyRequest<'_>,
        _: CancellationToken,
    ) -> rsi_agent_composition_protocol::ContributionResult<
        rsi_agent_composition_protocol::ToolPolicyDecision,
    > {
        use rsi_agent_composition_protocol::ToolPolicyDecision;
        assert_eq!(
            request.name, "echo",
            "only the nested Tool needs this policy"
        );
        Ok(if self.0 {
            ToolPolicyDecision::Deny {
                reason: "nested call denied".into(),
            }
        } else {
            ToolPolicyDecision::RequireApproval
        })
    }
}

#[tokio::test]
async fn internal_calls_obey_frozen_policy_and_live_approval_before_start() {
    check_program_policy(Some(false), false).await;
    check_program_policy(Some(true), false).await;
}

#[allow(
    clippy::too_many_lines,
    reason = "One public executor fixture compares allowed, approval-required and denied nested calls."
)]
async fn check_program_policy(policy: Option<bool>, abandon: bool) {
    let abandoned = abandon.then(|| Arc::new(Abandoned::default()));
    let stack = BaseStack::activate().await;
    let callbacks = if let Some(deny) = policy {
        Some(
            contributions::install(
                &stack,
                vec![
                    rsi_agent_composition_protocol::ContributionRegistration::new(
                        rsi_agent_session_protocol::ContributionId::new("test.nested-policy")
                            .unwrap(),
                        0,
                        rsi_agent_composition_protocol::ContributionKind::ToolPolicy(
                            ToolPolicyScope::Named("echo"),
                            Arc::new(NestedPolicy(deny)),
                        ),
                    ),
                ],
            )
            .await,
        )
    } else {
        None
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let echo = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "echo JSON", json!({"type":"object"}))
                .unwrap()
                .with_program_role(ToolProgramRole::Callable),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: abandoned.as_ref().map_or_else(
                || {
                    Arc::new(EchoTool {
                        store: stack.store.clone(),
                        calls: calls.clone(),
                    }) as Arc<dyn ToolExecutor>
                },
                |state| Arc::new(AbandonedTool(state.clone())) as Arc<dyn ToolExecutor>,
            ),
        })
        .unwrap();
    let coordinator_lease = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new(
                "run_code",
                "execute a program",
                json!({"type":"object"}),
            )
            .unwrap()
            .with_program_role(ToolProgramRole::Coordinator),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: Arc::new(Coordinator {
                denied: policy == Some(true),
                abandoned: abandoned.clone(),
            }),
        })
        .unwrap();
    let provider = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(tool_calls_script(&[("program-1", "run_code", "{}")])),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack
        .activate_language("test.program", provider.clone())
        .await;
    let executor = stack.activate_executor("program-executor").await;
    let release = async {
        if let Some(state) = &abandoned {
            state.entered.cancelled().await;
            // Keep the nested effect pending until the coordinator's retained result exists.
            loop {
                let facts = stack
                    .store
                    .read_facts(
                        header().session_id(),
                        0,
                        128,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                    )
                    .await
                    .unwrap();
                let identity = facts
                    .facts
                    .iter()
                    .find_map(|fact| match fact.body() {
                        SessionFactBody::ToolIntent {
                            identity,
                            program_role: ToolProgramRole::Coordinator,
                            ..
                        } => Some(identity),
                        _ => None,
                    })
                    .unwrap();
                if matches!(
                    stack.tool_runtime().query(identity).unwrap(),
                    RetainedToolResult::Returned(_)
                ) {
                    break;
                }
                tokio::task::yield_now().await;
            }
            // With the paused clock, advance only after ready coordinator work drains.
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            state.release.cancel();
        }
    };
    let ((submitted, outcome), ()) = tokio::join!(stack.submit_and_wait("execute"), release);
    let facts = stack
        .store
        .read_facts(
            &submitted.session_id,
            0,
            128,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    if policy == Some(true) {
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(calls.load(Ordering::Acquire), 0);
        assert!(facts.iter().any(|fact| matches!(
            fact.body(),
            SessionFactBody::ToolRejected {
                origin: ToolOrigin::Program { ordinal: 1, .. },
                ..
            }
        )));
        assert!(!facts.iter().any(|fact| matches!(
            fact.body(),
            SessionFactBody::ToolIntent {
                origin: ToolOrigin::Program { .. },
                ..
            }
        )));
        drop(echo);
        drop(coordinator_lease);
        assert!(callbacks.unwrap().dispose().await.is_clean());
        stack.dispose(language, executor).await;
        return;
    }
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(calls.load(Ordering::Acquire), usize::from(!abandon));
    if policy == Some(false) {
        assert!(facts.iter().any(|fact| matches!(
            fact.body(),
            SessionFactBody::ToolIntent {
                origin: ToolOrigin::Program { .. },
                approval: Some(ApprovalOutcome {
                    decision: ApprovalDecision::AllowOnce,
                    ..
                }),
                ..
            }
        )));
    }
    let coordinator = facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ToolIntent {
                effect_id,
                program_role: ToolProgramRole::Coordinator,
                origin: ToolOrigin::Model { .. },
                ..
            } => Some(effect_id),
            _ => None,
        })
        .unwrap();
    assert!(facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::ToolIntent {
        origin: ToolOrigin::Program { parent_effect_id, ordinal: 1 }, program_role: ToolProgramRole::Callable, ..
    } if parent_effect_id == coordinator)));
    if !abandon {
        assert!(
            serde_json::to_string(&facts)
                .unwrap()
                .contains("INTERNAL_RESULT_NOT_MODEL_INPUT")
        );
    }
    let nested = facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ToolIntent {
                origin: ToolOrigin::Program { ordinal: 1, .. },
                effect_id,
                ..
            } => Some(effect_id),
            _ => None,
        })
        .unwrap();
    let nested_result = facts
        .iter()
        .find(|fact| {
            matches!(fact.body(), SessionFactBody::ToolResult {
        effect_id, ..
    } if effect_id == nested)
        })
        .expect("nested outcome must be durable");
    let coordinator_result = facts
        .iter()
        .find(|fact| {
            matches!(fact.body(), SessionFactBody::ToolResult {
        effect_id, ..
    } if effect_id == coordinator)
        })
        .expect("coordinator outcome must be durable");
    assert!(nested_result.seq() < coordinator_result.seq());
    {
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let wire = serde_json::to_string(&requests[1]).unwrap();
        assert!(wire.contains("CURATED_PROGRAM_OUTPUT"));
        assert!(!wire.contains("INTERNAL_RESULT_NOT_MODEL_INPUT"));
    }
    drop(echo);
    drop(coordinator_lease);
    if let Some(callbacks) = callbacks {
        assert!(callbacks.dispose().await.is_clean());
    }
    stack.dispose(language, executor).await;
}

#[tokio::test(start_paused = true)]
async fn completed_coordinator_settles_abandoned_started_call_without_cancelling_turn() {
    check_program_policy(None, true).await;
}

#[derive(Debug)]
struct FailingCoordinator {
    observed: Arc<AtomicBool>,
    malformed: bool,
}

#[async_trait]
impl ToolExecutor for FailingCoordinator {
    async fn execute(
        &self,
        _: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        let calls = execution.extension::<ProgramToolCalls>().unwrap();
        let input = if self.malformed {
            (0..=rsi_tools_protocol::MAXIMUM_TOOL_JSON_DEPTH)
                .fold(Value::Null, |inner, _| Value::Array(vec![inner]))
        } else {
            json!({})
        };
        let error = calls
            .0
            .call("echo".into(), input, execution.cancellation)
            .await
            .unwrap_err();
        if self.malformed {
            self.observed
                .store(matches!(error, ToolError::Execution(_)), Ordering::SeqCst);
            return ToolResult::new(json!("caught"), vec![], false);
        }
        assert_eq!(error, ToolError::OutcomeUnknown);
        self.observed.store(true, Ordering::SeqCst);
        Err(error)
    }
}

#[tokio::test]
async fn nested_uncertainty_reaches_coordinator_as_typed_failure_before_turn_interruption() {
    check_program_failure(false).await;
}

#[tokio::test]
async fn catching_invalid_nested_arguments_cannot_clear_the_dispatched_failure() {
    check_program_failure(true).await;
}

async fn check_program_failure(malformed: bool) {
    let stack = BaseStack::activate().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(AtomicBool::new(false));
    let echo = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "uncertain", json!({"type":"object"}))
                .unwrap()
                .with_program_role(ToolProgramRole::Callable),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: Arc::new(super::tool_execution::UncertainTool(calls.clone())),
        })
        .unwrap();
    let coordinator = stack
        .tool_registrar
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("run_code", "program", json!({"type":"object"}))
                .unwrap()
                .with_program_role(ToolProgramRole::Coordinator),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: Arc::new(FailingCoordinator {
                observed: observed.clone(),
                malformed,
            }),
        })
        .unwrap();
    let provider = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(tool_calls_script(
            &[("program", "run_code", "{}")],
        ))])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack.activate_language("program-uncertain", provider).await;
    let executor = stack.activate_executor("program-uncertain-executor").await;
    let (submitted, outcome) = stack.submit_and_wait("execute").await;
    let started = usize::from(!malformed);
    if malformed {
        assert!(
            matches!(&outcome, TurnOutcome::Failed { code, .. } if code == "tool.execution"),
            "{outcome:?}"
        );
    } else {
        assert!(matches!(outcome, TurnOutcome::Interrupted { .. }));
    }
    assert_eq!(calls.load(Ordering::SeqCst), started);
    assert!(observed.load(Ordering::SeqCst));
    let facts = stack
        .store
        .read_facts(
            &submitted.session_id,
            0,
            128,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    assert_eq!(
        facts
            .iter()
            .filter(|fact| matches!(fact.body(), SessionFactBody::ToolStarted { .. }))
            .count(),
        1 + started
    );
    assert!(
        !facts
            .iter()
            .any(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
    );
    drop((echo, coordinator));
    stack.dispose(language, executor).await;
}

#[derive(Debug)]
struct Pair {
    both_started: Barrier,
    settled: AtomicUsize,
}
#[async_trait]
impl ToolExecutor for Pair {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        self.both_started.wait().await;
        self.settled.fetch_add(1, Ordering::Release);
        ToolResult::new(arguments.into_value(), vec![], false)
    }
}

#[derive(Debug)]
struct PairCoordinator;
#[async_trait]
impl ToolExecutor for PairCoordinator {
    async fn execute(
        &self,
        _: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        let calls = execution.extension::<ProgramToolCalls>().unwrap();
        let call = |n: u8| {
            calls.0.call(
                "echo".into(),
                json!({"n":n}),
                execution.cancellation.clone(),
            )
        };
        let (left, right) = tokio::try_join!(call(19), call(23))?;
        let total = left.value["n"].as_u64().unwrap() + right.value["n"].as_u64().unwrap();
        ToolResult::new(json!({"total":total}), vec![], false)
    }
}

#[derive(Debug, Default)]
struct OrderedProgramBatch(AtomicUsize);

#[async_trait]
impl rsi_agent_composition_protocol::PostToolContributor for OrderedProgramBatch {
    async fn contribute(
        &self,
        _: &rsi_agent_composition_protocol::ContributionContext,
        settled: &[rsi_agent_composition_protocol::SettledToolCall],
        _: CancellationToken,
    ) -> rsi_agent_composition_protocol::ContributionResult<
        rsi_agent_composition_protocol::ContributionOutput,
    > {
        let ordinals = settled
            .iter()
            .map(|call| match call.request().body() {
                SessionFactBody::ToolIntent {
                    origin: ToolOrigin::Program { ordinal, .. },
                    arguments,
                    ..
                } => {
                    let SessionFactBody::ToolResult { result, .. } = call.settlement().body()
                    else {
                        panic!("expected successful nested result")
                    };
                    assert_eq!(**arguments, result.value);
                    *ordinal
                }
                _ => panic!("expected nested call"),
            })
            .collect::<Vec<_>>();
        assert_eq!(ordinals, [1, 2]);
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(rsi_agent_composition_protocol::ContributionOutput::default())
    }
}

#[tokio::test]
async fn sdk_bindings_run_concurrently_and_direct_model_access_is_unknown() {
    use rsi_agent_composition_protocol::{
        ContributionKind, ContributionRegistration, PostToolScope,
    };
    use rsi_agent_session_protocol::ContributionId;
    for direct in [false, true] {
        let stack = BaseStack::activate().await;
        let observed = Arc::new(contributions::Advice::default());
        let batches = Arc::new(OrderedProgramBatch::default());
        let callbacks = contributions::install(
            &stack,
            vec![
                ContributionRegistration::new(
                    ContributionId::new("test.model-only").unwrap(),
                    0,
                    ContributionKind::ToolAdvice(observed.clone()),
                ),
                ContributionRegistration::new(
                    ContributionId::new("test.program-order").unwrap(),
                    1,
                    ContributionKind::PostTool(PostToolScope::Successful("echo"), batches.clone()),
                ),
            ],
        )
        .await;
        let pair = Arc::new(Pair {
            both_started: Barrier::new(2),
            settled: AtomicUsize::new(0),
        });
        let register = |name, role, scheduling, executor| {
            stack
                .tool_registrar
                .register(ToolRegistration {
                    output: None,
                    definition: ToolDefinition::new(name, "program test", json!({"type":"object"}))
                        .unwrap()
                        .with_scheduling(scheduling)
                        .with_program_role(role),
                    run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                        std::time::Duration::from_secs(2),
                    ),
                    executor,
                })
                .unwrap()
        };
        let echo = register(
            "echo",
            ToolProgramRole::Callable,
            ToolScheduling::ParallelSafe,
            pair.clone(),
        );
        let coordinator = register(
            "run_code",
            ToolProgramRole::Coordinator,
            ToolScheduling::Exclusive,
            Arc::new(PairCoordinator),
        );
        let provider = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(tool_calls_script(&[(
                    "program",
                    if direct { "echo" } else { "run_code" },
                    "{}",
                )])),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language = stack
            .activate_language("program-pair", provider.clone())
            .await;
        let executor = stack.activate_executor("program-pair-executor").await;
        let (_, outcome) = stack.submit_and_wait("execute").await;
        if direct {
            assert!(
                matches!(&outcome,TurnOutcome::Failed { code, .. } if code == "UNKNOWN_TOOL"),
                "{outcome:?}"
            );
            assert_eq!(pair.settled.load(Ordering::Acquire), 0);
        } else {
            assert_eq!(outcome, TurnOutcome::Completed);
            assert_eq!(pair.settled.load(Ordering::Acquire), 2);
            assert_eq!(*observed.0.lock().unwrap(), [("run_code".into(), 1)]);
        }
        assert_eq!(batches.0.load(Ordering::Relaxed), usize::from(!direct));
        assert!(callbacks.dispose().await.is_clean());
        {
            let requests = provider.requests.lock().unwrap();
            assert_eq!(requests[0].tools().len(), 1);
            let coordinator = &requests[0].tools()[0];
            assert_eq!(coordinator.name(), "run_code");
            if !direct {
                assert!(
                    std::ptr::eq(
                        coordinator.input_schema(),
                        requests[1].tools()[0].input_schema()
                    ),
                    "unchanged SDK schemas were rebuilt"
                );
            }
            assert_eq!(
                coordinator.input_schema()["$defs"]["echo"]["type"],
                "object"
            );
        }
        drop((echo, coordinator));
        stack.dispose(language, executor).await;
    }
}

#[derive(Debug, Default)]
struct ProgramApproval(AtomicUsize);
#[async_trait]
impl Approval for ProgramApproval {
    async fn ask(
        &self,
        request: ApprovalRequest,
        _: CancellationToken,
    ) -> rsi_approval_protocol::Result<ApprovalOutcome> {
        assert_eq!(request.action(), "run tool run_code");
        assert!(request.reason().contains("outlive this turn"));
        assert_eq!(request.review().unwrap().sandbox, "workspace-write");
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(ApprovalOutcome {
            decision: ApprovalDecision::AllowOnce,
            answerer: "test".into(),
            reason: None,
        })
    }
}

#[derive(Debug)]
struct InspectScope;
#[async_trait]
impl ToolExecutor for InspectScope {
    async fn execute(
        &self,
        _: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        assert!(execution.extension::<rsi_jobs::BackgroundJobs>().is_some());
        ToolResult::new(json!(execution.policy().mode.as_str()), vec![], false)
    }
}

#[derive(Debug)]
struct RunScoped;
#[async_trait]
impl ToolExecutor for RunScoped {
    async fn execute(
        &self,
        _: ToolArguments,
        execution: ToolExecution,
    ) -> ToolResultType<ToolResult> {
        let calls = execution.extension::<ProgramToolCalls>().unwrap();
        let call = |name: &str, args| {
            calls
                .0
                .call(name.to_owned(), args, CancellationToken::new())
        };
        assert!(matches!(
            call(
                "write",
                json!({"sandbox_permissions":"danger-full-access","justification":"escape"})
            )
            .await,
            Err(ToolError::InvalidInput(_))
        ));
        for name in ["bash", "pwsh", "write", "edit", "apply_patch"] {
            assert_eq!(
                call(name, json!({})).await?.value,
                execution.policy().mode.as_str()
            );
        }
        assert_eq!(call("echo", json!({})).await?.value, "read-only");
        ToolResult::new(json!("done"), vec![], false)
    }
}

#[tokio::test]
async fn approved_elevation_and_job_authority_apply_only_inside_one_coordinator() {
    let approval = Arc::new(ProgramApproval::default());
    let stack = BaseStack::activate_with_answerer(approval.clone()).await;
    let mut leases = Vec::new();
    for name in [
        "run_code",
        "bash",
        "pwsh",
        "write",
        "edit",
        "apply_patch",
        "echo",
    ] {
        let (role, executor): (_, Arc<dyn ToolExecutor>) = if name == "run_code" {
            (ToolProgramRole::Coordinator, Arc::new(RunScoped))
        } else {
            (ToolProgramRole::Callable, Arc::new(InspectScope))
        };
        leases.push(
            stack
                .tool_registrar
                .register(ToolRegistration {
                    output: None,
                    definition: ToolDefinition::new(name, "scope", json!({"type":"object"}))
                        .unwrap()
                        .with_program_role(role),
                    run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                        std::time::Duration::from_secs(5),
                    ),
                    executor,
                })
                .unwrap(),
        );
    }
    let provider = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(tool_calls_script(&[(
                "first",
                "run_code",
                r#"{"sandbox_permissions":"workspace-write","justification":"write local output"}"#,
            )])),
            StartOutcome::Stream(tool_calls_script(&[("next", "run_code", "{}")])),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack.activate_language("test.scoped", provider).await;
    let executor = stack.activate_executor("scoped-executor").await;
    let (_, outcome) = stack
        .submit_and_wait_with_sandbox("run", Some(SandboxMode::ReadOnly))
        .await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(approval.0.load(Ordering::Relaxed), 1);
    drop(leases);
    stack.dispose(language, executor).await;
}
