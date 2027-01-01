use super::*;
use rsi_agent_session_protocol::{ContributionId, InputMessageSource, ToolRejection};

fn plugin_input(turn: &TurnId) -> SessionFactBody {
    SessionFactBody::InputMessageClaimed {
        turn_id: turn.clone(),
        step_id: StepId::new("step").unwrap(),
        source: InputMessageSource::PluginContext {
            tool: None,
            contribution_id: ContributionId::new("fixture.time").unwrap(),
        },
        content: vec![AgentMessageContent::Text {
            text: "Sampled at 42 ms".into(),
        }],
    }
}

fn rejection(turn: &TurnId) -> SessionFactBody {
    SessionFactBody::ToolRejected {
        additional_contexts: Vec::new(),
        origin: rsi_agent_session_protocol::ToolOrigin::Model {
            effect_id: rsi_agent_session_protocol::EffectId::new("source-model").unwrap(),
        },
        program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
        turn_id: turn.clone(),
        effect_id: EffectId::new("tool").unwrap(),
        identity: ToolResultIdentity::new("owner", "tool", "call", "a".repeat(64)).unwrap(),
        name: "bash".into(),
        arguments: serde_json::json!({"command":"printf hello"})
            .try_into()
            .unwrap(),
        rejection: ToolRejection::PolicyDenied {
            contribution_id: ContributionId::new("fixture.plan").unwrap(),
            reason: "Only reading is permitted".into(),
        },
    }
}

#[tokio::test]
async fn plugin_context_requires_the_open_step_and_no_active_effect() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let workers = kernel.start_workers();
    let submitted = submit(&kernel, "contribution-admission", "work").await;
    let lease = kernel.register("worker".into()).unwrap();
    let claim = kernel
        .claim("worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        kernel
            .publish(&claim, vec![plugin_input(&submitted.turn_id)])
            .await,
        Err(TurnError::Invalid(_))
    ));
    let step = SessionFactBody::StepStarted {
        turn_id: submitted.turn_id.clone(),
        step_id: StepId::new("step").unwrap(),
    };
    let entered = kernel
        .publish(&claim, vec![step, plugin_input(&submitted.turn_id)])
        .await
        .unwrap()
        .published();
    assert_eq!(entered.len(), 2);
    let intent = SessionFactBody::ToolIntent {
        origin: rsi_agent_session_protocol::ToolOrigin::Model {
            effect_id: rsi_agent_session_protocol::EffectId::new("source-model").unwrap(),
        },

        program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
        turn_id: submitted.turn_id.clone(),
        effect_id: EffectId::new("tool").unwrap(),
        identity: ToolResultIdentity::new("owner", "tool", "call", "a".repeat(64)).unwrap(),
        name: "bash".into(),
        arguments: serde_json::json!({}).try_into().unwrap(),
        approval: None,
        parallel_safe: false,
    };
    tool_origin::publish_model_source(&kernel, &claim, "call", "bash", &snapshot()).await;
    let facts = kernel
        .publish(&claim, vec![intent])
        .await
        .unwrap()
        .published();
    kernel
        .flush(&claim, facts.last().unwrap().seq())
        .await
        .unwrap();
    for body in [
        plugin_input(&submitted.turn_id),
        rejection(&submitted.turn_id),
        SessionFactBody::InputMessageClaimed {
            turn_id: submitted.turn_id.clone(),
            step_id: StepId::new("step").unwrap(),
            source: InputMessageSource::AgentInstructions {
                source: "workspace".into(),
                sha256: "a".repeat(64),
                replacement: true,
                tombstone: false,
            },
            content: vec![AgentMessageContent::Text {
                text: "must wait for a safe boundary".into(),
            }],
        },
    ] {
        assert!(matches!(
            kernel.publish(&claim, vec![body]).await,
            Err(TurnError::Invalid(_))
        ));
    }
    let page = store
        .read_facts(
            &submitted.session_id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(
        page.facts.last().unwrap().seq(),
        facts.last().unwrap().seq(),
        "rejected plugin inputs must not append Facts"
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Cancelled)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
}

