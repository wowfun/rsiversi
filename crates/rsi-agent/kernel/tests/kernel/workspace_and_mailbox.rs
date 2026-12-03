use super::*;

#[tokio::test]
async fn mailbox_preserves_standing_permissions_across_restart() {
    for require_approval in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let initial = kernel(store.clone()).await;
        let workers = initial.start_workers();
        let session_id = SessionId::new("standing-permission").unwrap();
        let mut wire = serde_json::to_value(header(session_id.as_str())).unwrap();
        wire["settings"]["require_approval"] = require_approval.into();
        let mut message = mailbox_message("standing-input");
        message.options.sandbox = Some(SandboxMode::DangerFullAccess);
        initial
            .submit_message(SubmitMessage {
                session: fresh(serde_json::from_value(wire).unwrap()),
                message,
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            })
            .await
            .unwrap();
        initial.shutdown(workers).await.unwrap();

        let restarted = kernel(store.clone()).await;
        let workers = restarted.start_workers();
        restarted
            .claim_message(ClaimMessage {
                session: restarted.prepare_resume(&session_id).await.unwrap(),
                message_id: MessageId::new("standing-input").unwrap(),
                activation_id: ActivationId::new("standing-activation").unwrap(),
                path: AgentPath::root(),
                turn_id: TurnId::new("standing-turn").unwrap(),
                step_id: StepId::new("standing-step").unwrap(),
            })
            .await
            .unwrap();
        let facts = store
            .read_facts(
                &session_id,
                0,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        assert!(
            matches!(facts.facts[0].body(), SessionFactBody::MessageTurnAccepted {
            sandbox: SandboxMode::DangerFullAccess, require_approval: actual, ..
        } if *actual == require_approval)
        );
        restarted.shutdown(workers).await.unwrap();
    }
}

