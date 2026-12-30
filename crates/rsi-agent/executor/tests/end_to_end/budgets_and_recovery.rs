use super::*;
use std::time::Duration;

#[derive(Debug)]
struct UnknownFinalizer {
    entered: Notify,
    release: CancellationToken,
    settled: AtomicUsize,
}
#[async_trait]
impl TurnFinalizer for UnknownFinalizer {
    async fn finalize(
        &self,
        _: &TurnFinalizationContext,
    ) -> FinalizationResult<TurnFinalizationReport> {
        self.entered.notify_one();
        self.release.cancelled().await;
        self.settled.fetch_add(1, Ordering::SeqCst);
        Err(TurnFinalizationError::OutcomeUnknown)
    }
}

#[tokio::test]
async fn unknown_finalizer_settles_before_kernel_classifies_durable_cancellation() {
    for cancel in [false, true] {
        let stack = BaseStack::activate().await;
        let starts = Arc::new(AtomicUsize::new(0));
        let fixture = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(answer_script())])),
            requests: Mutex::new(vec![]),
            starts: starts.clone(),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language = stack
            .activate_language("test.language.finalizer-unknown", fixture)
            .await;
        let (owner, context) =
            rsi_agent_testkit::activate_contribution_owner(&stack.runtime.root())
                .await
                .unwrap();
        let finalizer = Arc::new(UnknownFinalizer {
            entered: Notify::new(),
            release: CancellationToken::new(),
            settled: AtomicUsize::new(0),
        });
        let lease = stack
            .runtime
            .root()
            .lookup_local::<TurnFinalizationContract>()
            .unwrap()
            .register(
                &context.registration_context().unwrap(),
                "unknown-finalizer".into(),
                finalizer.clone(),
            )
            .unwrap();
        let executor = stack.activate_executor("executor-finalizer-unknown").await;
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let submitted = stack
            .submit_fresh(&turns, "session-e2e", "finish once")
            .await;
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            finalizer.entered.notified(),
        )
        .await
        .unwrap();
        if cancel {
            turns
                .cancel(&submitted.session_id, &submitted.turn_id, None)
                .await
                .unwrap();
        }
        assert!(
            turns
                .outcome(&submitted.session_id, &submitted.turn_id)
                .await
                .unwrap()
                .is_none()
        );
        finalizer.release.cancel();
        let outcome = wait_for_outcome(&turns, &submitted).await;
        if cancel {
            assert_eq!(outcome, TurnOutcome::Cancelled);
        } else {
            assert!(matches!(
                outcome,
                TurnOutcome::Interrupted {
                    effect: Some(rsi_agent_session_protocol::EffectKind::Tool),
                    ..
                }
            ));
        }
        assert_eq!(finalizer.settled.load(Ordering::SeqCst), 1);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        drop(turns);
        drop(lease);
        assert!(owner.dispose().await.is_clean());
        stack.dispose(language, executor).await;
    }
}

