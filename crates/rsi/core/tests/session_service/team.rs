use super::*;
use rsi_agent_session_protocol::{
    CommandArguments, ContributionId, DomainRequestId, SessionCommandInvocation,
};
use rsi_session_protocol::{SessionHandle, TeamTaskRead};
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};
use tokio::sync::Barrier;

struct Provider {
    members: Barrier,
    root: Mutex<VecDeque<(&'static str, Value)>>,
    offered: Mutex<Vec<usize>>,
}

async fn respond(State(provider): State<Arc<Provider>>, Json(request): Json<Value>) -> Response {
    let messages = request["messages"].as_array().unwrap();
    let child = messages
        .iter()
        .any(|m| m["role"] == "user" && m["content"].to_string().contains("claim-shared-task"));
    let offered = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| {
            entry["function"]["name"]
                .as_str()
                .unwrap()
                .starts_with("team_")
        })
        .count();
    let id = {
        let mut log = provider.offered.lock().unwrap();
        log.push(offered);
        format!("team-{}", log.len())
    };
    if child {
        if messages.iter().any(|m| m["role"] == "tool") {
            return chat();
        }
        // Both started child Turns see the same revision before either claim can commit.
        tokio::time::timeout(Duration::from_secs(5), provider.members.wait())
            .await
            .unwrap();
        return tool_response(
            &id,
            "team_task_update",
            &json!({
                "task_id":1,"expected_revision":1,"action":"claim"
            }),
        );
    }
    let call = provider.root.lock().unwrap().pop_front();
    if let Some((name, args)) = call {
        tool_response(&id, name, &args)
    } else {
        chat()
    }
}

async fn board(handle: &Arc<dyn SessionHandle>) -> Value {
    let frame = handle
        .observe_projections()
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    frame
        .snapshot()
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == rsi_agent_team::VIEW)
        .unwrap()
        .view()
        .unwrap()
        .value()
        .clone()
}

async fn mode(handle: &Arc<dyn SessionHandle>, enabled: bool) -> SessionCommandInvocation {
    let commands = handle.commands().await.unwrap();
    assert!(
        !commands
            .commands()
            .iter()
            .any(|c| c.id().as_str() == "rsi.team.mutate")
    );
    SessionCommandInvocation {
        command: ContributionId::new(rsi_agent_team::MODE).unwrap(),
        request_id: DomainRequestId::new(format!("team-{enabled}")).unwrap(),
        arguments: CommandArguments::new(enabled.into()).unwrap(),
        expected_revision: commands.revision(),
    }
}

fn task(revision: u32) -> TeamTaskRead {
    TeamTaskRead {
        id: 1.try_into().unwrap(),
        revision: revision.try_into().unwrap(),
    }
}

