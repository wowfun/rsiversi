//! Exercises the standard Layer, real Session Store and loopback language protocol together.
use super::*;
use rsi_agent_session_protocol::{
    AgentControlRecordBody, AgentPresetId, ApprovalPromptPolicy, DomainMutationSource,
    DomainRequestId, SessionPermission, TurnOutcome,
    auto_review::{Decision, EXHAUSTED, Head, MAX_CHECKPOINT, MAX_SEGMENTS},
};
use rsi_agent_store_protocol::{MAXIMUM_STORE_CONTROL_PAGE_BYTES, SessionStore};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Provider {
    reviews: AtomicUsize,
    summaries: AtomicUsize,
    next_read: AtomicUsize,
}

fn reply(text: &str) -> Response {
    let answer =
        json!({"choices":[{"delta":{"role":"assistant","content":text},"finish_reason":null}]});
    let finish = json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}});
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(format!(
            "data: {answer}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
        )))
        .unwrap()
}

async fn reviewed_read(State(state): State<Arc<Provider>>, Json(req): Json<Value>) -> Response {
    let messages = req["messages"].as_array().unwrap();
    let system = messages[0]["content"].to_string();
    if system.contains("Preserve instructions for a permission reviewer") {
        let number = state.summaries.fetch_add(1, Ordering::Relaxed) + 1;
        let evidence = serde_json::to_string(messages).unwrap();
        assert!(evidence.contains("Read only probe"));
        assert!(!evidence.contains("private fixture bytes"));
        if number > 1 {
            assert!(messages.len() > 2, "re-summarized unchanged instructions");
            assert!(
                evidence.contains(&format!("reviewer summary {}", number - 1)),
                "missing previous summary before {number}: {}",
                &evidence[..evidence.len().min(700)]
            )
        }
        println!(
            "summary {number} from {} trusted messages",
            messages.len() - 1
        );
        return reply(&format!(
            "<user-instructions>Read only probe. reviewer summary {number}</user-instructions>"
        ));
    }
    if req["tools"][0]["function"]["name"] == "verdict" {
        let n = state.reviews.fetch_add(1, Ordering::Relaxed) + 1;
        let text = messages.last().unwrap()["content"].to_string();
        let index: usize = text
            .split_once("pending calls ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        return tool_response(
            &format!("response-{n}"),
            "verdict",
            &json!({"verdicts":[{
                "index":index, "risk":"low", "outcome":"allow","userApproval":"direct"
            }]}),
        );
    }
    if req["tools"]
        .as_array()
        .is_some_and(|tools| !tools.is_empty())
        && let n @ 1.. = state.next_read.swap(0, Ordering::Relaxed)
    {
        return tool_response(
            &format!("read-{n}"),
            "read",
            &json!({"file_path":"probe.txt"}),
        );
    }
    chat()
}