#[tokio::test]
async fn cancellation_bounds_a_provider_prepare_that_never_returns() {
    let stack = BaseStack::activate().await;
    let fixture = Arc::new(PendingLanguage {
        entered: Arc::new(Notify::new()),
    });
    let language_fiber = stack
        .runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "test.language.pending-prepare",
                "language",
                UpdateMode::Replayable,
                Arc::new(PendingLanguageFactory {
                    fixture: fixture.clone(),
                }),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let executor_fiber = stack.activate_executor("executor-elapsed-budget").await;

    let (result, ()) = tokio::join!(
        stack.submit_and_wait_with_header("never prepare", None, header()),
        async {
            fixture.entered.notified().await;
            stack.cancel_current().await;
        }
    );
    assert_eq!(result.1, TurnOutcome::Cancelled);
    stack.dispose(language_fiber, executor_fiber).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // Keep admission, terminal eviction, retained settlement, and final generation release in one public scenario.
async fn cancellation_retires_an_admitted_tool_after_it_settles() {
    let stack = BaseStack::activate().await;
    let (observer, observer_owner) = observation::install(&stack).await;
    observer.release.cancel();
    let tools = Arc::clone(&stack.tool_registrar);
    let entered = Arc::new(Notify::new());
    let release = CancellationToken::new();
    let tool_lease = tools
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "delayed", json!({"type":"object"})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(2),
            ),
            executor: Arc::new(NonCooperativeTool {
                entered: Arc::clone(&entered),
                release: release.clone(),
            }),
        })
        .unwrap();
    let fixture = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(tool_script())])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack
        .activate_language("test.language.elapsed-tool", fixture)
        .await;
    let executor_fiber = stack
        .activate_executor_with_config(
            json!({"executor_id":"executor-elapsed-tool","observe_execution":true,"retained_tool_wait_ms":1_000}),
        )
        .await;
    let fresh = stack.fresh(header()).await;
    let tool_runtime = stack.tool_runtime();

    let turn = tokio::spawn({
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        async move {
            let submitted = turns
                .submit(SubmitTurn {
                    reasoning_effort: None,
                    turn_id: client_turn_id(),
                    session: fresh,
                    text: "delay the tool".into(),
                    model: None,
                    sandbox: None,
                })
                .await
                .unwrap();
            loop {
                if let Some(outcome) = turns
                    .outcome(&submitted.session_id, &submitted.turn_id)
                    .await
                    .unwrap()
                {
                    break (submitted, outcome);
                }
                tokio::task::yield_now().await;
            }
        }
    });
    entered.notified().await;
    assert_eq!(observer.tool_intervals.load(Ordering::SeqCst), 1);
    stack.cancel_current().await;
    drop(stack.composition.pin.lock().unwrap().take());
    let (submitted, outcome) = tokio::time::timeout(std::time::Duration::from_secs(2), turn)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(outcome, TurnOutcome::Cancelled));
    assert_eq!(
        stack.composition.owner_drops.load(Ordering::Acquire),
        0,
        "a retained Tool must keep its exact generation alive after the resident session is terminal"
    );
    let identity = stack
        .store
        .read_facts(
            &submitted.session_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts
        .into_iter()
        .find_map(|fact| match fact.into_body() {
            SessionFactBody::ToolStarted { identity, .. } => Some(identity),
            _ => None,
        })
        .expect("durable ToolStarted identity");

    let work = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap()
        .controlled_work(&submitted.session_id, &submitted.turn_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        work.status(),
        rsi_agent_turn_protocol::ControlledWorkStatus::Running,
        "durable cancelled terminal precedes retained Tool settlement"
    );

    assert!(
        observer.result.lock().unwrap().is_none(),
        "end cannot precede retained Tool settlement"
    );
    release.cancel();
    assert_eq!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            work.wait(CancellationToken::new())
        )
        .await
        .unwrap(),
        rsi_agent_turn_protocol::ControlledWorkStatus::Settled
    );
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if tool_runtime.query(&identity).unwrap() == RetainedToolResult::Absent {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cancelled terminal must retire the later-settled retained Tool identity");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while stack.composition.owner_drops.load(Ordering::Acquire) != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the retained Tool's final pin must release after settlement");

    tokio::time::timeout(std::time::Duration::from_secs(2), observer.ended.notified())
        .await
        .unwrap();
    assert_eq!(
        observer.result.lock().unwrap().unwrap().controlled_work,
        rsi_agent_turn_protocol::ControlledWorkStatus::Settled
    );
    assert!(executor_fiber.dispose().await.is_clean());
    assert!(observer_owner.dispose().await.is_clean());
    drop(tool_lease);
    drop(tools);
    assert!(language_fiber.dispose().await.is_clean());
    stack.dispose_services().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // Follow both cancellation and successful Tool completion through the same fenced handoff.
