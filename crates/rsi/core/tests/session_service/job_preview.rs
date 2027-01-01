use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // Actual HTTP, approval and Unix Session API share one gated Bash invocation.
async fn remote_job_preview_follows_actual_tool_origin_and_leaves_the_durable_result_intact() {
    let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let command = format!(
        "exec 3<>/dev/tcp/127.0.0.1/{}; printf 'preview-before-exit'; printf ready >&3; IFS= read -r -u 3; printf -- '-completed'; printf warning >&2",
        gate.local_addr().unwrap().port()
    );
    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let app=Router::new().route("/v1/chat/completions",post(move |_: Bytes| {
        let index=requests.fetch_add(1,Ordering::SeqCst);let command=command.clone();
        async move {
            let delta=if index==0 {serde_json::json!({"choices":[{"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"bash-preview","type":"function","function":{"name":"bash","arguments":serde_json::to_string(&serde_json::json!({"command":command,"foreground_wait_ms":15000})).unwrap()}}]},"finish_reason":null}]})}
                else {serde_json::json!({"choices":[{"delta":{"role":"assistant","content":"done"},"finish_reason":null}]})};
            let finish=serde_json::json!({"choices":[{"delta":{},"finish_reason":if index==0 {"tool_calls"} else {"stop"}}],"usage":{"prompt_tokens":5,"completion_tokens":2}});
            Response::builder().status(200).header("content-type","text/event-stream").body(Body::from(format!("data: {delta}\n\ndata: {finish}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!(
        "http://localhost:{}",
        listener.local_addr().unwrap().port()
    ));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let daemon = DaemonFixture::new(&fixture).await;
    let handle = job_session(&daemon, &fixture, "native-job-preview").await;
    let task_handle = handle.clone();
    let task = tokio::spawn(async move {
        run_message_to_terminal(&task_handle, "run-preview").await;
    });
    let approval = approve_job(&handle).await;
    assert_eq!(approval["foreground_wait_ms"], 15_000);
    assert_eq!(
        approval.get("hard_execution_limit_ms"),
        Some(&serde_json::Value::Null)
    );
    let (mut socket, _) = tokio::time::timeout(std::time::Duration::from_secs(10), gate.accept())
        .await
        .unwrap()
        .unwrap();
    let mut ready = [0; 5];
    socket.read_exact(&mut ready).await.unwrap();
    assert_eq!(&ready, b"ready");
    let turn = handle.inspect().await.unwrap().active_turn_id.unwrap();
    // Child readiness is not the Jobs publication receipt (rsi-jobs core contract).
    // The local provider tests that ordering with a gated start callback.
    let status = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut ticks = tokio::time::interval(std::time::Duration::from_millis(20));
        loop {
            ticks.tick().await;
            let status = handle
                .read_jobs(rsi_agent_turn_protocol::TurnJobsRequest {
                    turn_id: turn.clone(),
                    generation: None,
                    after: None,
                    limit: 32,
                })
                .await
                .unwrap();
            if !status.page().jobs.is_empty() {
                break status;
            }
        }
    })
    .await
    .unwrap();
    let job = &status.page().jobs[0];
    assert!(!job.reported);
    let history = handle.conversation_history_before(None, 128).await.unwrap();
    let [active] = history.unmatched_tool_intents.as_slice() else {
        panic!("one pending tool")
    };
    assert!(
        active.started,
        "reopening a running tool preserves its execution phase"
    );
    assert_eq!(active.turn_id, turn);
    assert_eq!(Some(active.effect_id.as_str()), job.origin.as_deref());
    let mut roster = handle.observe_background_jobs().await.unwrap();
    assert!(roster.next().await.unwrap().unwrap().is_empty());
    let request = rsi_agent_turn_protocol::JobPreviewRequest {
        turn_id: turn,
        generation: status.page().generation,
        job_id: job.id.clone(),
        effect_id: rsi_agent_session_protocol::EffectId::new(job.origin.clone().unwrap()).unwrap(),
        stdout_bytes: 1024,
        stderr_bytes: 1024,
    };
    let mut live = handle
        .observe_job_output(rsi_session_protocol::JobOutputTarget::Foreground {
            turn_id: request.turn_id.clone(),
            effect_id: request.effect_id.clone(),
        })
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut output = Vec::new();
        while let Some(sample) = live.next().await {
            let sample = sample.unwrap();
            assert_eq!(sample.stdout_keep, output.len());
            output.extend(sample.append.stdout.bytes);
            if output == b"preview-before-exit" {
                return;
            }
        }
        panic!("foreground output was not observed");
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(150), live.next())
            .await
            .is_err()
    );
    drop(live);
    let mut ticks = tokio::time::interval(std::time::Duration::from_millis(260));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            ticks.tick().await;
            let page = handle.peek_job(request.clone()).await.unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() < 64 * 1024);
            if page.preview.unwrap().stdout.bytes == b"preview-before-exit" {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(!task.is_finished());
    assert!(matches!(
        handle.peek_job(request.clone()).await,
        Err(rsi_session_protocol::SessionError::Api(
            rsi_api_protocol::ApiError::Capacity
        ))
    ));
    socket.write_all(b"continue\n").await.unwrap();
    task.await.unwrap();
    let history = handle.history_before(None, 128).await.unwrap();
    let result = history
        .facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ToolResult {
                effect_id, result, ..
            } if effect_id == &request.effect_id => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        result.value["stdout"]["text"],
        "preview-before-exit-completed"
    );
    assert_eq!(result.value["stderr"]["text"], "warning");
    assert!(
        handle
            .observe_background_jobs()
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .is_empty()
    );
    let outcome = history.facts.iter().find_map(|fact| match fact.body() {
        SessionFactBody::TurnTerminal { outcome, .. } => Some(outcome),
        _ => None,
    });
    assert_eq!(
        outcome,
        Some(&rsi_agent_session_protocol::TurnOutcome::Completed),
        "provider requests: {}",
        count.load(Ordering::SeqCst)
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let local = daemon
        .running
        .session_service()
        .unwrap()
        .attach(handle.header().await.unwrap().session_id())
        .await
        .unwrap();
    assert!(matches!(
        local.peek_job(request).await,
        Err(rsi_session_protocol::SessionError::NotFound(_))
    ));
    daemon.shutdown().await;
    server.abort();
    let _ = server.await;
}

async fn job_session(
    daemon: &DaemonFixture,
    fixture: &Fixture,
    id: &str,
) -> Arc<dyn rsi_session_protocol::SessionHandle> {
    let settings = daemon.running.settings_access().unwrap();
    let current = settings.read("rsi.agent").await.unwrap();
    let mut value = (*current.value).clone();
    value["sandbox"] = serde_json::json!("danger-full-access");
    value["require_approval"] = serde_json::json!(true);
    settings
        .replace("rsi.agent", &current.version(), value)
        .await
        .unwrap();
    daemon
        .connection
        .session_service()
        .create(CreateSession {
            fork: None,
            workspace_id: daemon
                .connection
                .workspace_registry()
                .get_or_create(&fixture.workspace)
                .await
                .unwrap()
                .id,
            session_id: SessionId::new(id).unwrap(),
            agent_preset_id: Some(direct_tools()),
        })
        .await
        .unwrap()
}

async fn approve_job(handle: &Arc<dyn rsi_session_protocol::SessionHandle>) -> serde_json::Value {
    let mut interactions = handle.observe_interactions().await.unwrap();
    let approval = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let snapshot = interactions.next().await.unwrap().unwrap();
            if let Some(approval) = snapshot.approvals().first() {
                break approval.request.clone();
            }
        }
    })
    .await;
    let Ok(approval) = approval else {
        let history = handle.history_before(None, 128).await.unwrap();
        let outcome = history.facts.iter().find_map(|fact| match fact.body() {
            SessionFactBody::TurnTerminal { outcome, .. } => Some(outcome),
            _ => None,
        });
        panic!("Expected a shell approval in the isolated fixture; terminal outcome {outcome:?}");
    };
    assert!(
        handle
            .answer_approval(
                &SessionId::new(approval.subject().session_id()).unwrap(),
                approval.id(),
                rsi_approval_protocol::ApprovalDecision::AllowOnce
            )
            .await
            .unwrap()
    );
    approval.review().unwrap().arguments.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_background_bash_survives_turn_and_wakes_its_session_once() {
    background_round_trip(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deadline_promotes_the_same_live_process_and_wakes_its_session_once() {
    background_round_trip(false).await;
}

async fn background_round_trip(explicit: bool) {
    let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = background_chat(
        gate.local_addr().unwrap().port(),
        explicit,
        requests.clone(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!(
        "http://localhost:{}",
        listener.local_addr().unwrap().port()
    ));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let daemon = DaemonFixture::new(&fixture).await;
    let handle = job_session(&daemon, &fixture, "background-session").await;
    let mut child = launch_background_bash(&handle, gate, explicit).await;
    assert_eq!(requests.lock().unwrap().len(), 2);
    let mut roster = handle.observe_background_jobs().await.unwrap();
    let mut rows = roster.next().await.unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    let row = rows.pop().unwrap();
    assert_eq!(row.status, rsi_jobs::JobStatus::Running);
    assert_eq!(row.description.as_deref(), Some("Track gated shell"));
    let identity = rsi_session_protocol::BackgroundJobId {
        id: row.id,
        origin: rsi_agent_session_protocol::EffectId::new(row.origin.unwrap()).unwrap(),
    };
    let mut reopened = follow_background_progress(handle.as_ref(), &identity, &mut child).await;
    assert_job_control_access(&daemon.running, &handle, &identity).await;
    drop(roster);
    let before = handle.history_before(None, 128).await.unwrap();
    assert_eq!(terminals(&before.facts), 1);
    let receipt = before
        .facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ToolResult { result, .. } => Some(&result.value),
            _ => None,
        })
        .unwrap();
    assert_eq!(receipt["job_id"], identity.id);
    assert_eq!(
        receipt["status"],
        if explicit { "running" } else { "promoted" }
    );
    let cursor = ObservationCursor {
        control_seq: before.durable_control_seq,
        fact_seq: before.durable_seq,
    };
    drop(before);
    child.write_all(b"finish\n").await.unwrap();
    let mut stdout = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let frame = reopened.next().await.unwrap().unwrap();
            assert_eq!(frame.stdout_keep, stdout.len());
            stdout.extend(frame.append.stdout.bytes);
            assert_eq!(frame.stderr_keep, b"progress".len());
            assert!(frame.append.stderr.bytes.is_empty());
            if frame.append.status.is_terminal() {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(stdout, b"fixture complete");
    assert!(reopened.next().await.is_none());
    assert_completion_wake(&handle, &requests, identity.origin.as_str(), cursor).await;
    daemon.shutdown().await;
    server.abort();
    let _ = server.await;
}

async fn follow_background_progress(
    handle: &dyn rsi_session_protocol::SessionHandle,
    identity: &rsi_session_protocol::BackgroundJobId,
    child: &mut tokio::net::TcpStream,
) -> rsi_session_protocol::JobOutputStream {
    let mut output = handle
        .observe_job_output(rsi_session_protocol::JobOutputTarget::Background(
            identity.clone(),
        ))
        .await
        .unwrap();
    let start = output.next().await.unwrap().unwrap();
    assert_eq!(start.append.status, rsi_jobs::JobStatus::Running);
    assert!(start.append.stderr.bytes.is_empty());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), output.next())
            .await
            .is_err()
    );
    child.write_all(b"progress\n").await.unwrap();
    let progress = tokio::time::timeout(std::time::Duration::from_secs(5), output.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(progress.append.stderr.bytes, b"progress");
    drop(output);
    let mut reopened = handle
        .observe_job_output(rsi_session_protocol::JobOutputTarget::Background(
            identity.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(reopened.next().await.unwrap().unwrap(), progress);
    reopened
}

fn background_chat(
    port: u16,
    explicit: bool,
    recorded: Arc<Mutex<Vec<serde_json::Value>>>,
) -> Router {
    let command = format!(
        "exec 3<>/dev/tcp/127.0.0.1/{port}; printf ready >&3; IFS= read -r -u 3; printf 'progress' >&2; IFS= read -r -u 3; printf 'fixture complete'"
    );
    let mut arguments = serde_json::json!({
        "command":command,
        "description":"Track gated shell",
        "hard_execution_limit_ms":30_000,
    });
    if explicit {
        arguments["run_in_background"] = true.into();
    } else {
        arguments["foreground_wait_ms"] = 25.into();
    }
    Router::new().route("/v1/chat/completions", post(move |Json(body): Json<serde_json::Value>| {
        let mut recorded = recorded.lock().unwrap();
        let index = recorded.len();
        recorded.push(body);
        let (delta, reason) = match index {
            0 => (serde_json::json!({"tool_calls":[{"index":0,"id":"bash-background","type":"function","function":{
                "name":"bash","arguments":arguments.to_string()
            }}]}), "tool_calls"),
            1 => (serde_json::json!({"content":"Job started."}), "stop"),
            _ => (serde_json::json!({"content":"Completion received."}), "stop"),
        };
        async move {
            let data = serde_json::json!({"choices":[{"delta":delta,"finish_reason":null}]});
            let finish = serde_json::json!({"choices":[{"delta":{},"finish_reason":reason}],"usage":{"prompt_tokens":5,"completion_tokens":2}});
            Response::builder().status(200).header("content-type","text/event-stream").body(Body::from(format!("data: {data}\n\ndata: {finish}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }))
}

async fn launch_background_bash(
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    gate: tokio::net::TcpListener,
    explicit: bool,
) -> tokio::net::TcpStream {
    let sender = handle.clone();
    let launching =
        tokio::spawn(async move { run_message_to_terminal(&sender, "start-background").await });
    let approval = approve_job(handle).await;
    assert_eq!(approval["description"], "Track gated shell");
    assert_eq!(
        approval["foreground_wait_ms"],
        if explicit { 0 } else { 25 }
    );
    assert_eq!(approval["hard_execution_limit_ms"], 30_000);
    let (mut child, _) = tokio::time::timeout(std::time::Duration::from_secs(10), gate.accept())
        .await
        .unwrap()
        .unwrap();
    let mut ready = [0; 5];
    child.read_exact(&mut ready).await.unwrap();
    assert_eq!(&ready, b"ready");
    launching.await.unwrap();
    child
}

async fn assert_job_control_access(
    running: &RunningRsi,
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    identity: &rsi_session_protocol::BackgroundJobId,
) {
    use rsi_session_api::Operation::{IsHostOwner, JobKill};
    let header = handle.header().await.unwrap();
    let target = serde_json::json!(header.session_id());
    let admin = running.device_administration().unwrap();
    let auth = running.device_authentication().unwrap();
    let paired = admin.register("Jobs viewer").await.unwrap();
    let viewer = rsi_api_protocol::CallOrigin::Device(auth.authenticate(&paired.token).unwrap());
    let owner = admin
        .rotate_managed("local-web", "Web owner")
        .await
        .unwrap();
    let owner = rsi_api_protocol::CallOrigin::Device(auth.authenticate(&owner.token).unwrap());
    for (origin, allowed) in [(viewer.clone(), false), (owner, true)] {
        let reply = session_wire(
            running,
            origin,
            IsHostOwner,
            &target,
            serde_json::Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(reply["body"], allowed);
    }
    for cancel in [
        rsi_agent_turn_protocol::CancelTarget::Inbox,
        rsi_agent_turn_protocol::CancelTarget::Session { keep_inbox: true },
        rsi_agent_turn_protocol::CancelTarget::Turn(
            rsi_agent_session_protocol::TurnId::new("test-turn").unwrap(),
        ),
        rsi_agent_turn_protocol::CancelTarget::Message(
            rsi_agent_session_protocol::MessageId::new("test-message").unwrap(),
        ),
    ] {
        assert!(matches!(
            session_wire(
                running,
                viewer.clone(),
                rsi_session_api::Operation::Cancel,
                &target,
                serde_json::json!({"target":cancel})
            )
            .await,
            Err(rsi_api_protocol::ApiError::Unauthorized)
        ));
    }
    assert!(matches!(
        session_wire(
            running,
            viewer,
            JobKill,
            &target,
            serde_json::json!(identity)
        )
        .await,
        Err(rsi_api_protocol::ApiError::Unauthorized)
    ));
}

fn terminals(facts: &[rsi_agent_session_protocol::SessionFact]) -> usize {
    facts
        .iter()
        .filter(|fact| {
            matches!(
                fact.body(),
                SessionFactBody::TurnTerminal {
                    outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                    ..
                }
            )
        })
        .count()
}

async fn assert_completion_wake(
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    requests: &Mutex<Vec<serde_json::Value>>,
    origin: &str,
    cursor: ObservationCursor,
) {
    tokio::time::timeout(std::time::Duration::from_secs(12), async {
        let mut events = handle.observe(cursor).await.unwrap();
        let mut announced = false;
        loop {
            let SessionObservation::Fact { fact, .. } = events.next().await.unwrap().unwrap()
            else {
                continue;
            };
            match fact.body() {
                SessionFactBody::InputMessageClaimed {
                    source:
                        rsi_agent_session_protocol::InputMessageSource::Application {
                            message_id,
                            attribution: Some(source),
                            ..
                        },
                    ..
                } => {
                    assert!(!announced, "duplicate job notification");
                    assert_eq!(message_id.as_str(), origin);
                    assert_eq!(source.id, origin);
                    announced = true;
                }
                SessionFactBody::TurnTerminal { outcome, .. } => {
                    assert!(announced);
                    assert_eq!(*outcome, rsi_agent_session_protocol::TurnOutcome::Completed);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        terminals(&handle.history_before(None, 128).await.unwrap().facts),
        2
    );
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    assert!(
        recorded[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|msg| msg["role"] == "user"
                && msg["content"].to_string().contains("fixture complete")
                && msg["content"].to_string().contains("Background job"))
    );
}
