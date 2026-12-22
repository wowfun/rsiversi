use super::*;
use rsi_agent_goal::{GoalAction, GoalPhase, GoalState};
use rsi_agent_session_protocol::{DomainRequestId, InputMessageSource};
use rsi_goal::{GoalControl, GoalDriverStage};
use rsi_session_protocol::SessionHandle;

use super::create_standard_session as create;

async fn state(handle: &Arc<dyn SessionHandle>) -> GoalState {
    let snapshot = handle
        .observe_projections()
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let entry = snapshot
        .snapshot()
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == rsi_agent_goal::GOAL_PROJECTION)
        .unwrap();
    serde_json::from_value(entry.view().unwrap().value().clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_uncharged_draft_or_published_goal_without_provider_spend() {
    use rsi_agent_session_protocol::{CommandArguments, ContributionId, SessionCommandInvocation};
    for published in [false, true] {
        let (endpoint, requests, provider) = capturing_provider().await;
        let fixture = fixture(&endpoint);
        let running = fixture.boot().await;
        let handle = create(&running, &fixture, "abandon-unaccepted").await;
        let stage = |goal: &str| GoalAction::Create {
            id: DomainRequestId::new(goal).unwrap(),
            objective: "Verify task".into(),
            constraints: String::new(),
            max_rounds: Some(1),
        };
        handle
            .execute_command(SessionCommandInvocation {
                command: ContributionId::new(rsi_agent_goal::GOAL_COMMAND).unwrap(),
                request_id: DomainRequestId::new("stage-original").unwrap(),
                expected_revision: handle.commands().await.unwrap().revision(),
                arguments: CommandArguments::new(serde_json::to_value(stage("test-goal")).unwrap())
                    .unwrap(),
            })
            .await
            .unwrap();
        if published {
            run_message_to_terminal(&handle, "human-first").await;
        }
        let before = requests.lock().unwrap().len();
        control(
            &handle,
            "cancel-unaccepted",
            GoalAction::Cancel {
                id: DomainRequestId::new("test-goal").unwrap(),
            },
        )
        .await;
        let goal = state(&handle).await.goal.unwrap();
        assert_eq!(goal.phase, GoalPhase::Paused);
        assert_eq!(goal.allocated_rounds, 0);
        assert!(goal.reservation.is_none());
        assert!(!handle.goal_status().await.unwrap().armed);
        control(
            &handle,
            "clear-before-replacement",
            GoalAction::Clear {
                id: DomainRequestId::new("test-goal").unwrap(),
            },
        )
        .await;
        handle
            .execute_command(SessionCommandInvocation {
                command: ContributionId::new(rsi_agent_goal::GOAL_COMMAND).unwrap(),
                request_id: DomainRequestId::new("stage-replacement").unwrap(),
                expected_revision: handle.commands().await.unwrap().revision(),
                arguments: CommandArguments::new(
                    serde_json::to_value(stage("replacement")).unwrap(),
                )
                .unwrap(),
            })
            .await
            .unwrap();
        assert_eq!(
            state(&handle).await.goal.unwrap().id.as_str(),
            "replacement"
        );
        assert_eq!(requests.lock().unwrap().len(), before);
        drop(handle);
        assert!(running.shutdown().await.is_clean());
        provider.abort();
    }
}

async fn start(handle: &Arc<dyn SessionHandle>, rounds: u64) -> rsi_goal::GoalControlReceipt {
    handle
        .control_goal(GoalControl {
            published_at_ms: None,
            request_id: DomainRequestId::new("create-goal").unwrap(),
            expected_revision: handle.commands().await.unwrap().revision(),
            action: GoalAction::Create {
                id: DomainRequestId::new("test-goal").unwrap(),
                objective: "Produce a verified task result".into(),
                constraints: "Use only the fixture workspace".into(),
                max_rounds: Some(rounds),
            },
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ordinary_draft_publication_then_restart_resume_allocates_first_goal_round() {
    use rsi_agent_session_protocol::{CommandArguments, ContributionId, SessionCommandInvocation};
    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "unadmitted-baseline").await;
    // Stage through the public command seam: exactly the durable state before
    // the controller's first submit, without a timing race in this regression.
    handle
        .execute_command(SessionCommandInvocation {
            command: ContributionId::new(rsi_agent_goal::GOAL_COMMAND).unwrap(),
            request_id: DomainRequestId::new("stage-goal").unwrap(),
            expected_revision: handle.commands().await.unwrap().revision(),
            arguments: CommandArguments::new(
                serde_json::to_value(GoalAction::Create {
                    id: DomainRequestId::new("test-goal").unwrap(),
                    objective: "Verify the task".into(),
                    constraints: String::new(),
                    max_rounds: Some(1),
                })
                .unwrap(),
            )
            .unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(state(&handle).await.goal.unwrap().allocated_rounds, 0);
    assert!(state(&handle).await.goal.unwrap().reservation.is_none());
    run_message_to_terminal(&handle, "human-first").await;
    assert_eq!(state(&handle).await.goal.unwrap().allocated_rounds, 0);
    assert!(state(&handle).await.goal.unwrap().reservation.is_none());
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let restarted = fixture.boot().await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("unadmitted-baseline").unwrap())
        .await
        .unwrap();
    assert!(!handle.goal_status().await.unwrap().armed);
    control(
        &handle,
        "resume-baseline",
        GoalAction::Resume {
            id: DomainRequestId::new("test-goal").unwrap(),
        },
    )
    .await;
    let live = stopped(&handle).await;
    assert_eq!(live.stage, GoalDriverStage::Disarmed, "{live:?}");
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 1);
    assert_eq!(goal.phase, GoalPhase::Blocked);
    let settled = goal.reservation.unwrap();
    assert_eq!(settled.round, 1);
    assert!(settled.request_id.is_some() && settled.settlement.is_some());
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

async fn stopped(handle: &Arc<dyn SessionHandle>) -> rsi_goal::GoalLiveState {
    let mut stream = handle.observe_goal().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let state = stream.next().await.unwrap().unwrap();
            if matches!(
                state.stage,
                GoalDriverStage::Disarmed | GoalDriverStage::Failed
            ) {
                return state;
            }
        }
    })
    .await
    .expect("Goal did not settle")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn draft_goal_drives_exact_allocations_and_restart_reads_do_not_arm() {
    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-rounds").await;
    assert_eq!(state(&handle).await, GoalState::default());
    assert!(!handle.goal_status().await.unwrap().armed);
    let receipt = start(&handle, 2).await;
    assert!(receipt.live.armed);
    let live = stopped(&handle).await;
    assert_eq!(live.stage, GoalDriverStage::Disarmed, "{live:?}");
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 2);
    assert_eq!(goal.phase, GoalPhase::Blocked);
    assert!(goal.reservation.unwrap().settlement.is_some());
    assert_eq!(requests.lock().unwrap().len(), 2);
    let history = handle.history_before(None, 128).await.unwrap();
    assert!(!history.has_more);
    assert_eq!(
        history
            .facts
            .iter()
            .filter(|fact| matches!(
                fact.body(),
                SessionFactBody::InputMessageClaimed {
                    source: InputMessageSource::Continuation { .. },
                    ..
                }
            ))
            .count(),
        2
    );
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let restarted = fixture.boot().await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("goal-rounds").unwrap())
        .await
        .unwrap();
    assert!(!handle.goal_status().await.unwrap().armed);
    assert_eq!(state(&handle).await.goal.unwrap().allocated_rounds, 2);
    handle
        .command_status(&DomainRequestId::new("create-goal").unwrap())
        .await
        .unwrap();
    assert!(!handle.goal_status().await.unwrap().armed);
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

async fn reporting_chat(Json(request): Json<serde_json::Value>) -> Response {
    report_response(&request, "complete", "The fixed fixture result was checked")
}

fn report_response(request: &serde_json::Value, kind: &str, evidence: &str) -> Response {
    // ExclusiveFinal orders the Tool batch; the provider still closes the Turn.
    if request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool")
    {
        return chat();
    }
    let arguments =
        serde_json::json!({"goal_id":"test-goal","kind":kind,"evidence":evidence}).to_string();
    let call = serde_json::json!({"choices":[{"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"goal-report","type":"function","function":{"name":"report_goal","arguments":arguments}}]},"finish_reason":null}]});
    let finish = serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":2,"completion_tokens":1}});
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(format!(
            "data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
        )))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_report_tool_completes_only_after_its_source_turn() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let provider = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(reporting_chat)),
        )
        .await
        .unwrap();
    });
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-report").await;
    start(&handle, 3).await;
    let live = stopped(&handle).await;
    assert_eq!(live.stage, GoalDriverStage::Disarmed, "{live:?}");
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Completed, "{goal:?}");
    assert_eq!(goal.allocated_rounds, 1);
    let report = goal.report.unwrap();
    let history = handle.history_before(None, 128).await.unwrap();
    assert!(history.facts.iter().any(|fact| matches!(fact.body(), SessionFactBody::TurnTerminal { turn_id, outcome: rsi_agent_session_protocol::TurnOutcome::Completed, .. } if turn_id == &report.source_turn)));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_maximum_escaped_blocker_survives_host_restart() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let provider = tokio::spawn(async move {
        let route = post(|Json(request)| async move {
            report_response(&request, "blocked", &"\\".repeat(4096))
        });
        axum::serve(listener, Router::new().route("/v1/chat/completions", route))
            .await
            .unwrap();
    });
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "escaped-blocker").await;
    control(
        &handle,
        "create-escaped",
        GoalAction::Create {
            id: DomainRequestId::new("test-goal").unwrap(),
            objective: "\\".repeat(8192),
            constraints: "\"".repeat(4096),
            max_rounds: Some(2),
        },
    )
    .await;
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Blocked, "{:?}", goal.reason);
    assert_eq!(goal.allocated_rounds, 1);
    assert_eq!(goal.verified_report().unwrap().evidence, "\\".repeat(4096));
    assert!(goal.reservation.as_ref().unwrap().settlement.is_some());
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
    let restarted = fixture.boot().await;
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("escaped-blocker").unwrap())
        .await
        .unwrap();
    assert_eq!(state(&handle).await.goal.unwrap(), goal);
    assert!(!handle.goal_status().await.unwrap().armed);
    assert!(restarted.shutdown().await.is_clean());
}