async fn unconfirmed_executor_cleanup_blocks_replacement_after_tool_settlement() {
    for cancel in [false, true] {
        let stack = BaseStack::activate().await;
        let tools = Arc::clone(&stack.tool_registrar);
        let entered = Arc::new(Notify::new());
        let release = CancellationToken::new();
        let tool_lease = tools
            .register(ToolRegistration {
                output: None,
                definition: ToolDefinition::new("echo", "delayed", json!({"type":"object"}))
                    .unwrap(),
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(2),
                ),
                executor: Arc::new(NonCooperativeTool {
                    entered: Arc::clone(&entered),
                    release: release.clone(),
                }),
            })
            .unwrap();
        let fixture = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(tool_script())])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language = stack
            .activate_language("test.language.fenced-tool", fixture.clone())
            .await;
        let first = stack.activate_executor("executor-before-fence").await;
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let submitted = stack
            .submit_fresh(&turns, "session-e2e", "retain pending tool")
            .await;
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        let work = turns
            .controlled_work(&submitted.session_id, &submitted.turn_id)
            .unwrap()
            .unwrap();
        assert!(first.dispose().await.is_clean());
        assert_eq!(
            work.status(),
            rsi_agent_turn_protocol::ControlledWorkStatus::Unsettled
        );
        let replacement = stack.activate_executor("executor-after-fence").await;
        if cancel {
            stack.cancel_current().await;
        }
        let tool_runtime = stack.tool_runtime();
        drop(stack.composition.pin.lock().unwrap().take());
        assert_eq!(stack.composition.owner_drops.load(Ordering::Acquire), 0);
        let identity = stack
            .store
            .read_facts(
                &submitted.session_id,
                0,
                64,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap()
            .facts
            .into_iter()
            .find_map(|fact| match fact.into_body() {
                SessionFactBody::ToolStarted { identity, .. } => Some(identity),
                _ => None,
            })
            .unwrap();
        assert!(matches!(
            tool_runtime.query(&identity).unwrap(),
            RetainedToolResult::Pending
        ));
        release.cancel();
        tokio::time::timeout(Duration::from_secs(1), async {
            while matches!(
                tool_runtime.query(&identity).unwrap(),
                RetainedToolResult::Pending
            ) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // Permit several claim-admission retries after the Tool has settled.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            work.status(),
            rsi_agent_turn_protocol::ControlledWorkStatus::Unsettled
        );
        assert_eq!(
            turns
                .outcome(&submitted.session_id, &submitted.turn_id)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            fixture.starts.load(Ordering::Acquire),
            1,
            "replacement must not issue another model effect"
        );
        assert!(
            !matches!(
                tool_runtime.query(&identity).unwrap(),
                RetainedToolResult::Absent
            ),
            "uncommitted retained evidence must survive refused takeover"
        );
        assert_eq!(stack.composition.owner_drops.load(Ordering::Acquire), 0);
        drop((tool_runtime, turns, tool_lease, tools));
        stack.dispose(language, replacement).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_tool_retirement_does_not_block_the_next_claim() {
    let stack = BaseStack::activate().await;
    let tools = Arc::clone(&stack.tool_registrar);
    let entered = Arc::new(Notify::new());
    let release = CancellationToken::new();
    let tool_lease = tools
        .register(ToolRegistration {
            output: None,
            definition: ToolDefinition::new("echo", "delayed", json!({"type":"object"})).unwrap(),
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_mins(1),
            ),
            executor: Arc::new(NonCooperativeTool {
                entered: Arc::clone(&entered),
                release: release.clone(),
            }),
        })
        .unwrap();
    let fixture = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(tool_script()),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack
        .activate_language("test.language.nonblocking-retirement", fixture)
        .await;
    let executor_fiber = stack
        .activate_executor_with_config(json!({
            "executor_id":"executor-nonblocking-retirement",
            "retained_tool_wait_ms":200
        }))
        .await;

    let first = tokio::spawn({
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let fresh = stack.fresh(header()).await;
        async move {
            let submitted = turns
                .submit(SubmitTurn {
                    reasoning_effort: None,
                    turn_id: client_turn_id(),
                    session: fresh,
                    text: "delay the tool".into(),
                    model: None,
                    sandbox: None,
                })
                .await
                .unwrap();
            loop {
                if let Some(outcome) = turns
                    .outcome(&submitted.session_id, &submitted.turn_id)
                    .await
                    .unwrap()
                {
                    break (submitted, outcome);
                }
                tokio::task::yield_now().await;
            }
        }
    });
    entered.notified().await;
    stack.cancel_current().await;
    let (submitted, first_outcome) = first.await.unwrap();
    assert!(matches!(first_outcome, TurnOutcome::Cancelled));

    let (_, second_outcome) = stack
        .resume_and_wait("the next claim must run", submitted.session_id)
        .await;
    assert_eq!(second_outcome, TurnOutcome::Completed);

    drop(stack.composition.pin.lock().unwrap().take());
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while stack.composition.owner_drops.load(Ordering::Acquire) != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the retirement deadline must release its exact generation pin");

    release.cancel();
    drop(tool_lease);
    drop(tools);
    stack.dispose(language_fiber, executor_fiber).await;
}

#[tokio::test]
async fn hanging_finalizer_becomes_a_durable_bounded_failure() {
    let stack = BaseStack::activate().await;
    let fixture = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(answer_script())])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack
        .activate_language("test.language.hanging-finalizer", fixture)
        .await;
    let finalization = stack
        .runtime
        .root()
        .lookup_local::<TurnFinalizationContract>()
        .unwrap();
    let entered = Arc::new(Notify::new());
    let (finalizer_owner, finalizer_context) =
        rsi_agent_testkit::activate_contribution_owner(&stack.runtime.root())
            .await
            .unwrap();
    let credential = finalizer_context.registration_context().unwrap();
    let finalizer_lease = finalization
        .register(
            &credential,
            "hanging-test-finalizer".into(),
            Arc::new(HangingFinalizer {
                entered: Arc::clone(&entered),
            }),
        )
        .unwrap();
    let executor_fiber = stack
        .activate_executor_with_config(json!({
            "executor_id": "executor-finalization-timeout",
            "finalization_wait_ms": 10
        }))
        .await;

    let (submitted, outcome) = stack.submit_and_wait("finish with a stuck finalizer").await;
    entered.notified().await;
    assert!(matches!(
        outcome,
        TurnOutcome::Failed { code, .. } if code == "turn.finalization_timeout"
    ));
    let observation = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap()
        .controlled_work(&submitted.session_id, &submitted.turn_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            observation.wait(CancellationToken::new())
        )
        .await
        .unwrap(),
        rsi_agent_turn_protocol::ControlledWorkStatus::Unsettled
    );

    drop(finalizer_lease);
    assert!(finalizer_owner.dispose().await.is_clean());
    drop(finalization);
    stack.dispose(language_fiber, executor_fiber).await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The three-turn public-seam interleaving is clearer as one linear timeline.