#[tokio::test]
async fn mailbox_admission_creates_a_zero_fact_session_and_survives_restart() {
    let store = Arc::new(MemoryStore::new());
    let first = kernel(store.clone()).await;
    let first_worker = first.start_workers();
    let session_id = SessionId::new("session-mailbox-zero-fact").unwrap();
    let receipt = first
        .submit_message(SubmitMessage {
            session: fresh(header(session_id.as_str())),
            message: mailbox_message("message-zero-fact"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    assert_eq!(receipt.state, MessageState::Pending);
    let facts = store
        .read_facts(
            &session_id,
            0,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(facts.durable_seq, 0);
    assert!(facts.facts.is_empty());
    let controls = store
        .read_controls(
            &session_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(controls.durable_seq, 2);
    assert_eq!(controls.records.len(), 2);
    let recent = store
        .list_recent_sessions(
            &rsi_agent_store_protocol::ExecutionLocations::all(),
            None,
            8,
            None,
        )
        .await
        .unwrap();
    assert_eq!(recent.sessions.len(), 1);
    assert_eq!(recent.sessions[0].header.session_id(), &session_id);
    let history = store
        .read_facts_before(
            &session_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(history.before_seq, 1);
    assert_eq!(history.durable_seq, 0);
    assert!(history.facts.is_empty());
    assert!(!history.has_more);
    let retried = first
        .submit_message(SubmitMessage {
            session: resume(&first, session_id.clone()).await,
            message: mailbox_message("message-zero-fact"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    assert_eq!(retried, receipt);
    let mut changed = mailbox_message("message-zero-fact");
    changed.content = vec![AgentMessageContent::Text {
        text: "different input".into(),
    }];
    assert!(matches!(
        first
            .submit_message(SubmitMessage {
                session: resume(&first, session_id.clone()).await,
                message: changed,
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            })
            .await,
        Err(TurnError::MessageConflict { session, message })
            if session == session_id.as_str() && message == "message-zero-fact"
    ));

    first.shutdown(first_worker).await.unwrap();
    let restarted = kernel(store).await;
    let restarted_worker = restarted.start_workers();
    assert_eq!(
        restarted
            .message_status(&session_id, &MessageId::new("message-zero-fact").unwrap())
            .await
            .unwrap(),
        receipt
    );
    assert!(matches!(
        restarted
            .outcome(&session_id, &TurnId::new("turn-never-created").unwrap())
            .await,
        Err(TurnError::TurnNotFound { session, turn })
            if session == session_id.as_str() && turn == "turn-never-created"
    ));
    restarted.shutdown(restarted_worker).await.unwrap();
}

#[tokio::test]
async fn message_claim_atomically_enters_activation_turn_step_and_input() {
    let store = Arc::new(MemoryStore::new());
    let initial = kernel(store.clone()).await;
    let initial_worker = initial.start_workers();
    let session_id = SessionId::new("session-message-claim").unwrap();
    let message_id = MessageId::new("message-claim").unwrap();
    initial
        .submit_message(SubmitMessage {
            session: fresh(header(session_id.as_str())),
            message: mailbox_message(message_id.as_str()),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    initial.shutdown(initial_worker).await.unwrap();

    let restarted = kernel(store.clone()).await;
    let restarted_worker = restarted.start_workers();
    let turn_id = TurnId::new("turn-message-claim").unwrap();
    let activation_id = ActivationId::new("activation-message-claim").unwrap();
    let step_id = StepId::new("step-message-claim").unwrap();
    let submitted = restarted
        .claim_message(ClaimMessage {
            session: restarted.prepare_resume(&session_id).await.unwrap(),
            message_id: message_id.clone(),
            activation_id: activation_id.clone(),
            path: AgentPath::root(),
            turn_id: turn_id.clone(),
            step_id: step_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(submitted.accepted_seq, 1);
    assert_eq!(
        restarted
            .message_status(&session_id, &message_id)
            .await
            .unwrap()
            .state,
        MessageState::Claimed {
            activation_id,
            turn_id: turn_id.clone(),
            step_id,
            claimed_fact_seq: 3,
        }
    );
    let facts = store
        .read_facts(
            &session_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(facts.durable_seq, 3);
    assert!(matches!(
        facts.facts[0].body(),
        SessionFactBody::MessageTurnAccepted { .. }
    ));
    assert!(matches!(
        facts.facts[1].body(),
        SessionFactBody::StepStarted { .. }
    ));
    assert!(matches!(
        facts.facts[2].body(),
        SessionFactBody::InputMessageClaimed { .. }
    ));
    let controls = store
        .read_controls(
            &session_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(controls.durable_seq, 4);

    let mut resumed = restarted
        .observe_session(
            &session_id,
            ObservationCursor {
                control_seq: 2,
                fact_seq: 2,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        resumed.next().await.unwrap().unwrap(),
        SessionObservation::Control { .. }
    ));
    assert!(matches!(
        resumed.next().await.unwrap().unwrap(),
        SessionObservation::Control { .. }
    ));
    assert!(matches!(
        resumed.next().await.unwrap().unwrap(),
        SessionObservation::Fact { .. }
    ));
    restarted.shutdown(restarted_worker).await.unwrap();
}

#[tokio::test]
async fn durable_tree_membership_for_approval_routing_survives_a_cold_restart() {
    let store = Arc::new(MemoryStore::new());
    let initial = kernel(store.clone()).await;
    let initial_worker = initial.start_workers();
    let root_id = SessionId::new("session-cold-tree-root").unwrap();
    initial
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-cold-tree-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = initial.register("executor-cold-tree-root".into()).unwrap();
    let root_claim = initial
        .claim("executor-cold-tree-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let child_id = SessionId::new("session-cold-tree-child").unwrap();
    initial
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: control_tool_caller(&initial, &root_claim).await,
            child_session_id: child_id.clone(),
            task_name: "cold-child".into(),
            message_id: MessageId::new("message-cold-tree-child").unwrap(),
            message: "complete before restart".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let _child_lease = initial.register("executor-cold-tree-child".into()).unwrap();
    let child_claim = initial
        .claim("executor-cold-tree-child", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    initial
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    tool_origin::finish_control_tool(&initial, &root_claim).await;
    assert_eq!(
        initial
            .claim_pending_step_messages(&root_claim)
            .await
            .unwrap(),
        1
    );
    initial
        .finish_turn(&root_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    initial.shutdown(initial_worker).await.unwrap();

    let restarted = kernel(store).await;
    let restarted_worker = restarted.start_workers();
    assert_eq!(
        restarted.tree_sessions(&root_id).await.unwrap(),
        [root_id, child_id]
    );
    restarted.shutdown(restarted_worker).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One live depth-three chain pins both lineage authorization and the spawn ceiling.
async fn only_a_live_ancestor_can_interrupt_a_descendant_turn() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-interrupt-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-interrupt-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel.register("executor-interrupt-root".into()).unwrap();
    let root_claim = kernel
        .claim("executor-interrupt-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let root_caller = control_tool_caller(&kernel, &root_claim).await;

    let child_id = SessionId::new("session-interrupt-child").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: root_caller.clone(),
            child_session_id: child_id.clone(),
            task_name: "interrupt-child".into(),
            message_id: MessageId::new("message-interrupt-child").unwrap(),
            message: "spawn the grandchild".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let _child_lease = kernel.register("executor-interrupt-child".into()).unwrap();
    let child_claim = kernel
        .claim("executor-interrupt-child", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let child_caller = control_tool_caller(&kernel, &child_claim).await;

    let grandchild_id = SessionId::new("session-interrupt-grandchild").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: child_caller.clone(),
            child_session_id: grandchild_id.clone(),
            task_name: "interrupt-grandchild".into(),
            message_id: MessageId::new("message-interrupt-grandchild").unwrap(),
            message: "spawn the depth-three leaf".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let _grandchild_lease = kernel
        .register("executor-interrupt-grandchild".into())
        .unwrap();
    let grandchild_claim = kernel
        .claim("executor-interrupt-grandchild", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let grandchild_caller = control_tool_caller(&kernel, &grandchild_claim).await;

    let leaf_id = SessionId::new("session-interrupt-leaf").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: grandchild_caller.clone(),
            child_session_id: leaf_id.clone(),
            task_name: "interrupt-leaf".into(),
            message_id: MessageId::new("message-interrupt-leaf").unwrap(),
            message: "remain live".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();

    assert!(matches!(
        kernel.interrupt_agent(&child_caller, &root_id, CancellationToken::new()).await,
        Err(TurnError::Invalid(message)) if message.contains("live ancestor caller")
    ));
    kernel
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let _leaf_lease = kernel.register("executor-interrupt-leaf".into()).unwrap();
    let leaf_claim = kernel
        .claim("executor-interrupt-leaf", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let leaf_caller = control_tool_caller(&kernel, &leaf_claim).await;

    // Finish `grandchild_claim` before walking depth 4..=8 so at most 3 turns (`root_claim`,
    // `leaf_claim`, and one active `deep_claim`) run concurrently within the 3-lane per-tree cap.
    kernel
        .finish_turn(&grandchild_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let mut deepest_caller = leaf_caller.clone();
    let mut deep_leases = Vec::new();
    let mut active_deep_claim = None;
    for depth in 4..=rsi_agent_session_protocol::MAXIMUM_AGENT_TREE_DEPTH {
        let deep_id = SessionId::new(format!("session-interrupt-depth-{depth}")).unwrap();
        kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller: deepest_caller.clone(),
                child_session_id: deep_id,
                task_name: format!("interrupt-depth-{depth}"),
                message_id: MessageId::new(format!("message-interrupt-depth-{depth}")).unwrap(),
                message: "walk to maximum depth".into(),
                fork_turns: ForkTurnSelection::None,
            })
            .await
            .unwrap();
        if let Some(prev_claim) = active_deep_claim.take() {
            kernel
                .finish_turn(&prev_claim, &TurnOutcome::Completed)
                .await
                .unwrap();
        }
        let exec_name = format!("executor-interrupt-depth-{depth}");
        deep_leases.push(kernel.register(exec_name.clone()).unwrap());
        let deep_claim = kernel
            .claim(&exec_name, CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        deepest_caller = control_tool_caller(&kernel, &deep_claim).await;
        active_deep_claim = Some(deep_claim);
    }
    assert_eq!(
        kernel.tree_sessions(&root_id).await.unwrap().len(),
        rsi_agent_session_protocol::MAXIMUM_AGENT_TREE_DEPTH + 1
    );
    assert!(matches!(
        kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller: deepest_caller,
                child_session_id: SessionId::new("session-too-deep").unwrap(),
                task_name: "too-deep".into(),
                message_id: MessageId::new("message-too-deep").unwrap(),
                message: "must not be admitted".into(),
                fork_turns: ForkTurnSelection::None,
            })
            .await,
        Err(TurnError::Capacity)
    ));
    if let Some(last_claim) = active_deep_claim.take() {
        kernel
            .finish_turn(&last_claim, &TurnOutcome::Completed)
            .await
            .unwrap();
    }
    drop(deep_leases);
    let queued = kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: resume(&kernel, leaf_id.clone()).await,
            turn_id: TurnId::new("turn-interrupt-queued").unwrap(),
            text: "queued work remains accepted".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    kernel
        .flush(&leaf_claim, queued.accepted_seq)
        .await
        .unwrap();
    assert_eq!(
        kernel
            .interrupt_agent(&root_caller, &leaf_id, CancellationToken::new())
            .await
            .unwrap(),
        rsi_agent_turn_protocol::CancelResult {
            accepted: true,
            already_terminal: false,
        }
    );
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The exact 256-node boundary requires constructing every durable child identity.
async fn spawn_rejects_the_two_hundred_fifty_seventh_tree_session() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let root_id = SessionId::new("session-tree-capacity-root").unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header(root_id.as_str())),
            message: mailbox_message("message-tree-capacity-root"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _root_lease = kernel
        .register("executor-tree-capacity-root".into())
        .unwrap();
    let root_claim = kernel
        .claim("executor-tree-capacity-root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller(&kernel, &root_claim).await;
    let parent_header = root_claim.header().clone();
    let parent_fingerprint = parent_header.fingerprint().unwrap();
    let empty_fact_prefix = fact_prefix_sha256(std::iter::empty::<&SessionFact>()).unwrap();
    let sessions = (1..rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES)
        .map(|index| {
            let child_id = SessionId::new(format!("session-tree-capacity-child-{index}")).unwrap();
            let origin = rsi_agent_session_protocol::ForkOrigin {
                parent: rsi_agent_session_protocol::HistoryOrigin {
                    parent_session_id: root_id.clone(),
                    parent_header_fingerprint: parent_fingerprint.clone(),
                    point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                        turn_id: root_claim.turn_id().clone(),
                    },
                    resolved_after_seq: 0,
                    resolved_terminal_seq: 0,
                    terminal_prefix_sha256: empty_fact_prefix.clone(),
                    resolved_terminal_control_seq: 0,
                    requested_turns: ForkTurnSelection::None,
                    effective_turns: 0,
                }
                .into(),
                root_session_id: root_id.clone(),
                path: AgentPath::new(vec![u16::try_from(index).unwrap()]).unwrap(),
                task_name: format!("capacity-child-{index}"),
            };
            let child_header = parent_header
                .forked_child(
                    child_id.clone(),
                    50,
                    origin,
                    rsi_agent_session_protocol::ModelSelection::baseline(parent_header.settings()),
                    None,
                )
                .unwrap();
            rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: child_id.clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(child_header),
                facts: Vec::new(),
                controls: vec![
                    rsi_agent_session_protocol::AgentControlRecord::new(
                        1,
                        50,
                        AgentControlRecordBody::MessageAccepted {
                            message: AgentMessage {
                                message_id: MessageId::new(format!(
                                    "message-tree-capacity-child-{index}"
                                ))
                                .unwrap(),
                                source: AgentMessageSource::Human { attribution: None },
                                content: vec![AgentMessageContent::Text {
                                    text: "remain ready".into(),
                                }],
                                options: MessageOptions::default(),
                            },
                            root_session_id: root_id.clone(),
                            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                            bound_turn_id: None,
                            target: MessageTarget::NextTurn,
                            wake_required: true,
                        },
                    )
                    .unwrap(),
                ],
            }
        })
        .collect::<Vec<_>>();
    for session in sessions {
        store
            .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
                sessions: vec![session],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
    }

    assert_eq!(
        kernel.tree_sessions(&root_id).await.unwrap().len(),
        rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES
    );
    assert!(matches!(
        kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller,
                child_session_id: SessionId::new("session-tree-capacity-overflow").unwrap(),
                task_name: "capacity-overflow".into(),
                message_id: MessageId::new("message-tree-capacity-overflow").unwrap(),
                message: "must not be admitted".into(),
                fork_turns: ForkTurnSelection::None,
            })
            .await,
        Err(TurnError::Capacity)
    ));
    kernel.shutdown(worker).await.unwrap();
}