async fn setup() -> (Fixture, Arc<Provider>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let state = Arc::new(Provider::default());
    let app = Router::new()
        .route("/v1/chat/completions", post(reviewed_read))
        .with_state(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let path = fixture.paths.config().join("settings.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    settings["rsi.auto-review"] = json!({"enabled":true,"safe_calls":false});
    std::fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
    std::fs::write(fixture.workspace.join("probe.txt"), "private fixture bytes").unwrap();
    (fixture, state, task)
}

async fn start(
    running: &RunningRsi,
    fixture: &Fixture,
    id: &SessionId,
) -> Arc<dyn rsi_session_protocol::SessionHandle> {
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let handle = running
        .session_service()
        .unwrap()
        .create(CreateSession {
            fork: None,
            workspace_id: workspace.id,
            session_id: id.clone(),
            agent_preset_id: Some(AgentPresetId::new("standard").unwrap()),
        })
        .await
        .unwrap();
    handle.prepare_application_commands(None).await.unwrap();
    let mut auto = SessionPermission::standard("auto").unwrap();
    auto.approval = ApprovalPromptPolicy::Never;
    let select = permission::edit(
        &handle,
        SessionPermission::COMMAND,
        "choose-auto",
        json!(auto),
    )
    .await;
    handle.execute_command(select).await.unwrap();
    handle
}

async fn check_store(fixture: &Fixture, id: &SessionId, n: usize) -> Vec<String> {
    use rsi_agent_store_protocol::CasObjectRef;
    use rsi_api_protocol::{ByteAdmission, ByteBudget};
    let store =
        rsi_agent_store_sqlite::SqliteStore::open(fixture.paths.state().join("agent")).unwrap();
    let mut digests = Vec::new();
    let mut bytes = 0;
    let mut checkpoint = 0;
    let mut attempts = 0;
    let mut latest_summary = 0;
    let mut after = 0;
    let budget = ByteBudget::new(256 * 1024).unwrap();
    loop {
        let page = store
            .read_controls(id, after, 64, MAXIMUM_STORE_CONTROL_PAGE_BYTES)
            .await
            .unwrap();
        let done = page.caught_up();
        for record in page.records {
            after = record.seq();
            let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
                continue;
            };
            if !matches!(commit.source(), DomainMutationSource::AutoReview { .. }) {
                continue;
            }
            let snapshot = commit.updates()[0].snapshot();
            checkpoint = checkpoint.max(snapshot.state().encoded_len());
            let head = Head::from_snapshot(snapshot).unwrap();
            if let Some(summary) = &head.checkpoint.instructions {
                assert!(summary.through >= latest_summary);
                latest_summary = summary.through;
            } else {
                assert_eq!(
                    latest_summary, 0,
                    "lost a previously installed review summary"
                );
            }
            if head.checkpoint.in_flight_attempt.is_some() {
                attempts += 1;
            }
            if let Some(segment) = head.outcome {
                assert_eq!(segment.badge.decision, Decision::Allowed);
                let pool = budget.clone();
                let object = CasObjectRef {
                    sha256: segment.sha256,
                    byte_len: u64::from(segment.byte_len),
                };
                let data = store
                    .read_cas(&object, ByteAdmission::new(move |n| pool.reserve(n)))
                    .await
                    .unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(data.as_ref()).unwrap()["source"],
                    json!(segment.badge.source)
                );
                bytes += segment.byte_len;
                digests.push(object.sha256);
            }
            assert_eq!(head.bytes, bytes);
            assert_eq!(head.records as usize, attempts + digests.len());
            assert_eq!(head.segments as usize, digests.len());
        }
        if done {
            break;
        }
    }
    assert_eq!((attempts, digests.len()), (n, n));
    assert!(latest_summary > 0);
    assert!(checkpoint <= MAX_CHECKPOINT);
    assert!(bytes as usize <= n * 512);
    let mut badges = Vec::new();
    let mut intent = None;
    let mut cursor = 0;
    loop {
        let page = store
            .read_conversation_facts_before(
                id,
                cursor,
                53,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        if intent.is_none() {
            intent = page
                .facts
                .iter()
                .find(|fact| matches!(fact.body(), SessionFactBody::ToolIntent { .. }))
                .map(|f| f.seq());
        }
        badges.extend(page.reviews.into_iter().rev().map(|r| r.fact_anchor));
        if !page.has_more {
            break;
        }
        cursor = page.first_scanned_seq.unwrap();
    }
    // Cut directly after a Tool intent. No response fits in this one-Fact window.
    let edge = store
        .read_conversation_facts_before(
            id,
            intent.unwrap() + 1,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let edge = rsi_session_protocol::project_conversation_window(
        edge,
        true,
        rsi_session_protocol::ConversationReader::HostOwner,
    );
    assert!(edge.reviews.is_empty());
    assert_eq!(
        edge.unmatched_tool_intents[0].review,
        Some(Decision::Allowed)
    );
    assert_eq!(badges.len(), n);
    assert!(badges.windows(2).all(|p| p[0] > p[1]));
    println!(
        "cold reopen {n} turns, {attempts} attempts, {} unique ordered badges, {bytes} CAS bytes, largest head {checkpoint} bytes",
        badges.len()
    );
    digests
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "release evidence with 257 actual loopback turns and two context compactions"]
async fn reviewed_turns_compact_reopen_and_stop_at_the_segment_ceiling() {
    let (fixture, state, task) = setup().await;
    let id = SessionId::new("review-ceiling").unwrap();
    let mut running = fixture.boot().await;
    let mut handle = start(&running, &fixture, &id).await;
    let mut first = Vec::new();
    let cap = usize::from(MAX_SEGMENTS);
    for n in 1..=cap + 1 {
        // A pressure compaction may also end in a user-role message.
        // The fixture proposes one tool response per submitted Turn.
        state.next_read.store(n, Ordering::Relaxed);
        run_message_with_text_to_terminal(
            &handle,
            &format!("read-{n}"),
            &format!("Read only probe.txt for sample {n}"),
        )
        .await;
        let tail = handle.history_before(None, 12).await.unwrap();
        let outcome = tail
            .facts
            .iter()
            .rev()
            .find_map(|f| match f.body() {
                SessionFactBody::TurnTerminal { outcome, .. } => Some(outcome),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            state.reviews.load(Ordering::Relaxed),
            n.min(cap),
            "turn {n}, outcome {outcome:?}"
        );
        if n > cap {
            assert!(
                matches!(outcome,TurnOutcome::Failed{code,..} if code == EXHAUSTED),
                "{outcome:?}"
            );
            assert!(
                !tail
                    .facts
                    .iter()
                    .rev()
                    .skip(1)
                    .take_while(|f| !matches!(f.body(), SessionFactBody::TurnTerminal { .. }))
                    .any(|f| matches!(f.body(), SessionFactBody::ToolStarted { .. }))
            );
            break;
        }
        assert_eq!(outcome, &TurnOutcome::Completed);
        assert!(
            tail.facts.iter().any(
                |f| matches!(f.body(),SessionFactBody::ToolResult{result,..} if !result.is_error)
            ),
            "turn {n}: {:?}",
            tail.facts
                .iter()
                .filter_map(|f| match f.body() {
                    item @ (SessionFactBody::ToolResult { .. }
                    | SessionFactBody::ToolRejected { .. }) => Some(item),
                    _ => None,
                })
                .collect::<Vec<_>>()
        );
        if matches!(n, 64 | 144) {
            let result = handle
                .compact(DomainRequestId::new(format!("summary-{n}")).unwrap())
                .await
                .unwrap();
            assert_eq!(
                result,
                rsi_agent_turn_protocol::CompactionOutcome::Compacted
            );
        }
        if matches!(n, 100 | 200) {
            drop(handle);
            assert!(running.shutdown().await.is_clean());
            let digests = check_store(&fixture, &id, n).await;
            assert!(digests.starts_with(&first));
            first = digests;
            running = fixture.boot().await;
            handle = running
                .session_service()
                .unwrap()
                .attach(&id)
                .await
                .unwrap();
        }
    }
    assert!(state.summaries.load(Ordering::Relaxed) >= 2);
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    assert!(check_store(&fixture, &id, cap).await.starts_with(&first));
    task.abort();
}