async fn checkpoint_after_a_later_acceptance_cannot_cross_the_claim_acceptance_fence() {
    let stack = BaseStack::activate().await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let first = turns
        .submit(SubmitTurn {
            reasoning_effort: None,
            turn_id: client_turn_id(),
            session: stack.fresh(header()).await,
            text: "first".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let second = turns
        .submit(SubmitTurn {
            reasoning_effort: None,
            turn_id: client_turn_id(),
            session: SubmitSession::Resume(turns.prepare_resume(&first.session_id).await.unwrap()),
            text: "second private".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let third = turns
        .submit(SubmitTurn {
            reasoning_effort: None,
            turn_id: client_turn_id(),
            session: SubmitSession::Resume(turns.prepare_resume(&first.session_id).await.unwrap()),
            text: "third private".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();

    let execution = stack
        .runtime
        .root()
        .lookup_local::<TurnExecutionContract>()
        .unwrap();
    let lease = execution.register("checkpoint-builder".into()).unwrap();
    let first_claim = execution
        .claim("checkpoint-builder", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_claim.turn_id(), &first.turn_id);
    let context_builder = execution
        .composition(&first_claim)
        .unwrap()
        .context_builder();
    let terminal = match execution
        .publish(
            &first_claim,
            vec![SessionFactBody::TurnTerminal {
                turn_id: first.turn_id.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            }],
        )
        .await
        .unwrap()
    {
        PublishAttempt::Published(facts) => facts.into_facts(),
        PublishAttempt::FlushRequired { .. } => panic!("terminal unexpectedly required a flush"),
    };
    execution
        .flush(&first_claim, terminal.last().unwrap().seq())
        .await
        .unwrap();

    let mut fold = ModelContextState::open(
        context_builder,
        first_claim.header().clone(),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let target = execution
        .checkpoint_target(
            &first_claim,
            0,
            rsi_agent_turn_protocol::CheckpointMinimum::default(),
        )
        .await
        .unwrap()
        .unwrap();
    while fold.through_seq() < target.durable_seq() {
        let facts = execution
            .read_checkpoint_facts(&target, fold.through_seq())
            .await
            .unwrap()
            .unwrap();
        fold.ingest(ContextPage::Canonical(&facts)).unwrap();
    }
    assert!(fold.through_seq() >= third.accepted_seq);
    assert!(
        execution
            .write_context_checkpoint(
                &first_claim,
                ContextCheckpoint {
                    header_fingerprint: first_claim.header().fingerprint().to_owned(),
                    through_seq: fold.through_seq(),
                    bytes: fold.checkpoint().unwrap(),
                },
            )
            .await
            .unwrap()
    );
    drop(lease);

    let fixture = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(answer_script()),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack
        .activate_language("test.language.checkpoint-claim-fence", fixture.clone())
        .await;
    let executor_fiber = stack
        .activate_executor("executor-checkpoint-claim-fence")
        .await;

    for submitted in [&second, &third] {
        assert_eq!(
            wait_for_outcome(&turns, submitted).await,
            TurnOutcome::Completed
        );
    }
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let second_request = serde_json::to_string(&requests[0]).unwrap();
        assert!(second_request.contains("second private"));
        assert!(!second_request.contains("third private"));
        assert!(
            serde_json::to_string(&requests[1])
                .unwrap()
                .contains("third private")
        );
    }
    drop(execution);
    drop(turns);
    stack.dispose(language_fiber, executor_fiber).await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one complete concurrency or recovery scenario checks durable request boundaries"
)]
async fn context_checkpoint_reads_only_suffix_and_corruption_falls_back_equivalently() {
    let stack = BaseStack::activate().await;
    let fixture = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(answer_script()),
            StartOutcome::Stream(answer_script()),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack
        .activate_language("test.language.context-checkpoint", fixture.clone())
        .await;
    let executor_fiber = stack
        .activate_executor_with_config(serde_json::json!({
            "executor_id": "executor-context-checkpoint",
            "checkpoint_min_facts": 1
        }))
        .await;

    let (first, first_outcome) = stack.submit_and_wait("first").await;
    assert_eq!(first_outcome, TurnOutcome::Completed);
    let first_checkpoint = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(checkpoint) = stack
                .store
                .read_context_checkpoint(
                    &first.session_id,
                    rsi_api_protocol::ByteBudget::default().into(),
                )
                .await
                .unwrap()
            {
                break checkpoint;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // Force both restores through the Store, even when the live cursor was exact.
    assert!(executor_fiber.dispose().await.is_clean());
    let executor_fiber = stack
        .activate_executor_with_config(serde_json::json!({
            "executor_id": "executor-checkpoint-suffix",
            "checkpoint_min_facts": 1
        }))
        .await;
    stack.store.take_fact_read_cursors();

    let (_, second_outcome) = stack
        .resume_and_wait("second", first.session_id.clone())
        .await;
    assert_eq!(second_outcome, TurnOutcome::Completed);
    let suffix_cursors = stack.store.take_fact_read_cursors();
    assert_eq!(
        suffix_cursors.iter().filter(|cursor| **cursor == 0).count(),
        1,
        "only the provider fixture's durability assertion should scan from zero"
    );

    let second_checkpoint = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let checkpoint = stack
                .store
                .read_context_checkpoint(
                    &first.session_id,
                    rsi_api_protocol::ByteBudget::default().into(),
                )
                .await
                .unwrap()
                .unwrap();
            if checkpoint.through_seq > first_checkpoint.through_seq {
                break checkpoint;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(executor_fiber.dispose().await.is_clean());
    let executor_fiber = stack.activate_executor("executor-corrupt-checkpoint").await;
    stack
        .store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: first.session_id.clone(),
            expected_durable_seq: second_checkpoint.through_seq,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: second_checkpoint.header_fingerprint,
                through_seq: second_checkpoint.through_seq,
                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(b"corrupt-context-checkpoint".as_slice())
                    .unwrap(),
            },
        })
        .await
        .unwrap();
    stack.store.take_fact_read_cursors();

    let (_, third_outcome) = stack
        .resume_and_wait("third", first.session_id.clone())
        .await;
    assert_eq!(third_outcome, TurnOutcome::Completed);
    let fallback_cursors = stack.store.take_fact_read_cursors();
    assert!(
        fallback_cursors
            .iter()
            .filter(|cursor| **cursor == 0)
            .count()
            >= 2
    );
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        let third_request = serde_json::to_string(&requests[2]).unwrap();
        assert!(third_request.contains("first"));
        assert!(third_request.contains("second"));
        assert!(third_request.contains("third"));
    }
    stack.dispose(language_fiber, executor_fiber).await;
}

#[tokio::test]
async fn first_claim_needs_no_checkpoint_capacity_before_dispatch() {
    let stack = BaseStack::activate().await;
    let fixture = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(answer_script())])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language = stack
        .activate_language("test.language.first-claim", fixture.clone())
        .await;
    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let submitted = stack.submit_fresh(&turns, "first-claim", "work").await;
    assert_eq!(submitted.accepted_seq, 1);
    // A cache reaching the acceptance itself is already outside this claim's horizon.
    let header = stack.store.header(&submitted.session_id).await.unwrap();
    let spare = 1024 * 1024;
    stack
        .store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: submitted.session_id.clone(),
            expected_durable_seq: submitted.accepted_seq,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: header.fingerprint().into(),
                through_seq: submitted.accepted_seq,
                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(&vec![0; spare + 1])
                    .unwrap(),
            },
        })
        .await
        .unwrap();
    let budget = stack
        .runtime
        .root()
        .lookup_local::<rsi_agent_context::ContextBudgetContract>()
        .unwrap();
    let pressure = budget
        .reserve(budget.maximum() - budget.used() - spare)
        .unwrap();
    let executor = stack.activate_executor("executor-first-claim").await;
    let outcome = wait_for_outcome(&turns, &submitted).await;
    drop(pressure);
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(fixture.starts.load(Ordering::Relaxed), 1);
    stack.dispose(language, executor).await;
}