fn contribution_header() -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("contribution-budget").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test-agent").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "system",
            ModelRef::new("deployment", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn contribution_capture_rejects_cancelled_and_terminal_turns() {
    for cancelled in [true, false] {
        let store = Arc::new(MemoryStore::new());
        let kernel = kernel(store).await;
        let workers = kernel.start_workers();
        let submitted = submit(&kernel, "contribution-closed", "work").await;
        let lease = kernel.register("worker".into()).unwrap();
        let claim = kernel
            .claim("worker", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let stopped = CancellationToken::new();
        stopped.cancel();
        assert!(
            kernel
                .contribution_context(&claim, Vec::new(), stopped)
                .await
                .is_err()
        );
        assert_eq!(
            kernel.read_facts(&claim, 0, 16).await.unwrap().through_seq,
            1
        );
        kernel
            .contribution_context(&claim, Vec::new(), CancellationToken::new())
            .await
            .unwrap();
        if cancelled {
            kernel
                .cancel(&submitted.session_id, &submitted.turn_id, None)
                .await
                .unwrap();
        } else {
            kernel
                .finish_turn(&claim, &TurnOutcome::MaxTokens)
                .await
                .unwrap();
        }
        assert!(
            kernel
                .contribution_context(&claim, Vec::new(), CancellationToken::new())
                .await
                .is_err()
        );
        if cancelled {
            kernel
                .finish_turn(&claim, &TurnOutcome::Cancelled)
                .await
                .unwrap();
        }
        drop(lease);
        kernel.shutdown(workers).await.unwrap();
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The same rejected operation is observed and replayed against both Stores.
async fn rejection_is_single_assignment_and_replays_on_both_stores() {
    for sqlite in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = if sqlite {
            Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap())
        } else {
            Arc::new(MemoryStore::new())
        };
        let kernel =
            AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
                .await
                .unwrap();
        let workers = kernel.start_workers();
        let submitted = kernel
            .submit(SubmitTurn {
                reasoning_effort: None,
                session: fresh(contribution_header()),
                turn_id: client_turn_id(),
                text: "work".into(),
                model: None,
                sandbox: None,
            })
            .await
            .unwrap();
        let lease = kernel.register("worker".into()).unwrap();
        let claim = kernel
            .claim("worker", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        kernel
            .publish(
                &claim,
                vec![SessionFactBody::StepStarted {
                    turn_id: submitted.turn_id.clone(),
                    step_id: StepId::new("step").unwrap(),
                }],
            )
            .await
            .unwrap();
        tool_origin::publish_model_calls(
            &kernel,
            &claim,
            &[("call", "bash"), ("other-call", "bash")],
            &snapshot(),
        )
        .await;
        let mut denied = rejection(&submitted.turn_id);
        if let SessionFactBody::ToolRejected { arguments, .. } = &mut denied {
            *arguments = serde_json::json!({}).try_into().unwrap();
        }
        let mut other_denied = denied.clone();
        if let SessionFactBody::ToolRejected { identity, .. } = &mut other_denied {
            *identity =
                ToolResultIdentity::new("owner", "other-tool", "other-call", "a".repeat(64))
                    .unwrap();
        }
        let bodies = vec![plugin_input(&submitted.turn_id), denied.clone()];
        let published = kernel
            .publish(&claim, bodies.clone())
            .await
            .unwrap()
            .published();
        kernel
            .flush(&claim, published.last().unwrap().seq())
            .await
            .unwrap();
        assert!(matches!(
            kernel.publish(&claim, vec![denied]).await,
            Err(TurnError::Invalid(_))
        ));
        let more = kernel
            .publish(
                &claim,
                vec![other_denied.clone(), plugin_input(&submitted.turn_id)],
            )
            .await
            .unwrap()
            .published();
        kernel
            .flush(&claim, more.last().unwrap().seq())
            .await
            .unwrap();
        let page = store
            .read_facts(
                &submitted.session_id,
                published[0].seq() - 1,
                16,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        let mut expected = bodies.clone();
        expected.push(other_denied);
        expected.push(plugin_input(&submitted.turn_id));
        assert_eq!(
            page.facts
                .iter()
                .map(|f| f.body().clone())
                .collect::<Vec<_>>(),
            expected
        );
        kernel
            .finish_turn(&claim, &TurnOutcome::Completed)
            .await
            .unwrap();
        drop(lease);
        kernel.shutdown(workers).await.unwrap();
        drop(kernel);
        if sqlite {
            drop(store);
            rsi_agent_store_sqlite::SqliteStore::verify(root.path()).unwrap();
            let reopened = rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap();
            let page = reopened
                .read_facts(
                    &submitted.session_id,
                    published[0].seq() - 1,
                    16,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .unwrap();
            assert_eq!(
                page.facts[..bodies.len()]
                    .iter()
                    .map(|f| f.body().clone())
                    .collect::<Vec<_>>(),
                bodies
            );
        }
    }
}