#[cfg(feature = "full")]
async fn workflow_chat(Json(request): Json<serde_json::Value>) -> Response {
    if request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool")
    {
        return chat();
    }
    let arguments = serde_json::json!({"script":"return {goalWorkflow: 42};"}).to_string();
    let call = serde_json::json!({"choices":[{"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"goal-workflow","type":"function","function":{"name":"run_workflow","arguments":arguments}}]},"finish_reason":null}]});
    let finish = serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":2,"completion_tokens":1}});
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(format!(
            "data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
        )))
        .unwrap()
}

#[cfg(feature = "full")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit RSI_TEST_NODE native integration"]
async fn finite_goal_round_creates_and_completes_one_real_workflow() {
    use rsi_agent_session_protocol::{AgentPresetId, ProgramOutcome};
    let node =
        std::fs::canonicalize(std::env::var_os("RSI_TEST_NODE").expect("explicit Node")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let profile = std::fs::read_to_string(&fixture.profile).unwrap();
    std::fs::write(
        &fixture.profile,
        format!(
            "{profile}\n[[steps]]\nkind='plugin'\nid='fixture-program'\nplugin='rsi.agent.program.runtime'\nconfig={{node={}}}\n",
            serde_json::to_string(&node).unwrap(),
        ),
    )
    .unwrap();
    let provider = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(workflow_chat)),
        )
        .await
        .unwrap();
    });
    let running = fixture.boot().await;
    let handle = running
        .session_service()
        .unwrap()
        .create(CreateSession {
            fork: None,
            workspace_id: running
                .workspace_registry()
                .unwrap()
                .get_or_create(&fixture.workspace)
                .await
                .unwrap()
                .id,
            session_id: SessionId::new("goal-workflow").unwrap(),
            agent_preset_id: Some(AgentPresetId::new("workflow").unwrap()),
        })
        .await
        .unwrap();
    start(&handle, 1).await;
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    let history = handle.history_before(None, 128).await.unwrap();
    assert!(!history.has_more);
    let workflows = handle
        .list_workflows(rsi_session_protocol::WorkflowList {
            cursor: None,
            limit: 16,
        })
        .await
        .unwrap();
    let completed = workflows
        .runs
        .iter()
        .filter(|run| run.outcome == Some(ProgramOutcome::Completed))
        .count();
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 1);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
    assert_eq!(
        completed, 1,
        "a finite Goal round must complete its workflow: {:?}",
        history.facts
    );
    assert_eq!(workflows.runs.len(), 1);
}