#[tokio::test]
async fn checkpoint_read_capacity_is_explicit_and_does_not_dispatch_after_history_fallback() {
    for read_pressure in [true, false] {
        let stack = BaseStack::activate().await;
        let fixture = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(answer_script()),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language = stack
            .activate_language("test.language.restore-pressure", fixture.clone())
            .await;
        let executor = stack
            .activate_executor_with_config(serde_json::json!({
                "executor_id": "executor-restore-pressure-first",
                "checkpoint_min_facts": 1,
            }))
            .await;
        let input = if read_pressure {
            "first".to_owned()
        } else {
            "large input ".repeat(8192)
        };
        let (first, outcome) = stack.submit_and_wait(&input).await;
        assert_eq!(outcome, TurnOutcome::Completed);
        let checkpoint = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Some(checkpoint) = stack
                    .store
                    .read_context_checkpoint(
                        &first.session_id,
                        rsi_api_protocol::ByteBudget::default().into(),
                    )
                    .await
                    .unwrap()
                {
                    break checkpoint;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let spare = if read_pressure {
            32768
        } else {
            checkpoint.bytes.len() * 2
        };
        let bytes = if read_pressure {
            rsi_api_protocol::ByteBudget::default()
                .copy(&vec![b'x'; 65536])
                .unwrap()
        } else {
            checkpoint.bytes.clone()
        };
        stack
            .store
            .write_context_checkpoint(WriteContextCheckpoint {
                session_id: first.session_id.clone(),
                expected_durable_seq: checkpoint.through_seq,
                checkpoint: StoredContextCheckpoint {
                    bytes,
                    ..checkpoint
                },
            })
            .await
            .unwrap();
        fixture.requests.lock().unwrap().clear();
        assert!(executor.dispose().await.is_clean());
        let budget = stack
            .runtime
            .root()
            .lookup_local::<rsi_agent_context::ContextBudgetContract>()
            .unwrap();
        let pressure = budget
            .reserve(budget.maximum() - budget.used() - spare)
            .unwrap();
        let executor = stack
            .activate_executor("executor-restore-pressure-second")
            .await;
        stack.store.take_fact_read_cursors();
        let (_, outcome) = stack.resume_and_wait("second", first.session_id).await;
        assert!(matches!(outcome, TurnOutcome::Failed {code, ..} if code == "context.capacity"));
        assert_eq!(fixture.starts.load(Ordering::Relaxed), 1);
        assert!(
            !stack.store.take_fact_read_cursors().contains(&0),
            "capacity triggered full-history fallback"
        );
        drop(pressure);
        stack.dispose(language, executor).await;
    }
}
