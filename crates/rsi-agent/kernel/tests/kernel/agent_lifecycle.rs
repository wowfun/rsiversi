use super::*;
use rsi_agent_store_protocol::MailboxRead;

#[tokio::test]
#[allow(clippy::too_many_lines)] // Exercise the same public terminal/admission seam under each scan outcome.
async fn child_reply_scan_does_not_hold_parent_submission_admission() {
    for case in [
        "normal",
        "cancel",
        "error",
        "large-prefix",
        "large-final",
        "pages",
        "batched-pages",
    ] {
        let cancel = case == "cancel";
        let fail_read = case == "error";
        let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
        if case == "pages" {
            store.reply_page_limit.store(1, Ordering::Release);
        }
        let kernel = AgentKernel::recover_with_clock_and_limits(
            store.clone(),
            composition(),
            Arc::new(FixedClock),
            KernelLimits {
                maximum_store_read_bytes: if matches!(case, "pages" | "batched-pages") {
                    MAXIMUM_SESSION_FACT_BYTES
                } else {
                    rsi_agent_kernel::DEFAULT_MAXIMUM_STORE_READ_BYTES
                },
                ..KernelLimits::default()
            },
        )
        .await
        .unwrap();
        let worker = kernel.start_workers();
        kernel
            .submit_message(SubmitMessage {
                session: fresh(header("reply-parent")),
                message: mailbox_message("reply-parent-message"),
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            })
            .await
            .unwrap();
        let _parent_lease = kernel.register("reply-parent-executor".into()).unwrap();
        let parent = kernel
            .claim("reply-parent-executor", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let child_id = SessionId::new("reply-child").unwrap();
        kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller: control_tool_caller(&kernel, &parent).await,
                child_session_id: child_id.clone(),
                task_name: "reply".into(),
                message_id: MessageId::new("reply-child-message").unwrap(),
                message: "work".into(),
                fork_turns: ForkTurnSelection::None,
            })
            .await
            .unwrap();
        tool_origin::finish_control_tool(&kernel, &parent).await;
        let _child_lease = kernel.register("reply-child-executor".into()).unwrap();
        let child = kernel
            .claim("reply-child-executor", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        if case == "large-prefix" {
            publish_reply_parts(
                &kernel,
                &child,
                "early-model",
                &["x".repeat(4 * 1024 * 1024 + 1)],
            )
            .await;
            publish_public_reply(&kernel, &child, "Final answer after large history").await;
        }
        if case == "large-final" {
            publish_public_reply(&kernel, &child, &"x".repeat(4 * 1024 * 1024 + 1)).await;
        } else if matches!(case, "pages" | "batched-pages") {
            publish_reply_parts(&kernel, &child, "streamed-model", &vec!["x".into(); 200]).await;
            let facts = store
                .inner
                .read_facts(
                    &child_id,
                    0,
                    128,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .unwrap();
            let step_id = facts
                .facts
                .iter()
                .rev()
                .find_map(|fact| match fact.body() {
                    SessionFactBody::StepStarted { step_id, .. } => Some(step_id.clone()),
                    _ => None,
                })
                .unwrap();
            for index in 0..130 {
                tool_origin::flush_bodies(
                    &kernel,
                    &child,
                    vec![SessionFactBody::WorkspaceTouched {
                        turn_id: child.turn_id().clone(),
                        step_id: step_id.clone(),
                        effect_id: EffectId::new("scan-effect").unwrap(),
                        paths: vec![format!("/scan-{index}")],
                    }],
                )
                .await;
            }
        }
        *store.pause_reply_for.lock().unwrap() = Some(child_id.clone());
        store.fail_reply_read.store(fail_read, Ordering::Release);
        let child_turn = child.turn_id().clone();
        let completion = tokio::spawn({
            let kernel = kernel.clone();
            async move { kernel.finish_turn(&child, &TurnOutcome::Completed).await }
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            store.reply_read_entered.notified(),
        )
        .await
        .expect("reply scan reached Store gate");
        // Resident cancellation takes parent submission admission but does not need
        // a Store read permit, which the paused scan may legitimately exhaust.
        let parent_result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            kernel.cancel(parent.session_id(), parent.turn_id(), None),
        )
        .await;
        if cancel {
            kernel.cancel(&child_id, &child_turn, None).await.unwrap();
        }
        store.release_reply_read.notify_one();
        let ending = completion.await.unwrap().unwrap();
        assert!(
            matches!(ending.terminal().body(), SessionFactBody::TurnTerminal { outcome, .. } if *outcome == if cancel { TurnOutcome::Cancelled } else { TurnOutcome::Completed })
        );
        parent_result
            .expect("parent admission is independent of reply scan")
            .unwrap();
        if matches!(case, "error" | "large-final" | "pages") {
            assert!(
                store
                    .inner
                    .active_activation(&child_id)
                    .await
                    .unwrap()
                    .is_none()
            );
            let mailbox = store
                .inner
                .read_agent_mailbox(parent.session_id(), MailboxRead::All)
                .await
                .unwrap();
            assert!(mailbox.pending.iter().any(|entry| {
                serde_json::to_string(&entry.message.content)
                    .unwrap()
                    .contains("Child reply omitted")
            }));
        }
        if case == "large-prefix" {
            let mailbox = store
                .inner
                .read_agent_mailbox(parent.session_id(), MailboxRead::All)
                .await
                .unwrap();
            assert!(mailbox.pending.iter().any(|entry| {
                serde_json::to_string(&entry.message.content)
                    .unwrap()
                    .contains("Final answer after large history")
            }));
        }
        if case == "pages" {
            assert_eq!(store.reply_pages.load(Ordering::Acquire), 128);
        }
        if case == "batched-pages" {
            assert_eq!(store.reply_pages.load(Ordering::Acquire), 1);
            let mailbox = store
                .inner
                .read_agent_mailbox(parent.session_id(), MailboxRead::All)
                .await
                .unwrap();
            assert!(mailbox.pending.iter().any(|entry| {
                let content = serde_json::to_string(&entry.message.content).unwrap();
                content.contains(&"x".repeat(200)) && !content.contains("Child reply omitted")
            }));
        }
        kernel.shutdown(worker).await.unwrap();
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Both delivery horizons must run against the same live-to-idle target transition.
async fn send_racing_a_terminal_promotes_or_wakes_exactly_once() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-delivery-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-delivery-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-delivery-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-delivery-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    let child_id = SessionId::new("session-delivery-child").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: child_id.clone(),
            task_name: "delivery-child".into(),
            message_id: MessageId::new("message-delivery-child").unwrap(),
            message: "start the child".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    tool_origin::finish_control_tool(&kernel, &root_claim).await;
    let caller = kernel.agent_caller(&root_claim).unwrap();
    let _child_lease = kernel.register("executor-delivery-child".into()).unwrap();
    let child_claim = kernel
        .claim("executor-delivery-child", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();

    let step_message = MessageId::new("message-delivery-step").unwrap();
    kernel
        .send_agent_message(SendAgentMessage {
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            target_session_id: child_id.clone(),
            message_id: step_message.clone(),
            message: "inject into the running activation".into(),
        })
        .await
        .unwrap();
    let mailbox = store
        .read_agent_mailbox(&child_id, MailboxRead::All)
        .await
        .unwrap();
    let accepted = mailbox
        .pending
        .iter()
        .find(|entry| entry.message.message_id == step_message)
        .unwrap();
    assert_eq!(accepted.target, MessageTarget::NextStep);
    assert_eq!(accepted.bound_turn_id.as_ref(), Some(child_claim.turn_id()));
    assert!(!accepted.wake_required);
    assert_eq!(
        kernel
            .claim_pending_step_messages(&child_claim)
            .await
            .unwrap(),
        1
    );

    let message = |id: &str| SendAgentMessage {
        cancellation: CancellationToken::new(),
        caller: caller.clone(),
        target_session_id: child_id.clone(),
        message_id: MessageId::new(id).unwrap(),
        message: "continue work".into(),
    };
    let before = message("before");
    let racing = message("racing");
    let after = message("after");
    kernel.send_agent_message(before.clone()).await.unwrap();
    let (finish, send) = tokio::join!(
        kernel.finish_turn(&child_claim, &TurnOutcome::Completed),
        kernel.send_agent_message(racing.clone()),
    );
    finish.unwrap();
    let receipt = send.unwrap();
    kernel.send_agent_message(after.clone()).await.unwrap();
    assert_eq!(
        kernel
            .send_agent_message(racing.clone())
            .await
            .unwrap()
            .message_id,
        receipt.message_id
    );
    let mailbox = store
        .read_agent_mailbox(&child_id, MailboxRead::All)
        .await
        .unwrap();
    assert_eq!(mailbox.pending.len(), 3);
    for item in [&before, &racing, &after] {
        assert!(
            mailbox
                .pending
                .iter()
                .any(|entry| entry.message.message_id == item.message_id
                    && entry.target == MessageTarget::NextTurn
                    && entry.wake_required)
        );
    }
    assert_eq!(
        kernel
            .claim_pending_step_messages(&root_claim)
            .await
            .unwrap(),
        1
    );
    kernel
        .finish_turn(&root_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn recovery_closes_an_activation_step_before_interrupting_its_turn() {
    let store = Arc::new(MemoryStore::new());
    let initial = kernel(store.clone()).await;
    let initial_worker = initial.start_workers();
    let session_id = SessionId::new("session-message-step-recovery").unwrap();
    let message_id = MessageId::new("message-step-recovery").unwrap();
    initial
        .submit_message(SubmitMessage {
            session: fresh(header(session_id.as_str())),
            message: mailbox_message(message_id.as_str()),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let turn_id = TurnId::new("turn-message-step-recovery").unwrap();
    let step_id = StepId::new("step-message-step-recovery").unwrap();
    initial
        .claim_message(ClaimMessage {
            session: initial.prepare_resume(&session_id).await.unwrap(),
            message_id,
            activation_id: ActivationId::new("activation-message-step-recovery").unwrap(),
            path: AgentPath::root(),
            turn_id: turn_id.clone(),
            step_id: step_id.clone(),
        })
        .await
        .unwrap();
    initial.shutdown(initial_worker).await.unwrap();

    let restarted = kernel(store.clone()).await;
    assert!(matches!(
        restarted.outcome(&session_id, &turn_id).await.unwrap(),
        Some(TurnOutcome::Interrupted { effect: None, .. })
    ));
    let repaired = store
        .read_facts(
            &session_id,
            3,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(repaired.facts.len(), 2);
    assert!(matches!(
        repaired.facts[0].body(),
        SessionFactBody::StepEnded {
            step_id: recovered,
            ..
        } if recovered == &step_id
    ));
    assert!(matches!(
        repaired.facts[1].body(),
        SessionFactBody::TurnTerminal { .. }
    ));
    assert!(
        store
            .active_activation(&session_id)
            .await
            .unwrap()
            .is_none(),
        "startup reconciliation must settle the repaired root activation"
    );
}

#[tokio::test(start_paused = true)]
#[allow(clippy::too_many_lines)] // One settlement scenario crosses the running and idle parent states.
async fn child_completion_settles_a_waiting_parent_and_wakes_its_idle_mailbox() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory));
    let service: Arc<dyn SessionStore> = store.clone();
    let kernel = AgentKernel::recover_with_clock(service, composition(), Arc::new(FixedClock))
        .await
        .unwrap();
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-activation-root").unwrap();
    let root_message = MessageId::new("message-activation-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message(root_message.as_str()),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let root_turn = TurnId::new("turn-activation-root").unwrap();
    kernel
        .claim_message(ClaimMessage {
            session: kernel.prepare_resume(&root_id).await.unwrap(),
            message_id: root_message,
            activation_id: ActivationId::new("activation-root").unwrap(),
            path: AgentPath::root(),
            turn_id: root_turn,
            step_id: StepId::new("step-activation-root").unwrap(),
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-activation-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-activation-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    let child_id = SessionId::new("session-activation-child").unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller,
            child_session_id: child_id.clone(),
            task_name: "child".into(),
            message_id: MessageId::new("message-activation-child").unwrap(),
            message: "perform child work".into(),
            fork_turns: ForkTurnSelection::None,
        }),
    )
    .await
    .expect("spawn must not stall")
    .unwrap();
    let _child_lease = kernel.register("executor-activation-child".into()).unwrap();
    let child_claim = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("executor-activation-child", CancellationToken::new()),
    )
    .await
    .expect("child claim must not stall")
    .unwrap()
    .unwrap();
    assert_eq!(child_claim.session_id(), &child_id);
    publish_public_reply(
        &kernel,
        &child_claim,
        &"A deterministic public answer. \"\\\t\0\u{7f}界\n".repeat(500),
    )
    .await;

    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.finish_turn(&root_claim, &TurnOutcome::Completed),
    )
    .await
    .expect("root terminal must not stall")
    .unwrap();
    assert_eq!(
        store
            .active_activation(&root_id)
            .await
            .unwrap()
            .unwrap()
            .phase,
        StoreActivationPhase::WaitingForDescendants
    );

    store.reset_open_turn_read_attempts();
    store.mismatch_active_rechecks(
        root_id.clone(),
        rsi_agent_session_protocol::MAXIMUM_AGENT_TREE_DEPTH + 1,
    );

    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.finish_turn(&child_claim, &TurnOutcome::Completed),
    )
    .await
    .expect("child terminal must not stall")
    .unwrap();
    assert_eq!(store.open_turn_read_attempts(), 0);
    assert!(store.active_activation(&child_id).await.unwrap().is_none());
    wait_for_settlement(store.as_ref(), &root_id).await;
    assert!(store.active_activation(&root_id).await.unwrap().is_none());
    let ready = store.list_ready_messages(&root_id, None, 8).await.unwrap();
    assert_eq!(ready.messages.len(), 1);
    assert_eq!(ready.messages[0].session_id, root_id);
    assert_eq!(ready.messages[0].target, MessageTarget::NextTurn);
    let mailbox = store
        .read_agent_mailbox(&root_id, MailboxRead::All)
        .await
        .unwrap();
    let reply = serde_json::to_string(&mailbox.pending[0].message.content).unwrap();
    assert!(reply.contains("Child public reply:"));
    assert!(reply.contains("A deterministic public answer."));
    assert!(reply.contains("truncated"));
    assert!(
        serde_json::to_vec(&mailbox.pending[0].message)
            .unwrap()
            .len()
            <= rsi_agent_session_protocol::MAXIMUM_COMPLETION_MESSAGE_BYTES
    );
    assert!(!reply.contains("private reasoning"));
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Both Store backends exercise completion delivery across each terminal boundary.
async fn parent_terminal_promotes_a_completion_that_arrived_after_its_last_step_scan() {
    for sqlite in [false, true] {
        for ending in ["completed", "cancelled", "max_tokens", "paused"] {
            let temporary = tempfile::tempdir().unwrap();
            let path = temporary.path().join("store");
            let store: Arc<dyn SessionStore> = if sqlite {
                Arc::new(rsi_agent_store_sqlite::SqliteStore::open(&path).unwrap())
            } else {
                Arc::new(MemoryStore::new())
            };
            let kernel =
                AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
                    .await
                    .unwrap();
            let worker = kernel.start_workers();
            let root_id = SessionId::new("session-terminal-promotion-root").unwrap();
            kernel
                .submit_message(SubmitMessage {
                    session: fresh(header(root_id.as_str())),
                    message: mailbox_message("message-terminal-promotion-root"),
                    delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                })
                .await
                .unwrap();
            let _root_lease = kernel
                .register("executor-terminal-promotion-root".into())
                .unwrap();
            let root_claim = kernel
                .claim("executor-terminal-promotion-root", CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            let child_id = SessionId::new("session-terminal-promotion-child").unwrap();
            kernel
                .spawn_agent(SpawnAgentRequest {
                    output_contract: None,
                    role: None,
                    model: None,
                    reasoning_effort: None,
                    cancellation: CancellationToken::new(),
                    caller: control_tool_caller(&kernel, &root_claim).await,
                    child_session_id: child_id.clone(),
                    task_name: "late-child".into(),
                    message_id: MessageId::new("message-terminal-promotion-child").unwrap(),
                    message: "finish after the parent's final scan".into(),
                    fork_turns: ForkTurnSelection::None,
                })
                .await
                .unwrap();
            let _child_lease = kernel
                .register("executor-terminal-promotion-child".into())
                .unwrap();
            let child_claim = kernel
                .claim(
                    "executor-terminal-promotion-child",
                    CancellationToken::new(),
                )
                .await
                .unwrap()
                .unwrap();

            assert_eq!(
                kernel
                    .claim_pending_step_messages(&root_claim)
                    .await
                    .unwrap(),
                0
            );
            let outcome = match ending {
                "cancelled" | "paused" => {
                    kernel
                        .cancel(&root_id, root_claim.turn_id(), None)
                        .await
                        .unwrap();
                    TurnOutcome::Cancelled
                }
                "max_tokens" => {
                    kernel
                        .close_current_step(&root_claim, &TurnOutcome::MaxTokens)
                        .await
                        .unwrap();
                    TurnOutcome::MaxTokens
                }
                _ => TurnOutcome::Completed,
            };
            if ending == "paused" {
                let tail = store.read_watermarks(&root_id).await.unwrap();
                store
                    .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
                        sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                            session_id: root_id.clone(),
                            expected_fact_seq: tail.durable_fact_seq,
                            expected_control_seq: tail.durable_control_seq,
                            header: None,
                            facts: vec![],
                            controls: vec![
                                rsi_agent_session_protocol::AgentControlRecord::new(
                                    tail.durable_control_seq + 1,
                                    42,
                                    AgentControlRecordBody::InboxPaused,
                                )
                                .unwrap(),
                            ],
                        }],
                        required_active_activations: vec![],
                        quiescent_descendants_of: None,
                    })
                    .await
                    .unwrap();
            }
            kernel
                .finish_turn(&child_claim, &TurnOutcome::Completed)
                .await
                .unwrap();
            let before_terminal = store
                .read_agent_mailbox(&root_id, MailboxRead::All)
                .await
                .unwrap();
            assert!(before_terminal.pending.iter().any(|entry| {
                matches!(entry.message.source, AgentMessageSource::Completion { .. })
                    && entry.target == MessageTarget::NextStep
                    && !entry.wake_required
            }));

            if matches!(ending, "cancelled" | "paused") {
                assert_eq!(
                    kernel
                        .claim_pending_step_messages(&root_claim)
                        .await
                        .unwrap(),
                    0
                );
            }
            kernel.finish_turn(&root_claim, &outcome).await.unwrap();

            let after_terminal = store
                .read_agent_mailbox(&root_id, MailboxRead::All)
                .await
                .unwrap();
            assert!(after_terminal.pending.iter().any(|entry| {
                matches!(entry.message.source, AgentMessageSource::Completion { .. })
                    && entry.target == MessageTarget::NextTurn
                    && entry.wake_required
            }));
            let ready = store.list_ready_messages(&root_id, None, 8).await.unwrap();
            assert_eq!(after_terminal.inbox_paused, ending == "paused");
            if ending == "paused" {
                assert!(ready.messages.is_empty());
            } else {
                assert_eq!(ready.messages.len(), 1);
                assert_eq!(ready.messages[0].session_id, root_id);
                assert_eq!(ready.messages[0].target, MessageTarget::NextTurn);
            }
            wait_for_settlement(store.as_ref(), &root_id).await;
            assert!(store.active_activation(&root_id).await.unwrap().is_none());
            kernel.shutdown(worker).await.unwrap();
            drop(kernel);
            drop(store);
            if sqlite {
                rsi_agent_store_sqlite::SqliteStore::verify(&path).unwrap();
            }
        }
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One public-seam sequence proves both message and completion winners around a durable park.
async fn agent_wait_persists_park_and_completion_resume_around_descendant_change() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-wait-root").unwrap();
    let root_message = MessageId::new("message-wait-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message(root_message.as_str()),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let root_turn = TurnId::new("turn-wait-root").unwrap();
    let root_step = StepId::new("step-wait-root").unwrap();
    kernel
        .claim_message(ClaimMessage {
            session: kernel.prepare_resume(&root_id).await.unwrap(),
            message_id: root_message,
            activation_id: ActivationId::new("activation-wait-root").unwrap(),
            path: AgentPath::root(),
            turn_id: root_turn,
            step_id: root_step.clone(),
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-wait-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-wait-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    assert!(matches!(
        kernel
            .wait_agent(
                &caller,
                std::time::Duration::from_nanos(1),
                CancellationToken::new(),
            )
            .await,
        Err(TurnError::Invalid(message)) if message.contains("1ms..=1h")
    ));
    let child_id = SessionId::new("session-wait-child").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: child_id.clone(),
            task_name: "child".into(),
            message_id: MessageId::new("message-wait-child").unwrap(),
            message: "perform child work".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let _child_lease = kernel.register("executor-wait-child".into()).unwrap();
    let child_claim = kernel
        .claim("executor-wait-child", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();

    let waiter = tokio::spawn({
        let kernel = kernel.clone();
        let caller = caller.clone();
        async move {
            kernel
                .wait_agent(
                    &caller,
                    std::time::Duration::from_secs(2),
                    CancellationToken::new(),
                )
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let controls = store
                .read_controls(
                    &root_id,
                    0,
                    64,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .unwrap();
            if controls.records.iter().any(|record| {
                matches!(
                    record.body(),
                    AgentControlRecordBody::WaitParked { step_id, .. }
                        if step_id == &root_step
                )
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("wait must durably park before observing descendants");
    assert_eq!(
        store
            .active_activation(&root_id)
            .await
            .unwrap()
            .unwrap()
            .phase,
        StoreActivationPhase::Parked
    );

    kernel
        .send_agent_message(SendAgentMessage {
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            target_session_id: child_id.clone(),
            message_id: MessageId::new("message-wait-inject").unwrap(),
            message: "additional child input".into(),
        })
        .await
        .unwrap();
    // Merely changing a child's mailbox must leave its parent parked.
    assert!(matches!(
        store
            .active_activation(&root_id)
            .await
            .unwrap()
            .unwrap()
            .phase,
        StoreActivationPhase::Parked
    ));
    assert!(!waiter.is_finished());
    kernel
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert_eq!(waiter.await.unwrap().unwrap(), AgentWaitResult::Input);
    let controls = store
        .read_controls(
            &root_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(controls.records.iter().any(|record| {
        matches!(
            record.body(),
            AgentControlRecordBody::WaitResumed {
                step_id,
                cause: WaitResumeCause::Completion,
                ..
            } if step_id == &root_step
        )
    }));

    kernel
        .finish_turn(&root_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn agent_wait_timeout_is_durably_resumed_as_timeout() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-wait-timeout-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-wait-timeout-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel
        .register("executor-wait-timeout-root".into())
        .unwrap();
    let root_claim = kernel
        .claim("executor-wait-timeout-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: SessionId::new("session-wait-timeout-child").unwrap(),
            task_name: "timeout-child".into(),
            message_id: MessageId::new("message-wait-timeout-child").unwrap(),
            message: "remain ready".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();

    assert_eq!(
        kernel
            .wait_agent(
                &caller,
                std::time::Duration::from_millis(1),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        AgentWaitResult::TimedOut
    );
    let controls = store
        .read_controls(
            &root_id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(controls.records.iter().any(|record| {
        matches!(
            record.body(),
            AgentControlRecordBody::WaitResumed {
                cause: WaitResumeCause::Timeout,
                ..
            }
        )
    }));
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn agent_wait_already_cancelled_never_parks_or_records_resume() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-wait-cancel-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-wait-cancel-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-wait-cancel-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-wait-cancel-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: SessionId::new("session-wait-cancel-child").unwrap(),
            task_name: "cancel-child".into(),
            message_id: MessageId::new("message-wait-cancel-child").unwrap(),
            message: "remain ready".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    assert_eq!(
        kernel
            .wait_agent(&caller, std::time::Duration::from_secs(1), cancellation,)
            .await,
        Err(TurnError::Cancelled)
    );
    let controls = store
        .read_controls(
            &root_id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(!controls.records.iter().any(|record| matches!(
        record.body(),
        AgentControlRecordBody::WaitParked { .. } | AgentControlRecordBody::WaitResumed { .. }
    )));
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn agent_wait_observes_kernel_cancellation_after_durable_parking() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-wait-cancel-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-wait-cancel-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-wait-cancel-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-wait-cancel-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: SessionId::new("session-wait-cancel-child").unwrap(),
            task_name: "cancel-child".into(),
            message_id: MessageId::new("message-wait-cancel-child").unwrap(),
            message: "remain ready".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let waiting = tokio::spawn({
        let kernel = kernel.clone();
        let caller = caller.clone();
        async move {
            kernel
                .wait_agent(
                    &caller,
                    std::time::Duration::from_mins(3),
                    CancellationToken::new(),
                )
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let controls = store
                .read_controls(
                    &root_id,
                    0,
                    32,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .unwrap();
            if controls
                .records
                .iter()
                .any(|record| matches!(record.body(), AgentControlRecordBody::WaitParked { .. }))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    kernel
        .cancel(&root_id, root_claim.turn_id(), None)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap(),
        Err(TurnError::Cancelled)
    );
    let controls = store
        .read_controls(
            &root_id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(controls.records.iter().any(|record| matches!(
        record.body(),
        AgentControlRecordBody::WaitResumed {
            cause: WaitResumeCause::Cancel,
            ..
        }
    )));
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The 513-record interval proves scalar completion classification without control replay.
async fn wait_completion_uses_only_the_callers_input_identities() {
    let memory = Arc::new(MemoryStore::new());
    let observed = Arc::new(FactReadRaceStore::new(memory.clone()));
    let service: Arc<dyn SessionStore> = observed.clone();
    let kernel = AgentKernel::recover_with_clock(service, composition(), Arc::new(FixedClock))
        .await
        .unwrap();
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-long-wait-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-long-wait-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-long-wait-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-long-wait-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let root_caller = control_tool_caller(&kernel, &root_claim).await;
    let child_id = SessionId::new("session-long-wait-child").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: root_caller.clone(),
            child_session_id: child_id.clone(),
            task_name: "long-wait-child".into(),
            message_id: MessageId::new("message-long-wait-child").unwrap(),
            message: "complete after a long control interval".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let _child_lease = kernel.register("executor-long-wait-child".into()).unwrap();
    let child_claim = kernel
        .claim("executor-long-wait-child", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();

    let wait = tokio::spawn({
        let kernel = kernel.clone();
        async move {
            kernel
                .wait_agent(
                    &root_caller,
                    std::time::Duration::from_secs(10),
                    CancellationToken::new(),
                )
                .await
        }
    });
    wait_until_parked(memory.as_ref(), &root_id).await;
    let child_fact_seq = memory
        .read_facts(
            &child_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .durable_seq;
    let child_control_seq = memory
        .read_controls(
            &child_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .durable_seq;
    let controls = (0..256_u64)
        .flat_map(|offset| {
            let message_id = MessageId::new(format!("message-long-wait-{offset}")).unwrap();
            let accepted_seq = child_control_seq + offset * 2 + 1;
            [
                rsi_agent_session_protocol::AgentControlRecord::new(
                    accepted_seq,
                    50 + offset,
                    AgentControlRecordBody::MessageAccepted {
                        message: AgentMessage {
                            message_id: message_id.clone(),
                            source: AgentMessageSource::Human { attribution: None },
                            content: vec![AgentMessageContent::Text {
                                text: "transient input".into(),
                            }],
                            options: MessageOptions::default(),
                        },
                        root_session_id: root_id.clone(),
                        delivery: rsi_agent_session_protocol::MessageDelivery::NextStep,
                        bound_turn_id: None,
                        target: MessageTarget::NextStep,
                        wake_required: false,
                    },
                )
                .unwrap(),
                rsi_agent_session_protocol::AgentControlRecord::new(
                    accepted_seq + 1,
                    50 + offset,
                    AgentControlRecordBody::MessageDiscarded {
                        message_id,
                        reason: rsi_agent_session_protocol::MessageDiscardReason::Cancelled,
                    },
                )
                .unwrap(),
            ]
        })
        .collect::<Vec<_>>();
    memory
        .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
            sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: child_id.clone(),
                expected_fact_seq: child_fact_seq,
                expected_control_seq: child_control_seq,
                header: None,
                facts: Vec::new(),
                controls,
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    observed.reset_open_turn_read_attempts();
    kernel
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert_eq!(
        observed.open_turn_read_attempts(),
        0,
        "delivery to the parked parent uses its admitted resident Turn"
    );
    *observed.count_control_reads_for.lock().unwrap() = Some(child_id.clone());

    assert_eq!(wait.await.unwrap().unwrap(), AgentWaitResult::Input);
    assert_eq!(
        observed.control_read_attempts.load(Ordering::Acquire),
        0,
        "classification must not read descendant control pages"
    );
    let controls = memory
        .read_controls(
            &root_id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(controls.records.iter().any(|record| {
        matches!(
            record.body(),
            AgentControlRecordBody::WaitResumed {
                cause: WaitResumeCause::Completion,
                ..
            }
        )
    }));
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn a_saturated_agent_tree_does_not_starve_an_independent_ready_session() {
    assert_tree_capacity(false).await;
}

#[tokio::test]
async fn direct_turn_claims_respect_the_same_tree_capacity() {
    assert_tree_capacity(true).await;
}

#[allow(clippy::too_many_lines)] // Both claim paths share the same saturated tree and independent-root proof.
async fn assert_tree_capacity(direct: bool) {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store).await;
    let worker = kernel.start_workers();
    let saturated_root = SessionId::new("session-a-saturated-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(saturated_root.as_str())),
            message: mailbox_message("message-saturated-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let root_lease = kernel.register("executor-saturated-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-saturated-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let root_caller = control_tool_caller(&kernel, &root_claim).await;

    let mut child_leases = Vec::new();
    let mut child_claims = Vec::new();
    for index in 0..2 {
        let child_id = SessionId::new(format!("session-a-running-child-{index}")).unwrap();
        kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller: root_caller.clone(),
                child_session_id: child_id,
                task_name: format!("running-child-{index}"),
                message_id: MessageId::new(format!("message-running-child-{index}")).unwrap(),
                message: "hold one tree lane".into(),
                fork_turns: ForkTurnSelection::None,
            })
            .await
            .unwrap();
        let executor = format!("executor-running-child-{index}");
        child_leases.push(kernel.register(executor.clone()).unwrap());
        child_claims.push(
            kernel
                .claim(&executor, CancellationToken::new())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: root_caller,
            child_session_id: SessionId::new("session-a-blocked-child").unwrap(),
            task_name: "blocked-child".into(),
            message_id: MessageId::new("message-blocked-child").unwrap(),
            message: "remain ready behind the per-tree running cap".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();

    if direct {
        let child = SessionId::new("session-a-blocked-child").unwrap();
        kernel
            .cancel_target(
                &child,
                CancelTarget::Message(MessageId::new("message-blocked-child").unwrap()),
                None,
            )
            .await
            .unwrap();
        kernel
            .submit(SubmitTurn {
                reasoning_effort: None,
                session: resume(&kernel, child).await,
                turn_id: TurnId::new("turn-direct-blocked").unwrap(),
                text: "a direct turn must also wait for tree capacity".into(),
                model: None,
                sandbox: None,
            })
            .await
            .unwrap();
    }

    let independent = SessionId::new("session-z-independent").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(independent.as_str())),
            message: mailbox_message("message-independent"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let independent_lease = kernel.register("executor-independent".into()).unwrap();
    let independent_claim = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        kernel.claim("executor-independent", CancellationToken::new()),
    )
    .await
    .expect("an earlier saturated root must not block another ready Session")
    .unwrap()
    .unwrap();
    assert_eq!(independent_claim.session_id(), &independent);

    kernel
        .finish_turn(&independent_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    for claim in &child_claims {
        kernel
            .finish_turn(claim, &TurnOutcome::Completed)
            .await
            .unwrap();
    }
    kernel
        .finish_turn(&root_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop((root_lease, child_leases, independent_lease));
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn configured_two_lane_executor_caps_per_tree_at_one_and_reserves_independent_lane() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store).await;
    let worker = kernel.start_workers();
    let lease = kernel
        .register_with_lanes("executor-two-lane".into(), 2)
        .unwrap();

    let tree_root = SessionId::new("session-a-two-lane-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(tree_root.as_str())),
            message: mailbox_message("msg-two-lane-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let root_claim = kernel
        .claim("executor-two-lane", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let root_caller = control_tool_caller(&kernel, &root_claim).await;
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: root_caller,
            child_session_id: SessionId::new("session-a-two-lane-child").unwrap(),
            task_name: "two-lane-child".into(),
            message_id: MessageId::new("msg-two-lane-child").unwrap(),
            message: "waits behind 1-lane per-tree cap when pool has 2 lanes".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();

    let independent = SessionId::new("session-z-two-lane-ind").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(independent.as_str())),
            message: mailbox_message("msg-two-lane-ind"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();

    let second_claim = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        kernel.claim("executor-two-lane", CancellationToken::new()),
    )
    .await
    .expect("2nd lane must claim independent Session rather than saturating the first tree")
    .unwrap()
    .unwrap();
    assert_eq!(second_claim.session_id(), &independent);

    kernel
        .finish_turn(&second_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .finish_turn(&root_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let child_claim = kernel
        .claim("executor-two-lane", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        child_claim.session_id().as_str(),
        "session-a-two-lane-child"
    );
    kernel
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn one_ready_root_store_failure_does_not_terminate_or_hide_later_work() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    for (session, message) in [
        ("session-a-failing-root", "message-failing-root"),
        ("session-z-healthy-root", "message-healthy-root"),
    ] {
        kernel
            .submit_message(SubmitMessage {
                session: fresh(header(session)),
                message: mailbox_message(message),
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            })
            .await
            .unwrap();
    }
    store.fail_next_agent_tree_read_for(SessionId::new("session-a-failing-root").unwrap());
    let lease = kernel.register("executor-root-isolation".into()).unwrap();
    let healthy = kernel
        .claim("executor-root-isolation", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(healthy.session_id().as_str(), "session-z-healthy-root");
    kernel
        .finish_turn(&healthy, &TurnOutcome::Completed)
        .await
        .unwrap();
    let recovered = kernel
        .claim("executor-root-isolation", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.session_id().as_str(), "session-a-failing-root");
    kernel
        .finish_turn(&recovered, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn a_corrupt_ready_index_is_not_silently_reported_as_no_work() {
    let memory = Arc::new(MemoryStore::new());
    let observed = Arc::new(FactReadRaceStore::new(memory));
    let service: Arc<dyn SessionStore> = observed.clone();
    let kernel = AgentKernel::recover_with_clock(service, composition(), Arc::new(FixedClock))
        .await
        .unwrap();
    let worker = kernel.start_workers();
    let session_id = SessionId::new("session-corrupt-ready-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(session_id.as_str())),
            message: mailbox_message("message-corrupt-ready-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    observed.corrupt_next_ready_target();
    let lease = kernel.register("executor-corrupt-ready".into()).unwrap();

    assert!(matches!(
        kernel
            .claim("executor-corrupt-ready", CancellationToken::new())
            .await,
        Err(TurnError::Invariant(message)) if message.contains("ready index")
    ));

    let claim = kernel
        .claim("executor-corrupt-ready", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(worker).await.unwrap();
}

async fn wait_until_parked(store: &dyn SessionStore, session: &SessionId) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while store
            .active_activation(session)
            .await
            .unwrap()
            .unwrap()
            .phase
            != StoreActivationPhase::Parked
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("caller never parked");
}

pub(super) async fn active_parent_and_child(
    kernel: &AgentKernel,
) -> (
    rsi_agent_turn_protocol::TurnClaim,
    rsi_agent_turn_protocol::TurnClaim,
    rsi_agent_turn_protocol::ExecutorLease,
) {
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header("session-review-parent")),
            message: mailbox_message("message-review-parent"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let lease = kernel.register("executor-review".into()).unwrap();
    let parent = kernel
        .claim("executor-review", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: control_tool_caller(kernel, &parent).await,
            child_session_id: SessionId::new("session-review-child").unwrap(),
            task_name: "child".into(),
            message_id: MessageId::new("message-review-child").unwrap(),
            message: "work".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let child = kernel
        .claim("executor-review", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    (parent, child, lease)
}

#[tokio::test]
async fn idle_child_admits_human_input_but_rejects_expired_agent_callers() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let (parent, child, _lease) = active_parent_and_child(&kernel).await;
    tool_origin::finish_control_tool(&kernel, &parent).await;
    let caller = kernel.agent_caller(&parent).unwrap();
    kernel
        .finish_turn(&child, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.claim_pending_step_messages(&parent).await.unwrap();
    kernel
        .finish_turn(&parent, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert!(
        store
            .active_activation(parent.session_id())
            .await
            .unwrap()
            .is_none()
    );
    let facts_before = store
        .read_facts(
            child.session_id(),
            0,
            128,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let request = |session, message_id, suffix: &str| ClaimMessage {
        session,
        message_id,
        activation_id: ActivationId::new(format!("activation-idle-child-{suffix}")).unwrap(),
        path: AgentPath::new(vec![1]).unwrap(),
        turn_id: TurnId::new(format!("turn-idle-child-{suffix}")).unwrap(),
        step_id: StepId::new(format!("step-idle-child-{suffix}")).unwrap(),
    };
    assert!(matches!(
        kernel
            .send_agent_message(SendAgentMessage {
                cancellation: CancellationToken::new(),
                caller,
                target_session_id: child.session_id().clone(),
                message_id: MessageId::new("message-idle-child-agent").unwrap(),
                message: "expired agent follow-up".into(),
            })
            .await,
        Err(TurnError::StaleClaim)
    ));

    assert_eq!(
        store
            .read_facts(
                child.session_id(),
                0,
                128,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .facts,
        facts_before.facts
    );

    let message = mailbox_message("message-idle-child-human");
    kernel
        .submit_message(SubmitMessage {
            session: resume(&kernel, child.session_id().clone()).await,
            message: message.clone(),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    kernel
        .claim_message(request(
            kernel.prepare_resume(child.session_id()).await.unwrap(),
            message.message_id,
            "human",
        ))
        .await
        .unwrap();
    let activation = store
        .active_activation(child.session_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        activation.parent_session_id.as_ref(),
        Some(parent.session_id())
    );
    assert!(store.read_controls(child.session_id(), 0, 128, rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES).await.unwrap().records.iter().any(|record| matches!(record.body(), AgentControlRecordBody::ActivationStarted { activation_id, root_session_id, path, .. } if activation_id == &activation.activation_id && root_session_id == parent.session_id() && path.segments() == [1])));
    assert_eq!(
        store
            .completion_reservation_count(parent.session_id())
            .await
            .unwrap(),
        1
    );
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn agent_wait_resumes_for_a_message_to_its_own_mailbox() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let worker = kernel.start_workers();
    let (parent, child, _lease) = active_parent_and_child(&kernel).await;
    let waiter = tokio::spawn({
        let kernel = kernel.clone();
        let caller = control_tool_caller(&kernel, &parent).await;
        async move {
            kernel
                .wait_agent(
                    &caller,
                    std::time::Duration::from_secs(2),
                    CancellationToken::new(),
                )
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while store
            .active_activation(parent.session_id())
            .await
            .unwrap()
            .unwrap()
            .phase
            != StoreActivationPhase::Parked
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("parent must durably park");
    store.mailbox.claim_selections.store(0, Ordering::Relaxed);
    kernel
        .send_agent_message(SendAgentMessage {
            cancellation: CancellationToken::new(),
            caller: kernel.agent_caller(&child).unwrap(),
            target_session_id: parent.session_id().clone(),
            message_id: MessageId::new("message-review-inbox").unwrap(),
            message: "parent, continue".into(),
        })
        .await
        .unwrap();
    assert_eq!(waiter.await.unwrap().unwrap(), AgentWaitResult::Input);
    assert_eq!(
        store.mailbox.claim_selections.load(Ordering::Relaxed),
        0,
        "wait observation must not select the claim queue"
    );
    assert!(
        store
            .read_controls(
                parent.session_id(),
                0,
                32,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .records
            .iter()
            .any(|record| matches!(
                record.body(),
                AgentControlRecordBody::WaitResumed {
                    cause: WaitResumeCause::Message,
                    ..
                }
            ))
    );
    tool_origin::finish_control_tool(&kernel, &parent).await;
    assert_eq!(
        kernel.claim_pending_step_messages(&parent).await.unwrap(),
        1
    );
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn a_session_stop_keeps_the_childs_cancelled_receipt_without_waking_its_idle_parent() {
    for stop_child in [true, false] {
        let store = Arc::new(MemoryStore::new());
        let kernel = kernel(store.clone()).await;
        let worker = kernel.start_workers();
        let (parent, child, _lease) = active_parent_and_child(&kernel).await;
        kernel
            .finish_turn(&parent, &TurnOutcome::Completed)
            .await
            .unwrap();
        let stopped = if stop_child {
            child.session_id()
        } else {
            parent.session_id()
        };
        kernel
            .cancel_target(stopped, CancelTarget::Session { keep_inbox: false }, None)
            .await
            .unwrap();
        if !stop_child {
            kernel
                .cancel(child.session_id(), child.turn_id(), None)
                .await
                .unwrap();
        }
        kernel
            .finish_turn(&child, &TurnOutcome::Cancelled)
            .await
            .unwrap();
        let mailbox = store
            .read_agent_mailbox(parent.session_id(), MailboxRead::All)
            .await
            .unwrap();
        assert!(
            !mailbox
                .pending
                .iter()
                .any(|entry| matches!(entry.message.source, AgentMessageSource::Completion { .. })),
            "stop_child={stop_child}: {mailbox:?}"
        );
        let controls = store
            .read_controls(parent.session_id(), 0, 64, 65_536)
            .await
            .unwrap();
        assert!(controls.records.windows(2).any(|pair| matches!(
            (pair[0].body(), pair[1].body()),
            (AgentControlRecordBody::MessageAccepted { message, wake_required: false, .. },
             AgentControlRecordBody::MessageDiscarded { message_id, reason: rsi_agent_session_protocol::MessageDiscardReason::Cancelled })
            if matches!(&message.source, AgentMessageSource::Completion { child_session_id, .. } if child_session_id == child.session_id())
                && &message.message_id == message_id
        )));
        assert_eq!(mailbox.inbox_paused, !stop_child);
        assert!(
            !store
                .read_inbox_control_state(parent.session_id(), false)
                .await
                .unwrap()
                .has_waking_message
        );
        kernel.shutdown(worker).await.unwrap();
    }
}

#[tokio::test]
async fn a_direct_parent_turn_holds_step_messages_and_completion_wakes_its_next_activation() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let (parent, child, _lease) = active_parent_and_child(&kernel).await;
    kernel
        .finish_turn(&parent, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: resume(&kernel, parent.session_id().clone()).await,
            turn_id: TurnId::new("turn-review-direct").unwrap(),
            text: "direct work".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let direct = kernel
        .claim("executor-review", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .send_agent_message(SendAgentMessage {
            cancellation: CancellationToken::new(),
            caller: kernel.agent_caller(&child).unwrap(),
            target_session_id: direct.session_id().clone(),
            message_id: MessageId::new("message-review-held").unwrap(),
            message: "hold until an activation Step".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        kernel.claim_pending_step_messages(&direct).await.unwrap(),
        0
    );
    kernel
        .finish_turn(&child, &TurnOutcome::Completed)
        .await
        .unwrap();
    let mailbox = store
        .read_agent_mailbox(parent.session_id(), MailboxRead::All)
        .await
        .unwrap();
    assert!(mailbox.pending.iter().any(|entry| matches!(
        entry.message.source,
        AgentMessageSource::Completion { .. }
    ) && entry.target == MessageTarget::NextTurn
        && entry.wake_required));
    kernel.shutdown(worker).await.unwrap();
}

async fn cancel_during_ready_page(
    kernel: &AgentKernel,
    store: &FactReadRaceStore,
) -> tokio::sync::oneshot::Sender<()> {
    let (release, hold) = tokio::sync::oneshot::channel();
    *store.hold_ready_page.lock().unwrap() = Some(hold);
    let cancellation = CancellationToken::new();
    let pending = tokio::spawn({
        let kernel = kernel.clone();
        let cancellation = cancellation.clone();
        async move { kernel.claim("ready-worker", cancellation).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while store.hold_ready_page.lock().unwrap().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    cancellation.cancel();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), pending)
            .await
            .expect("claim cancellation must not wait for Store I/O")
            .unwrap()
            .unwrap()
            .is_none()
    );
    release
}

#[tokio::test(start_paused = true)]
async fn cancelled_claim_shares_its_ready_page_with_a_replacement_waiter() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header("ready-after-cancellation")),
            message: mailbox_message("ready-after-cancellation"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _lease = kernel.register("ready-worker".into()).unwrap();
    let release = cancel_during_ready_page(&kernel, &store).await;
    let mut next = std::pin::pin!(kernel.claim("ready-worker", CancellationToken::new()));
    tokio::select! {
        result = &mut next => panic!("duplicated the admitted ready page: {result:?}"),
        () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
    }
    release.send(()).expect("shared page must still be owned");
    let claim = tokio::time::timeout(std::time::Duration::from_secs(1), next)
        .await
        .expect("replacement should not need a fallback scan")
        .unwrap()
        .unwrap();
    assert_eq!(claim.session_id().as_str(), "ready-after-cancellation");
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn shutdown_joins_an_admitted_ready_page_after_claim_cancellation() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    let _lease = kernel.register("ready-worker".into()).unwrap();
    let release = cancel_during_ready_page(&kernel, &store).await;
    let mut drain = std::pin::pin!(kernel.shutdown(workers));
    tokio::select! {
        result = &mut drain => panic!("shutdown abandoned the ready page: {result:?}"),
        () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {}
    }
    release.send(()).expect("admitted page must finish");
    drain.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_exhausted_ready_page_wakes_for_new_input_and_the_fallback() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    let submit = |name: &'static str| {
        kernel.submit_message(SubmitMessage {
            session: fresh(header(name)),
            message: mailbox_message(name),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
    };
    submit("only-root").await.unwrap();
    let _lease = kernel.register("ready-worker".into()).unwrap();
    let first = kernel
        .claim("ready-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let mut next = std::pin::pin!(kernel.claim("ready-worker", CancellationToken::new()));
    assert!(futures_util::poll!(&mut next).is_pending());
    tokio::task::yield_now().await;
    assert_eq!(
        store.ready_page_reads.load(Ordering::Acquire),
        1,
        "activation consumed the sole ready candidate"
    );

    let (release, hold) = tokio::sync::oneshot::channel();
    *store.hold_ready_page.lock().unwrap() = Some(hold);
    tokio::time::advance(std::time::Duration::from_secs(5)).await;
    assert!(futures_util::poll!(&mut next).is_pending());
    tokio::task::yield_now().await;
    assert_eq!(store.ready_page_reads.load(Ordering::Acquire), 2);
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    release.send(()).unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    assert!(futures_util::poll!(&mut next).is_pending());
    tokio::task::yield_now().await;
    assert_eq!(
        store.ready_page_reads.load(Ordering::Acquire),
        3,
        "I/O latency must not skip the next fallback"
    );
    submit("new-root").await.unwrap();
    let second = tokio::time::timeout(std::time::Duration::from_secs(1), next)
        .await
        .expect("input must bypass the idle fallback")
        .unwrap()
        .unwrap();
    assert_eq!(second.session_id().as_str(), "new-root");
    kernel
        .finish_turn(&first, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .finish_turn(&second, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(workers).await.unwrap();
}

async fn ready_page_fixture() -> (
    Arc<FactReadRaceStore>,
    AgentKernel,
    rsi_agent_kernel::KernelWorkers,
) {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    for name in ["ready-a", "ready-b"] {
        kernel
            .submit_message(SubmitMessage {
                session: fresh(header(name)),
                message: mailbox_message(name),
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            })
            .await
            .unwrap();
    }
    store.ready_page_limit.store(1, Ordering::Release);
    (store, kernel, workers)
}

#[tokio::test(start_paused = true)]
async fn a_ready_root_page_must_advance_beyond_the_requested_cursor() {
    let (store, kernel, workers) = ready_page_fixture().await;
    store.repeat_ready_root.store(true, Ordering::Release);
    let _lease = kernel.register("ready-worker".into()).unwrap();
    let rejected = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        // Preparation of the first valid root can race the continuation read.
        loop {
            match kernel.claim("ready-worker", CancellationToken::new()).await {
                Ok(Some(claim)) => {
                    kernel
                        .finish_turn(&claim, &TurnOutcome::Completed)
                        .await
                        .unwrap();
                }
                Err(TurnError::Invariant(message)) => break message,
                other => panic!("unexpected scheduler result: {other:?}"),
            }
        }
    })
    .await
    .expect("scheduler accepted a repeated root from a continuation page");
    assert!(rejected.contains("session enumeration"), "{rejected}");
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn later_ready_page_failures_back_off_even_when_other_claims_wake_the_scheduler() {
    let (store, kernel, workers) = ready_page_fixture().await;
    store.fail_later_ready_pages.store(true, Ordering::Release);
    let _lease = kernel.register("ready-worker".into()).unwrap();
    let first = kernel
        .claim("ready-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let cancellation = CancellationToken::new();
    let pending = tokio::spawn({
        let kernel = kernel.clone();
        let cancellation = cancellation.clone();
        async move { kernel.claim("ready-worker", cancellation).await }
    });
    while store.later_ready_page_reads.load(Ordering::Acquire) == 0 {
        tokio::task::yield_now().await;
    }
    for index in 0..100 {
        // Executor registrations wake claim_changed independently of Store reads.
        let temporary = kernel
            .register(format!("ready-notification-{index}"))
            .unwrap();
        drop(temporary);
        tokio::task::yield_now().await;
    }
    assert_eq!(
        store.later_ready_page_reads.load(Ordering::Acquire),
        1,
        "notifications bypassed ready enumeration backoff"
    );
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    tokio::task::yield_now().await;
    assert_eq!(store.later_ready_page_reads.load(Ordering::Acquire), 1);
    store.fail_later_ready_pages.store(false, Ordering::Release);
    let second = tokio::time::timeout(std::time::Duration::from_secs(6), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(second.session_id().as_str(), "ready-b");
    kernel
        .finish_turn(&first, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .finish_turn(&second, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn transient_ready_root_enumeration_failure_keeps_the_executor_registered() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory));
    let service: Arc<dyn SessionStore> = store.clone();
    let kernel = AgentKernel::recover_with_clock(service, composition(), Arc::new(FixedClock))
        .await
        .unwrap();
    let worker = kernel.start_workers();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header("session-root-retry")),
            message: mailbox_message("message-root-retry"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _lease = kernel.register("executor-root-retry".into()).unwrap();
    store.fail_ready_roots.store(true, Ordering::Release);
    let claim = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        kernel.claim("executor-root-retry", CancellationToken::new()),
    )
    .await
    .unwrap()
    .expect("a transient enumeration error must not terminate claim admission")
    .unwrap();
    assert_eq!(claim.session_id().as_str(), "session-root-retry");
    assert_eq!(kernel.ready_health().failures, 1);
    assert!(
        kernel
            .ready_health()
            .last_error
            .unwrap()
            .contains("transient ready-root scan failure")
    );
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn parked_parent_reacquires_tree_capacity_or_cancels_without_waiting_for_a_lane() {
    for cancel in [false, true] {
        let memory = Arc::new(MemoryStore::new());
        let store = Arc::new(FactReadRaceStore::new(memory.clone()));
        let service: Arc<dyn SessionStore> = store.clone();
        let kernel = AgentKernel::recover_with_clock(service, composition(), Arc::new(FixedClock))
            .await
            .unwrap();
        let worker = kernel.start_workers();
        let (parent, _child, _lease) = active_parent_and_child(&kernel).await;
        let cancellation = CancellationToken::new();
        let mut waiter = tokio::spawn({
            let kernel = kernel.clone();
            let caller = control_tool_caller(&kernel, &parent).await;
            let cancellation = cancellation.clone();
            async move {
                kernel
                    .wait_agent(&caller, std::time::Duration::from_secs(20), cancellation)
                    .await
            }
        });
        wait_until_parked(memory.as_ref(), parent.session_id()).await;
        let mut extras = Vec::new();
        for index in 0..2 {
            kernel
                .spawn_agent(SpawnAgentRequest {
                    output_contract: None,
                    role: None,
                    model: None,
                    reasoning_effort: None,
                    cancellation: CancellationToken::new(),
                    caller: control_tool_caller(&kernel, &parent).await,
                    child_session_id: SessionId::new(format!("session-capacity-extra-{index}"))
                        .unwrap(),
                    task_name: format!("extra-{index}"),
                    message_id: MessageId::new(format!("message-extra-{index}")).unwrap(),
                    message: "take the parked parent's capacity".into(),
                    fork_turns: ForkTurnSelection::None,
                })
                .await
                .unwrap();
            extras.push(
                kernel
                    .claim("executor-review", CancellationToken::new())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1), &mut waiter)
                .await
                .is_err()
        );
        assert_eq!(
            memory
                .active_activation(parent.session_id())
                .await
                .unwrap()
                .unwrap()
                .phase,
            StoreActivationPhase::Parked
        );
        if cancel {
            cancellation.cancel();
            assert_eq!(waiter.await.unwrap(), Err(TurnError::Cancelled));
        } else {
            kernel
                .finish_turn(&extras[0], &TurnOutcome::Completed)
                .await
                .unwrap();
            assert_eq!(waiter.await.unwrap().unwrap(), AgentWaitResult::Input);
        }
        kernel.shutdown(worker).await.unwrap();
    }
}

#[tokio::test]
async fn concurrent_parent_child_claim_retries_preserve_one_durable_activation() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let workers = kernel.start_workers();
    let (parent, child, lease) = active_parent_and_child(&kernel).await;
    tool_origin::finish_control_tool(&kernel, &parent).await;
    kernel
        .finish_turn(&child, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.claim_pending_step_messages(&parent).await.unwrap();
    kernel
        .finish_turn(&parent, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    // Direct public claims own this race; no background ready-root claimant.
    let kernel = super::kernel(store.clone()).await;
    let message = mailbox_message("contended-child");
    kernel
        .submit_message(SubmitMessage {
            session: resume(&kernel, child.session_id().clone()).await,
            message: message.clone(),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let mut requests = Vec::new();
    for _ in 0..256 {
        requests.push(ClaimMessage {
            session: kernel.prepare_resume(child.session_id()).await.unwrap(),
            message_id: message.message_id.clone(),
            activation_id: ActivationId::new("contended-activation").unwrap(),
            path: AgentPath::new(vec![1]).unwrap(),
            turn_id: TurnId::new("contended-turn").unwrap(),
            step_id: StepId::new("contended-step").unwrap(),
        });
    }
    let receipts = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        futures_util::future::join_all(
            requests
                .into_iter()
                .map(|request| kernel.claim_message(request)),
        ),
    )
    .await
    .expect("public claim contention must finish before its 60-second admission deadline");
    for receipt in receipts {
        let receipt = receipt.unwrap();
        assert_eq!(receipt.session_id, *child.session_id());
        assert_eq!(receipt.turn_id.as_str(), "contended-turn");
    }
    let controls = store
        .read_controls(
            child.session_id(),
            0,
            128,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(controls.records.iter().filter(|record| matches!(record.body(), AgentControlRecordBody::ActivationStarted { activation_id, .. } if activation_id.as_str() == "contended-activation")).count(), 1);
    assert_eq!(
        store
            .completion_reservation_count(parent.session_id())
            .await
            .unwrap(),
        1
    );
    let workers = kernel.start_workers();
    kernel.shutdown(workers).await.unwrap();
}

async fn publish_public_reply(
    kernel: &AgentKernel,
    claim: &rsi_agent_turn_protocol::TurnClaim,
    text: &str,
) {
    publish_reply_parts(kernel, claim, "final-public-model", &[text.to_owned()]).await;
}
async fn publish_reply_parts(
    kernel: &AgentKernel,
    claim: &rsi_agent_turn_protocol::TurnClaim,
    effect: &str,
    parts: &[String],
) {
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason};
    tool_origin::prepare_claimed_inputs(kernel, claim).await;
    let effect_id = EffectId::new(effect).unwrap();
    let turn_id = claim.turn_id().clone();
    let intent = vec![SessionFactBody::ModelIntent {
        turn_id: turn_id.clone(),
        effect_id: effect_id.clone(),
        purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
        snapshot: snapshot(),
        price_quote: None,
        evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
            reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
        },
    }];
    let facts = kernel.publish(claim, intent).await.unwrap().published();
    kernel
        .flush(claim, facts.last().unwrap().seq())
        .await
        .unwrap();
    let mut bodies = vec![SessionFactBody::ModelStarted {
        turn_id: turn_id.clone(),
        effect_id: effect_id.clone(),
    }];
    bodies.push(SessionFactBody::ModelAttemptSettled {
        turn_id: turn_id.clone(),
        effect_id: effect_id.clone(),
        purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
        attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
            [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Reasoning,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Reasoning("private reasoning".into()),
                },
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::ContentStarted {
                    index: 1,
                    content: ContentStart::Text,
                },
            ]
            .into_iter()
            .chain(parts.iter().map(|text| LanguageEvent::ContentDelta {
                index: 1,
                delta: ContentDelta::Text(text.clone()),
            }))
            .chain([
                LanguageEvent::ContentFinished { index: 1 },
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            ])
            .map(|event| (0, event)),
            true,
        )
        .unwrap(),
    });
    for batch in bodies.chunks(64) {
        let facts = kernel
            .publish(claim, batch.to_vec())
            .await
            .unwrap()
            .published();
        kernel
            .flush(claim, facts.last().unwrap().seq())
            .await
            .unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn agent_wait_ignores_unrelated_claims_and_skips_empty_mailbox_payloads() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory.clone()));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    let (parent, child, _lease) = active_parent_and_child(&kernel).await;
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header("unrelated-wait-root")),
            message: mailbox_message("unrelated-wait-input"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _other_executor = kernel.register("unrelated-wait-executor".into()).unwrap();
    let other = kernel
        .claim("unrelated-wait-executor", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    store.mailbox.reads.lock().unwrap().clear();
    store.mailbox.selections.lock().unwrap().clear();
    store.subtree_reads.lock().unwrap().clear();
    let cancellation = CancellationToken::new();
    let wait = tokio::spawn({
        let kernel = kernel.clone();
        let caller = kernel.agent_caller(&parent).unwrap();
        let cancellation = cancellation.clone();
        async move {
            kernel
                .wait_agent(&caller, std::time::Duration::from_mins(1), cancellation)
                .await
        }
    });
    wait_until_parked(store.as_ref(), parent.session_id()).await;
    assert!(
        !store
            .mailbox
            .selections
            .lock()
            .unwrap()
            .contains_key(parent.session_id()),
        "a direct wait needs only the first pending source, never an identity list"
    );
    kernel.release(&other).unwrap();
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(
        !store
            .subtree_reads
            .lock()
            .unwrap()
            .contains_key(parent.session_id())
    );
    assert_eq!(
        store
            .mailbox
            .reads
            .lock()
            .unwrap()
            .get(parent.session_id())
            .copied()
            .unwrap_or(0),
        0
    );
    assert!(!wait.is_finished());
    cancellation.cancel();
    assert!(matches!(wait.await.unwrap(), Err(TurnError::Cancelled)));
    kernel
        .finish_turn(&child, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .finish_turn(&parent, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn inactive_parent_does_not_spin_or_block_its_own_later_wake() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store).await;
    let workers = kernel.start_workers();
    let parent = SessionId::new("z-parent").unwrap();
    let child = SessionId::new("a-child").unwrap();
    kernel
        .submit(SubmitTurn {
            session: fresh(header(parent.as_str())),
            turn_id: TurnId::new("direct-turn").unwrap(),
            text: "delegate".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let parent_worker = kernel.register("direct-parent".into()).unwrap();
    let direct = kernel
        .claim("direct-parent", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: control_tool_caller(&kernel, &direct).await,
            child_session_id: child.clone(),
            task_name: "deferred".into(),
            message_id: MessageId::new("child-work").unwrap(),
            message: "wait for the parent activation".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    super::tool_origin::finish_control_tool(&kernel, &direct).await;
    kernel
        .finish_turn(&direct, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Resume(kernel.prepare_resume(&parent).await.unwrap()),
            message: mailbox_message("activate-parent"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let parent_claim = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("direct-parent", CancellationToken::new()),
    )
    .await
    .unwrap_or_else(|_| panic!("blocked behind child: {:?}", kernel.ready_health()))
    .unwrap()
    .unwrap();
    assert_eq!(parent_claim.session_id(), &parent);
    let child_worker = kernel.register("deferred-child".into()).unwrap();
    let child_claim = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("deferred-child", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(child_claim.session_id(), &child);
    assert_eq!(kernel.ready_health().failures, 0);
    kernel
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .finish_turn(&parent_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop((parent_worker, child_worker));
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn sibling_messages_cross_one_tree_but_only_ancestors_can_interrupt() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let worker = kernel.start_workers();
    let (parent, child, _lease) = active_parent_and_child(&kernel).await;
    let sibling_id = SessionId::new("session-review-sibling").unwrap();
    let root_caller = control_tool_caller(&kernel, &parent).await;
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: root_caller.clone(),
            child_session_id: sibling_id.clone(),
            task_name: "sibling".into(),
            message_id: MessageId::new("start-sibling").unwrap(),
            message: "inspect".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let sibling = kernel
        .claim("executor-review", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sibling.session_id(), &sibling_id);
    let caller = kernel.agent_caller(&child).unwrap();
    store.subtree_reads.lock().unwrap().clear();
    let roster = kernel.list_agents(&caller).await.unwrap();
    assert_eq!(store.subtree_reads.lock().unwrap()[parent.session_id()], 1);
    assert_eq!(roster.running, 2);
    assert_eq!(
        roster.limit,
        rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES - 1
    );
    assert_eq!(
        roster
            .agents
            .iter()
            .map(|row| &row.session_id)
            .collect::<Vec<_>>(),
        [parent.session_id(), child.session_id(), &sibling_id]
    );
    assert_eq!(
        kernel.tree_sessions(child.session_id()).await.unwrap(),
        std::slice::from_ref(child.session_id())
    );
    let send = |target: &SessionId| SendAgentMessage {
        caller: caller.clone(),
        target_session_id: target.clone(),
        message_id: MessageId::new("sibling-steer").unwrap(),
        cancellation: CancellationToken::new(),
        message: "compare findings".into(),
    };
    kernel.send_agent_message(send(&sibling_id)).await.unwrap();
    assert_eq!(
        kernel.claim_pending_step_messages(&sibling).await.unwrap(),
        1
    );
    assert!(matches!(
        kernel.send_agent_message(send(child.session_id())).await,
        Err(TurnError::Invalid(_))
    ));
    let unrelated = header("unrelated");
    kernel
        .submit_message(SubmitMessage {
            session: fresh(unrelated.clone()),
            message: mailbox_message("start-unrelated"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    assert!(matches!(
        kernel
            .send_agent_message(send(unrelated.session_id()))
            .await,
        Err(TurnError::Invalid(_))
    ));
    for target in [
        parent.session_id(),
        child.session_id(),
        &sibling_id,
        unrelated.session_id(),
    ] {
        assert!(matches!(
            kernel
                .interrupt_agent(&caller, target, CancellationToken::new())
                .await,
            Err(TurnError::Invalid(_))
        ));
    }
    assert!(
        kernel
            .interrupt_agent(&root_caller, &sibling_id, CancellationToken::new())
            .await
            .unwrap()
            .accepted
    );
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn agent_message_racing_the_targets_terminal_has_one_waking_delivery() {
    for send_first in [true, false] {
        let store = Arc::new(MemoryStore::new());
        let observed = Arc::new(FactReadRaceStore::new(store.clone()));
        let kernel =
            AgentKernel::recover_with_clock(observed.clone(), composition(), Arc::new(FixedClock))
                .await
                .unwrap();
        let workers = kernel.start_workers();
        let (parent, child, _lease) = active_parent_and_child(&kernel).await;
        let id = MessageId::new("terminal-race").unwrap();
        let message = || SendAgentMessage {
            cancellation: CancellationToken::new(),
            caller: kernel.agent_caller(&parent).unwrap(),
            target_session_id: child.session_id().clone(),
            message_id: id.clone(),
            message: "retain this steer".into(),
        };
        let send = kernel.send_agent_message(message());
        let finish = kernel.finish_turn(&child, &TurnOutcome::Completed);
        tokio::pin!(send, finish);
        observed.pause_next_agent_commit_before_apply();
        tokio::select! {
            () = observed.wait_until_agent_commit_is_before_apply() => {},
            result = &mut send, if send_first => panic!("message bypassed the target commit: {result:?}"),
            result = &mut finish, if !send_first => panic!("terminal bypassed the target commit: {result:?}"),
            () = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("commit never reached barrier"),
        }
        if send_first {
            assert!(futures_util::poll!(finish.as_mut()).is_pending());
        } else {
            assert!(futures_util::poll!(send.as_mut()).is_pending());
        }
        observed.release_agent_commit_before_apply();
        let (receipt, terminal) = tokio::join!(send, finish);
        terminal.unwrap();
        let receipt = receipt.unwrap();
        let stored = store
            .read_agent_message(child.session_id(), &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.bound_turn_id.as_ref(),
            send_first.then_some(child.turn_id())
        );
        assert_eq!(stored.target, MessageTarget::NextTurn);
        assert!(stored.wake_required);
        let retry = kernel.send_agent_message(message()).await.unwrap();
        assert_eq!(retry.accepted_control_seq, receipt.accepted_control_seq);
        kernel.shutdown(workers).await.unwrap();
    }
}