#[derive(Default)]
struct Gate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    requests: std::sync::atomic::AtomicUsize,
}

async fn gated_chat(State(gate): State<Arc<Gate>>, _: Bytes) -> Response {
    gate.requests
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    gate.entered.notify_one();
    gate.release.notified().await;
    chat()
}

async fn gated() -> (Fixture, Arc<Gate>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let gate = Arc::new(Gate::default());
    let router = Router::new()
        .route("/v1/chat/completions", post(gated_chat))
        .with_state(gate.clone());
    let provider = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (fixture, gate, provider)
}

async fn entered(gate: &Gate) {
    tokio::time::timeout(std::time::Duration::from_secs(10), gate.entered.notified())
        .await
        .unwrap();
}

async fn control(handle: &Arc<dyn SessionHandle>, id: &str, action: GoalAction) {
    handle
        .control_goal(GoalControl {
            published_at_ms: None,
            request_id: DomainRequestId::new(id).unwrap(),
            expected_revision: handle.commands().await.unwrap().revision(),
            action,
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_keeps_claimed_round_running_then_resume_preserves_allocation() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-pause").await;
    start(&handle, 2).await;
    entered(&gate).await;
    let pause = GoalControl {
        request_id: DomainRequestId::new("pause-goal").unwrap(),
        published_at_ms: None,
        expected_revision: handle.commands().await.unwrap().revision(),
        action: GoalAction::Pause {
            id: DomainRequestId::new("test-goal").unwrap(),
        },
    };
    let first = handle.control_goal(pause.clone()).await.unwrap();
    assert!(!handle.goal_status().await.unwrap().armed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Paused);
    assert!(goal.reservation.unwrap().settlement.is_none());
    gate.release.notify_one();
    let live = stopped(&handle).await;
    assert_eq!(live.stage, GoalDriverStage::Disarmed, "{live:?}");
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 1);
    assert!(matches!(
        goal.reservation.unwrap().settlement,
        Some(rsi_agent_goal::RoundSettlement::Turn {
            outcome: rsi_agent_goal::RoundOutcome::Completed,
            ..
        })
    ));
    control(
        &handle,
        "resume-goal",
        GoalAction::Resume {
            id: DomainRequestId::new("test-goal").unwrap(),
        },
    )
    .await;
    entered(&gate).await;
    let replay = handle.control_goal(pause).await.unwrap();
    assert_eq!(replay.command, first.command);
    assert!(replay.live.armed, "an old pause revoked the resumed driver");
    gate.release.notify_one();
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 2);
    assert_eq!(goal.phase, GoalPhase::Blocked);
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn application_edit_extends_a_claimed_goal_and_clear_leaves_the_current_turn_running() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-edit").await;
    start(&handle, 1).await;
    entered(&gate).await;
    let old = state(&handle).await.goal.unwrap();
    let first = old.reservation.unwrap();
    let edit = GoalControl {
        request_id: DomainRequestId::new("edit-current").unwrap(),
        expected_revision: handle.commands().await.unwrap().revision(),
        published_at_ms: Some(12.try_into().unwrap()),
        action: GoalAction::Edit {
            id: old.id.clone(),
            objective: Some("Review the amended objective".into()),
            max_rounds: Some(20),
        },
    };
    let committed = handle
        .execute_command(edit.invocation().unwrap())
        .await
        .unwrap();
    let replay = handle.control_application_goal(edit).await.unwrap();
    assert_eq!(replay.command, committed);
    assert!(replay.live.armed);
    let direct = GoalControl {
        request_id: DomainRequestId::new("edit-amendment").unwrap(),
        expected_revision: replay.command.revision(),
        published_at_ms: Some(13.try_into().unwrap()),
        action: GoalAction::Edit {
            id: old.id.clone(),
            objective: Some("Review the final amendment".into()),
            max_rounds: None,
        },
    };
    let amended = handle
        .control_application_goal(direct.clone())
        .await
        .unwrap();
    assert!(amended.live.armed);
    assert_eq!(
        handle
            .control_application_goal(direct)
            .await
            .unwrap()
            .command,
        amended.command
    );
    let after = state(&handle).await.goal.unwrap();
    assert_eq!(after.allocated_rounds, 1);
    assert_eq!(
        after.reservation.as_ref().unwrap().message_id,
        first.message_id
    );
    assert_eq!(after.reservation.unwrap().input_sha256, first.input_sha256);
    gate.release.notify_one();
    entered(&gate).await;
    let second = state(&handle).await.goal.unwrap().reservation.unwrap();
    assert_eq!(second.round, 2);
    let receipt = handle.message_status(&second.message_id).await.unwrap();
    let input = handle
        .read_message(&second.message_id, receipt.accepted_control_seq)
        .await
        .unwrap();
    let text = serde_json::to_string(&input.content).unwrap();
    assert!(text.contains("2/20") && text.contains("Review the final amendment"));
    control(&handle, "clear-current", GoalAction::Clear { id: old.id }).await;
    assert!(state(&handle).await.goal.is_none());
    assert!(matches!(
        handle
            .message_status(&second.message_id)
            .await
            .unwrap()
            .state,
        rsi_agent_turn_protocol::MessageState::Claimed { .. }
    ));
    control(
        &handle,
        "replacement",
        GoalAction::Create {
            id: DomainRequestId::new("next-goal").unwrap(),
            objective: "Review a fresh draft".into(),
            constraints: String::new(),
            max_rounds: Some(1),
        },
    )
    .await;
    gate.release.notify_one();
    entered(&gate).await;
    gate.release.notify_one();
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    let final_goal = state(&handle).await.goal.unwrap();
    assert_eq!(final_goal.id.as_str(), "next-goal");
    assert_eq!(final_goal.allocated_rounds, 1);
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn application_goal_edits_on_a_blank_keep_receipts_and_start_no_turn() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "blank-goal").await;
    let id = handle.header().await.unwrap().session_id().clone();
    let revision = prepare_same_draft_twice(&handle).await;
    let goal_id = DomainRequestId::new("draft-review").unwrap();
    let create = GoalControl {
        published_at_ms: Some(10.try_into().unwrap()),
        expected_revision: revision,
        request_id: DomainRequestId::new("create-review").unwrap(),
        action: GoalAction::Create {
            id: goal_id.clone(),
            objective: "Review a draft".into(),
            constraints: String::new(),
            max_rounds: Some(2),
        },
    };
    let typed = create.invocation().unwrap();
    let wire = rsi_agent_session_protocol::SessionCommandInvocation {
        arguments: rsi_agent_session_protocol::CommandArguments::new(serde_json::json!({
            "action":"create","id":"draft-review","objective":"Review a draft",
            "constraints":"","max_rounds":2,"published_at_ms":10
        }))
        .unwrap(),
        ..typed.clone()
    };
    assert_eq!(wire.digest().unwrap(), typed.digest().unwrap());
    let created = handle.execute_command(wire).await.unwrap();
    assert!(matches!(
        handle.control_goal(create.clone()).await,
        Err(rsi_session_protocol::SessionError::Api(
            rsi_api_protocol::ApiError::Unauthorized
        ))
    ));
    let complete = GoalControl {
        published_at_ms: Some(12.try_into().unwrap()),
        expected_revision: created.revision(),
        request_id: DomainRequestId::new("complete-review").unwrap(),
        action: GoalAction::Complete {
            id: goal_id,
            source: rsi_agent_goal::GoalCompleter::Plugin {
                name: "@fixture/review".into(),
            },
        },
    };
    let done = handle
        .control_application_goal(complete.clone())
        .await
        .unwrap();
    assert!(!done.live.armed);
    assert_eq!(
        done.command.invocation_sha256(),
        complete.invocation().unwrap().digest().unwrap()
    );
    let mut altered = complete.clone();
    altered.published_at_ms = Some(11.try_into().unwrap());
    assert_ne!(
        done.command.invocation_sha256(),
        altered.invocation().unwrap().digest().unwrap()
    );
    assert!(running.shutdown().await.is_clean());
    drop(handle);
    let reopened = fixture.boot().await;
    let handle = reopened
        .session_service()
        .unwrap()
        .attach(&id)
        .await
        .unwrap();
    assert_eq!(
        handle.command_status(&create.request_id).await.unwrap(),
        Some(created)
    );
    assert_eq!(
        handle.command_status(&complete.request_id).await.unwrap(),
        Some(done.command)
    );
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Completed);
    assert_eq!(goal.allocated_rounds, 0);
    assert!(goal.report.is_none());
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(reopened.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn application_disarm_keeps_the_claimed_turn_and_writes_no_goal_change() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "plugin-disarm").await;
    handle.disarm_application_goal().await.unwrap();
    start(&handle, 3).await;
    entered(&gate).await;
    let revision = handle.commands().await.unwrap().revision();
    let before = state(&handle).await;
    let mut updates = handle.observe_goal().await.unwrap();
    assert!(updates.next().await.unwrap().unwrap().armed);
    handle.disarm_application_goal().await.unwrap();
    assert!(!updates.next().await.unwrap().unwrap().armed);
    handle.disarm_application_goal().await.unwrap();
    assert_eq!(handle.commands().await.unwrap().revision(), revision);
    assert_eq!(state(&handle).await, before);
    gate.release.notify_one();
    assert!(!stopped(&handle).await.armed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.allocated_rounds, 1);
    assert!(!goal.unsettled());
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    drop((updates, handle));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_completion_preserves_the_running_round_and_survives_reattachment() {
    authored_stop(
        GoalAction::Complete {
            id: DomainRequestId::new("test-goal").unwrap(),
            source: rsi_agent_goal::GoalCompleter::Plugin {
                name: "@fixture/complete".into(),
            },
        },
        GoalPhase::Completed,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn policy_block_preserves_the_running_round_and_survives_reattachment() {
    authored_stop(
        GoalAction::Block {
            id: DomainRequestId::new("test-goal").unwrap(),
            code: "needs-input".into(),
            message: "Choose the destination".into(),
        },
        GoalPhase::Blocked,
    )
    .await;
}

async fn authored_stop(action: GoalAction, phase: GoalPhase) {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "plugin-stop").await;
    let stale = handle.commands().await.unwrap().revision();
    start(&handle, 3).await;
    entered(&gate).await;
    let (source, code, reason) = match &action {
        GoalAction::Complete { source, .. } => (Some(source.clone()), None, None),
        GoalAction::Block { code, message, .. } => {
            (None, Some(code.clone()), Some(message.clone()))
        }
        _ => unreachable!(),
    };
    let request = GoalControl {
        published_at_ms: None,
        request_id: DomainRequestId::new("completion").unwrap(),
        expected_revision: stale,
        action,
    };
    assert!(matches!(
        handle.control_goal(request.clone()).await,
        Err(rsi_session_protocol::SessionError::Api(
            rsi_api_protocol::ApiError::Unauthorized
        ))
    ));
    assert!(
        handle
            .control_application_goal(request.clone())
            .await
            .is_err()
    );
    assert!(handle.goal_status().await.unwrap().armed);
    let current = GoalControl {
        request_id: DomainRequestId::new("stop-current").unwrap(),
        expected_revision: handle.commands().await.unwrap().revision(),
        ..request
    };
    assert!(
        handle
            .execute_command(current.invocation().unwrap())
            .await
            .is_err()
    );
    assert!(handle.goal_status().await.unwrap().armed);
    handle.control_application_goal(current).await.unwrap();
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, phase);
    assert!(goal.unsettled());
    assert!(goal.report.is_none());
    gate.release.notify_one();
    assert!(!stopped(&handle).await.armed);
    let session_id = handle.header().await.unwrap().session_id().clone();
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let reopened = fixture.boot().await;
    let handle = reopened
        .session_service()
        .unwrap()
        .attach(&session_id)
        .await
        .unwrap();
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, phase);
    assert_eq!(goal.completed_by, source);
    assert_eq!(goal.block_code, code);
    assert_eq!(goal.reason, reason);
    assert_eq!(goal.allocated_rounds, 1);
    assert!(!goal.unsettled());
    assert!(goal.verified_report().is_none());
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(reopened.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_targets_claimed_goal_and_settles_without_another_round() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-cancel").await;
    start(&handle, 3).await;
    entered(&gate).await;
    let message = state(&handle)
        .await
        .goal
        .unwrap()
        .reservation
        .unwrap()
        .message_id;
    let rsi_agent_turn_protocol::MessageState::Claimed { turn_id, .. } =
        handle.message_status(&message).await.unwrap().state
    else {
        panic!("provider gate requires a claimed Turn");
    };
    let jobs_request = rsi_agent_turn_protocol::TurnJobsRequest {
        turn_id,
        generation: None,
        after: None,
        limit: 32,
    };
    assert!(
        handle
            .read_jobs(jobs_request.clone())
            .await
            .unwrap()
            .page()
            .jobs
            .is_empty()
    );
    control(
        &handle,
        "cancel-goal",
        GoalAction::Cancel {
            id: DomainRequestId::new("test-goal").unwrap(),
        },
    )
    .await;
    let live = stopped(&handle).await;
    assert_eq!(live.stage, GoalDriverStage::Disarmed, "{live:?}");
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Paused);
    assert_eq!(goal.allocated_rounds, 1);
    assert!(matches!(
        handle.read_jobs(jobs_request).await,
        Err(SessionError::NotFound(_))
    ));
    assert!(matches!(
        goal.reservation.unwrap().settlement,
        Some(rsi_agent_goal::RoundSettlement::Turn {
            outcome: rsi_agent_goal::RoundOutcome::Cancelled,
            ..
        })
    ));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replayed_cancel_cannot_revoke_a_replacement_goal_in_the_same_session() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-replaced").await;
    start(&handle, 2).await;
    entered(&gate).await;
    let original = DomainRequestId::new("test-goal").unwrap();
    let cancel = GoalControl {
        published_at_ms: None,
        request_id: DomainRequestId::new("cancel-original").unwrap(),
        expected_revision: handle.commands().await.unwrap().revision(),
        action: GoalAction::Cancel {
            id: original.clone(),
        },
    };
    let first = handle.control_goal(cancel.clone()).await.unwrap();
    stopped(&handle).await;
    control(
        &handle,
        "resume-original",
        GoalAction::Resume {
            id: original.clone(),
        },
    )
    .await;
    entered(&gate).await;
    control(
        &handle,
        "pause-resumed",
        GoalAction::Pause {
            id: original.clone(),
        },
    )
    .await;
    let replay = handle.control_goal(cancel.clone()).await.unwrap();
    assert_eq!(replay.command, first.command);
    gate.release.notify_one();
    stopped(&handle).await;
    assert!(
        matches!(
            state(&handle)
                .await
                .goal
                .unwrap()
                .reservation
                .unwrap()
                .settlement,
            Some(rsi_agent_goal::RoundSettlement::Turn {
                outcome: rsi_agent_goal::RoundOutcome::Completed,
                ..
            })
        ),
        "an old cancel stopped a later paused round"
    );
    control(
        &handle,
        "clear-original",
        GoalAction::Clear { id: original },
    )
    .await;
    let replacement = DomainRequestId::new("replacement").unwrap();
    control(
        &handle,
        "start-replacement",
        GoalAction::Create {
            id: replacement.clone(),
            objective: "Keep this turn running".into(),
            constraints: String::new(),
            max_rounds: Some(2),
        },
    )
    .await;
    entered(&gate).await;
    let message = state(&handle)
        .await
        .goal
        .unwrap()
        .reservation
        .unwrap()
        .message_id;
    let replay = handle.control_goal(cancel).await.unwrap();
    assert_eq!(replay.command, first.command);
    assert!(replay.live.armed, "an old cancel revoked the new driver");
    assert!(matches!(
        handle.message_status(&message).await.unwrap().state,
        rsi_agent_turn_protocol::MessageState::Claimed { .. }
    ));
    control(
        &handle,
        "cancel-replacement",
        GoalAction::Cancel { id: replacement },
    )
    .await;
    stopped(&handle).await;
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn detach_leaves_host_driver_owned_and_host_shutdown_settles_it() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-detach").await;
    start(&handle, 3).await;
    entered(&gate).await;
    drop(handle);
    let attached = running
        .session_service()
        .unwrap()
        .attach(&SessionId::new("goal-detach").unwrap())
        .await
        .unwrap();
    assert!(attached.goal_status().await.unwrap().armed);
    let report = running.shutdown().await;
    assert!(report.is_clean(), "{report:?}");
    // A process restart releases caller-held Store owners as well as Host supplies.
    drop(attached);
    let restarted = fixture.boot().await;
    let attached = restarted
        .session_service()
        .unwrap()
        .attach(&SessionId::new("goal-detach").unwrap())
        .await
        .unwrap();
    assert!(!attached.goal_status().await.unwrap().armed);
    let goal = state(&attached).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 1);
    assert!(goal.reservation.unwrap().settlement.is_some());
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_goal_control_and_observation_use_the_same_host_driver() {
    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let daemon = DaemonFixture::new(&fixture).await;
    let workspace_id = daemon
        .running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap()
        .id;
    let handle = daemon
        .connection
        .session_service()
        .create(CreateSession {
            fork: None,
            workspace_id,
            session_id: SessionId::new("remote-goal").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    start(&handle, 2).await;
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    assert_eq!(state(&handle).await.goal.unwrap().allocated_rounds, 2);
    assert_eq!(requests.lock().unwrap().len(), 2);
    daemon.shutdown().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_stale_cancel_is_known_rejection_and_fresh_cancel_settles_exact_round() {
    let (fixture, gate, provider) = gated().await;
    let daemon = DaemonFixture::new(&fixture).await;
    let local = create(&daemon.running, &fixture, "remote-stale-cancel").await;
    let handle = daemon
        .connection
        .session_service()
        .attach(local.header().await.unwrap().session_id())
        .await
        .unwrap();
    start(&handle, 3).await;
    entered(&gate).await;
    let header = handle.header().await.unwrap();
    let target = serde_json::json!(header.session_id());
    let (caller, _) = paired_viewer(&daemon.running, "Goal viewer").await;
    assert_unauthorized_goal_edits(&daemon.running, &handle, &caller, &target).await;
    let request_id = DomainRequestId::new("stale-cancel").unwrap();
    let rejected = handle
        .control_goal(GoalControl {
            published_at_ms: None,
            request_id: request_id.clone(),
            expected_revision: rsi_agent_session_protocol::CommandRevision::Durable {
                control_seq: 1,
            },
            action: GoalAction::Cancel {
                id: DomainRequestId::new("test-goal").unwrap(),
            },
        })
        .await;
    assert!(
        matches!(&rejected, Err(SessionError::CommandRevisionConflict { expected: rsi_agent_session_protocol::CommandRevision::Durable { control_seq: 1 }, actual: rsi_agent_session_protocol::CommandRevision::Durable { control_seq } }) if *control_seq > 1),
        "{rejected:?}"
    );
    assert!(handle.command_status(&request_id).await.unwrap().is_none());
    assert!(!handle.goal_status().await.unwrap().armed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Active);
    assert!(goal.reservation.unwrap().settlement.is_none());
    control(
        &handle,
        "fresh-cancel",
        GoalAction::Cancel {
            id: DomainRequestId::new("test-goal").unwrap(),
        },
    )
    .await;
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 1);
    assert!(matches!(
        goal.reservation.unwrap().settlement,
        Some(rsi_agent_goal::RoundSettlement::Turn {
            outcome: rsi_agent_goal::RoundOutcome::Cancelled,
            ..
        })
    ));
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    let participant = serde_json::json!({
        "request_id":"participant-complete", "expected_revision":handle.commands().await.unwrap().revision(),
        "action":{"action":"complete","id":"test-goal","source":{"kind":"participant"}}
    });
    session_wire(
        &daemon.running,
        caller,
        rsi_session_api::Operation::GoalControl,
        &target,
        participant,
    )
    .await
    .unwrap();
    let completed = state(&handle).await.goal.unwrap();
    assert_eq!(
        completed.completed_by,
        Some(rsi_agent_goal::GoalCompleter::Participant)
    );
    assert_eq!(completed.phase, GoalPhase::Completed);
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    daemon.shutdown().await;
    provider.abort();
}

async fn report_then_broken_stream(Json(request): Json<serde_json::Value>) -> Response {
    if request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool")
    {
        return Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from("data: {invalid-json}\n\n"))
            .unwrap();
    }
    reporting_chat(Json(request)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_source_turn_overrides_model_completion_claim() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let provider = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(report_then_broken_stream)),
        )
        .await
        .unwrap();
    });
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "goal-failed-report").await;
    start(&handle, 3).await;
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.phase, GoalPhase::Blocked);
    assert_eq!(goal.allocated_rounds, 1);
    assert!(goal.report.is_some());
    assert!(matches!(
        goal.reservation.unwrap().settlement,
        Some(rsi_agent_goal::RoundSettlement::Turn {
            outcome: rsi_agent_goal::RoundOutcome::Failed,
            ..
        })
    ));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn human_turn_defers_first_goal_allocation_without_disarming() {
    let (fixture, gate, provider) = gated().await;
    let running = fixture.boot().await;
    let handle = create(&running, &fixture, "human-before-goal").await;
    let human = tokio::spawn({
        let handle = handle.clone();
        async move { run_message_to_terminal(&handle, "human-first").await }
    });
    entered(&gate).await;
    start(&handle, 1).await;
    let mut updates = handle.observe_goal().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let live = updates.next().await.unwrap().unwrap();
            if live.stage == GoalDriverStage::Waiting {
                assert!(live.armed);
                break;
            }
        }
    })
    .await
    .unwrap();
    let goal = state(&handle).await.goal.unwrap();
    assert_eq!(goal.allocated_rounds, 0);
    assert!(goal.reservation.is_none());
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    gate.release.notify_one();
    human.await.unwrap();
    entered(&gate).await;
    assert_eq!(state(&handle).await.goal.unwrap().allocated_rounds, 1);
    gate.release.notify_one();
    assert_eq!(stopped(&handle).await.stage, GoalDriverStage::Disarmed);
    assert_eq!(gate.requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    drop((updates, handle));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

async fn prepare_same_draft_twice(
    handle: &Arc<dyn SessionHandle>,
) -> rsi_agent_session_protocol::CommandRevision {
    use rsi_agent_session_protocol::CommandRevision;
    let CommandRevision::Draft { revision: draft } = handle.commands().await.unwrap().revision()
    else {
        panic!("new session must still be a draft");
    };
    assert!(matches!(
        handle.prepare_application_commands(Some(draft + 1)).await,
        Err(
            rsi_session_protocol::SessionError::CommandRevisionConflict {
                actual: CommandRevision::Draft { .. },
                ..
            }
        )
    ));
    let (first, second) = tokio::join!(
        handle.prepare_application_commands(Some(draft)),
        handle.prepare_application_commands(Some(draft))
    );
    let (revision, duplicate) = match (first, second) {
        (Ok(revision), Err(error)) | (Err(error), Ok(revision)) => (revision, error),
        result => panic!("one caller must publish the observed draft: {result:?}"),
    };
    assert!(matches!(
        duplicate,
        rsi_session_protocol::SessionError::CommandRevisionConflict {
            actual: CommandRevision::Durable { .. },
            ..
        }
    ));
    assert_eq!(
        revision,
        handle.prepare_application_commands(None).await.unwrap()
    );
    assert_eq!(revision, CommandRevision::Durable { control_seq: 1 });
    revision
}

async fn assert_unauthorized_goal_edits(
    running: &RunningRsi,
    handle: &Arc<dyn SessionHandle>,
    caller: &rsi_api_protocol::CallOrigin,
    target: &serde_json::Value,
) {
    for (operation, input) in [
        (
            rsi_session_api::Operation::GoalControl,
            serde_json::json!({
                "request_id":"viewer-stop", "expected_revision":{"kind":"durable","control_seq":1},
                "action":{"action":"cancel","id":"test-goal"}
            }),
        ),
        (
            rsi_session_api::Operation::GoalControl,
            serde_json::json!({
                "request_id":"viewer-complete", "expected_revision":{"kind":"durable","control_seq":1},
                "action":{"action":"complete","id":"test-goal","source":{"kind":"owner"}}
            }),
        ),
        (
            rsi_session_api::Operation::CancelWorkflow,
            serde_json::json!("viewer-run"),
        ),
    ] {
        assert!(matches!(
            session_wire(running, caller.clone(), operation, target, input).await,
            Err(rsi_api_protocol::ApiError::Unauthorized)
        ));
    }
    assert!(matches!(
        session_wire(running, rsi_api_protocol::CallOrigin::Local, rsi_session_api::Operation::GoalControl,
            target, serde_json::json!({
                "request_id":"unattributed", "expected_revision":handle.commands().await.unwrap().revision(),
                "action":{"action":"complete","id":"test-goal","source":{"kind":"plugin","name":"some-package"}}
            })).await,
        Err(rsi_api_protocol::ApiError::Unauthorized)
    ));
    assert!(handle.goal_status().await.unwrap().armed);
    assert!(
        handle
            .command_status(&DomainRequestId::new("viewer-stop").unwrap())
            .await
            .unwrap()
            .is_none()
    );
}