async fn assert_race(running: &RunningRsi, handle: &Arc<dyn SessionHandle>) -> Value {
    let nodes = handle.inspect().await.unwrap().tree.descendants;
    assert_eq!(nodes.len(), 2);
    let mut winner = None;
    for child in nodes {
        let id = child.status.session_id;
        let member = running
            .session_service()
            .unwrap()
            .attach(&id)
            .await
            .unwrap();
        assert_eq!(
            member
                .team_tasks(vec![task(2)].try_into().unwrap())
                .await
                .unwrap()[0],
            None
        );
        let mut events = member.observe(ObservationCursor::default()).await.unwrap();
        let mut claimed = None;
        loop {
            let SessionObservation::Fact { fact, .. } = events.next().await.unwrap().unwrap()
            else {
                continue;
            };
            match fact.body() {
                SessionFactBody::ToolResult { result, .. } => {
                    assert_eq!(claimed.replace(!result.is_error), None);
                    if result.is_error {
                        let error = result.value["error"].as_str().unwrap();
                        assert!(
                            error.contains("TEAM_TASK_STALE_REVISION")
                                || error.contains("domain rsi.team revision conflict"),
                            "{error}"
                        );
                    } else {
                        assert_eq!(result.value["revision"], 2);
                        assert_eq!(result.value["owner"], id.as_str());
                    }
                }
                SessionFactBody::TurnTerminal { .. } => break,
                _ => {}
            }
        }
        if claimed.unwrap() {
            assert!(winner.replace(id).is_none());
        }
    }
    let state = board(handle).await;
    assert_eq!(state["tasks"][0]["status"], "in_progress", "{state}");
    assert_eq!(state["tasks"][0]["owner"], winner.unwrap().as_str());
    state
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_team_claims_have_one_owner_after_reopen_and_retries() {
    let provider = Arc::new(Provider {
        members: Barrier::new(2),
        root: Mutex::default(),
        offered: Mutex::default(),
    });
    let router = Router::new()
        .route("/v1/chat/completions", post(respond))
        .with_state(provider.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "team-lead").await;
    assert_eq!(
        board(&handle).await,
        json!({"enabled":false,"total":0,"completed":0,"tasks":[]})
    );
    run_message_to_terminal(&handle, "ordinary").await;
    assert_eq!(*provider.offered.lock().unwrap(), [0]);
    let enable = mode(&handle, true).await;
    let original = handle.execute_command(enable.clone()).await.unwrap();
    let (mut pending, claimed) = contend_for_shared_task(&provider, &running, &handle).await;
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let running = fixture.boot().await;
    let handle = running
        .session_service()
        .unwrap()
        .attach(&SessionId::new("team-lead").unwrap())
        .await
        .unwrap();
    assert_eq!(board(&handle).await, claimed);
    assert_eq!(
        handle
            .team_tasks(vec![task(1)].try_into().unwrap())
            .await
            .unwrap()[0],
        None
    );
    assert_eq!(
        handle
            .team_tasks(vec![task(2)].try_into().unwrap())
            .await
            .unwrap()[0]
            .as_deref(),
        Some("Check the integration")
    );
    assert_eq!(handle.execute_command(enable).await.unwrap(), original);
    assert_eq!(board(&handle).await, claimed);
    provider.root.lock().unwrap().extend([
        (
            "team_task_update",
            json!({"task_id":1,"expected_revision":2,"action":"reassign","owner":"team-lead"}),
        ),
        (
            "team_task_update",
            json!({"task_id":1,"expected_revision":3,"action":"release"}),
        ),
        ("team_task_list", json!({})),
    ]);
    run_message_to_terminal(&handle, "release").await;
    let history = handle.history_before(None, 128).await.unwrap();
    let latest = history
        .facts
        .iter()
        .rev()
        .find_map(|f| match f.body() {
            SessionFactBody::ToolResult { result, .. } => Some(&result.value),
            _ => None,
        })
        .unwrap();
    assert_eq!(latest["tasks"][0]["revision"], 4, "{latest}");
    assert_eq!(latest["tasks"][0]["ready"], true);
    pending["tasks"][0]["revision"] = 4.into();
    assert_eq!(board(&handle).await, pending);
    assert_eq!(
        handle
            .team_tasks(vec![task(4)].try_into().unwrap())
            .await
            .unwrap()[0]
            .as_deref(),
        Some("Check the integration")
    );
    handle
        .execute_command(mode(&handle, false).await)
        .await
        .unwrap();
    assert_eq!(
        handle
            .team_tasks(vec![task(4)].try_into().unwrap())
            .await
            .unwrap()[0],
        None
    );
    run_message_to_terminal(&handle, "ordinary-again").await;
    assert_eq!(provider.offered.lock().unwrap().last(), Some(&0));
    assert_eq!(board(&handle).await["total"], 1);
    assert!(running.shutdown().await.is_clean());
    server.abort();
    let _ = server.await;
}

async fn contend_for_shared_task(
    provider: &Provider,
    running: &RunningRsi,
    handle: &Arc<dyn SessionHandle>,
) -> (Value, Value) {
    provider.root.lock().unwrap().push_back((
        "team_task_create",
        json!({
            "subject":"Review tests","description":"Check the integration","write_scopes":["tests"]
        }),
    ));
    run_message_to_terminal(handle, "create").await;
    let pending = board(handle).await;
    assert_eq!(pending["tasks"][0]["revision"], 1);
    assert_eq!(
        handle
            .team_tasks(vec![task(1)].try_into().unwrap())
            .await
            .unwrap()[0]
            .as_deref(),
        Some("Check the integration")
    );
    assert_eq!(
        handle
            .team_tasks(
                vec![
                    TeamTaskRead {
                        id: 2.try_into().unwrap(),
                        ..task(1)
                    },
                    task(1),
                    task(2)
                ]
                .try_into()
                .unwrap()
            )
            .await
            .unwrap(),
        [None, Some("Check the integration".into()), None]
    );
    assert_eq!(pending["total"], 1, "{pending}");
    {
        let mut calls = provider.root.lock().unwrap();
        for name in ["alpha", "beta"] {
            calls.push_back((
                "subagent",
                json!({
                    "task_name":name,"message":"claim-shared-task"
                }),
            ));
        }
        // Keep the lead's control stream active during the claims.
        calls.push_back(("wait_agent", json!({"timeout_ms":1000})));
    }
    run_message_to_terminal(handle, "contend").await;
    let claimed = tokio::time::timeout(Duration::from_secs(10), assert_race(running, handle))
        .await
        .unwrap();
    assert!(
        provider.offered.lock().unwrap()[1..]
            .iter()
            .all(|n| *n == 4)
    );
    (pending, claimed)
}
