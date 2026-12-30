use super::*;
use rsi_agent_session_protocol::{EvidencePart, EvidenceSection, RequestEvidence};
use rsi_session_protocol::{EvidencePageContent, EvidenceRead};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "Keep the provider failure, durable evidence and cold restart assertions in one lifecycle test."
)]
async fn malformed_provider_terminal_preserves_failed_attempt_after_cold_restart() {
    use rsi_ai_protocol::{ContentDelta, ErrorKind, LanguageEvent};
    for (label, delta, finish) in [
        (
            "text",
            serde_json::json!({"content":"accepted prefix"}),
            "tool_calls",
        ),
        (
            "tool",
            serde_json::json!({"tool_calls":[{"index":0,"id":"never-run","type":"function","function":{"name":"pwsh","arguments":"{}"}}]}),
            "stop",
        ),
        ("empty", serde_json::json!({}), "stop"),
    ] {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let wire = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]}),
            serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}],"usage":{"prompt_tokens":12,"completion_tokens":3,"total_tokens":15}})
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |_: Bytes| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let wire = wire.clone();
                async move {
                    Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(Body::from(wire))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let running = RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile)
            .await
            .unwrap();
        let id = SessionId::new(format!("invalid-terminal-{label}")).unwrap();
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
                session_id: id.clone(),
                agent_preset_id: None,
            })
            .await
            .unwrap();
        run_message_to_terminal(&handle, "malformed-terminal").await;
        let before = handle.history_before(None, 128).await.unwrap().facts;
        assert!(running.shutdown().await.is_clean());
        drop(handle);
        let reopened = RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile)
            .await
            .unwrap();
        let handle = reopened
            .session_service()
            .unwrap()
            .attach(&id)
            .await
            .unwrap();
        let after = handle.history_before(None, 128).await.unwrap().facts;
        assert_eq!(after, before);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            !after
                .iter()
                .any(|fact| matches!(fact.body(), SessionFactBody::ToolIntent { .. }))
        );
        let attempts: Vec<_> = after
            .iter()
            .filter_map(|fact| {
                if let SessionFactBody::ModelAttemptSettled { attempt, .. } = fact.body() {
                    Some(attempt)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(attempts.len(), 1);
        let page = handle.conversation_history_before(None, 128).await.unwrap();
        let [row] = page.model_requests.as_slice() else {
            panic!("one language attempt")
        };
        assert_eq!(row.failure.as_ref().unwrap().kind, ErrorKind::Protocol);
        assert_eq!(row.elapsed_ms, Some(attempts[0].elapsed_ms()));
        assert_eq!(row.first_output_ms, attempts[0].first_output_ms());
        assert_eq!(row.tokens, attempts[0].usage());
        let events: Vec<_> = attempts[0].events().map(|event| event.unwrap().1).collect();
        assert!(
            matches!(events.last(), Some(LanguageEvent::Failed {error, ..}) if error.kind() == ErrorKind::Protocol)
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, LanguageEvent::Usage { .. }))
        );
        if label == "text" {
            assert!(events.iter().any(|event| matches!(event, LanguageEvent::ContentDelta {delta: ContentDelta::Text(text), ..} if text == "accepted prefix")));
        }
        assert!(reopened.shutdown().await.is_clean());
        server.abort();
        let _ = server.await;
    }
}

async fn section(
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    seq: u64,
    section: EvidenceSection,
) -> String {
    let mut offset = 0;
    let mut text = String::new();
    loop {
        let request = EvidenceRead {
            tool_summary: false,
            intent_seq: seq,
            section,
            offset,
            maximum_bytes: 8192,
        };
        let page = handle.evidence(request.clone()).await.unwrap();
        page.validate(&request).unwrap();
        let EvidencePageContent::Available {
            start,
            text: part,
            next_offset,
            ..
        } = page.content
        else {
            panic!("actual request evidence missing")
        };
        assert_eq!(start, offset);
        text.push_str(&part);
        let Some(next) = next_offset else { break };
        offset = next;
        assert!(text.len() < 16 * 1024 * 1024);
    }
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // One actual request is checked through paging, deduplication and cold restart.
async fn evidence_matches_actual_request_reuses_original_sections_and_survives_restart() {
    let requests = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let captured = requests.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            captured.lock().unwrap().push(body);
            async { chat() }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let running = RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile)
        .await
        .unwrap();
    let session_id = SessionId::new("request-evidence").unwrap();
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
            session_id: session_id.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    run_message_to_terminal(&handle, "first-request").await;
    run_message_to_terminal(&handle, "second-request").await;
    let facts = handle.history_before(None, 128).await.unwrap();
    let intents = facts
        .facts
        .iter()
        .filter(|fact| matches!(fact.body(), SessionFactBody::ModelIntent { .. }))
        .collect::<Vec<_>>();
    assert_eq!(intents.len(), 2);
    assert_eq!(requests.lock().unwrap().len(), 2);
    let original_seq = intents[0].seq();
    let second_seq = intents[1].seq();
    let page = handle.conversation_history_before(None, 128).await.unwrap();
    assert_eq!(page.model_requests.len(), 2);
    for (row, intent) in page.model_requests.iter().zip(intents.iter()) {
        let SessionFactBody::ModelIntent {
            effect_id,
            snapshot,
            ..
        } = intent.body()
        else {
            unreachable!()
        };
        assert_eq!(row.intent_seq, Some(intent.seq()));
        assert_eq!(&row.effect_id, effect_id);
        assert_eq!(row.timestamp_ms, intent.timestamp_ms());
        assert_eq!(row.model.as_ref(), Some(&snapshot.model));
        assert_eq!(row.deployment_id.as_ref(), Some(&snapshot.deployment_id));
        assert!(row.started_seq.unwrap() < row.settled_seq.unwrap());
        assert!(row.failure.is_none() && row.unavailable.is_none());
    }
    assert!(
        !serde_json::to_string(&page.model_requests)
            .unwrap()
            .contains("todo_write")
    );
    let SessionFactBody::ModelIntent { evidence, .. } = intents[1].body() else {
        unreachable!()
    };
    let SessionFactBody::ModelIntent {
        evidence: original, ..
    } = intents[0].body()
    else {
        unreachable!()
    };
    for (kind, part) in evidence.parts() {
        let first = original.part(kind).unwrap();
        if part.sha256() == first.sha256() {
            assert!(matches!(part,EvidencePart::Reference {seq,..} if *seq == original_seq));
        } else {
            assert!(matches!(part, EvidencePart::Inline(_)));
            if let (EvidencePart::Inline(a), EvidencePart::Inline(b)) = (first, part) {
                let (a, b) = (a.text(), b.text());
                let prefix = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
                eprintln!(
                    "changed {kind:?}: {:?} -> {:?}",
                    a.chars().skip(prefix).take(160).collect::<String>(),
                    b.chars().skip(prefix).take(160).collect::<String>()
                );
            }
        }
    }
    assert!(
        matches!(evidence.part(EvidenceSection::Tools),Some(EvidencePart::Reference {seq,..}) if *seq == original_seq)
    );
    let system = section(&handle, second_seq, EvidenceSection::System).await;
    let decoded: Vec<rsi_ai_protocol::Message> = serde_json::from_str(&system).unwrap();
    let actual = requests.lock().unwrap()[1].clone();
    let actual_system = actual["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| matches!(message["role"].as_str(), Some("system" | "developer")))
        .map(|message| {
            message["content"].as_str().map_or_else(
                || {
                    message["content"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|part| part["text"].as_str().unwrap())
                        .collect::<String>()
                },
                str::to_owned,
            )
        })
        .collect::<Vec<_>>();
    let captured_system = decoded
        .iter()
        .map(|message| {
            message
                .content()
                .iter()
                .map(|content| match content {
                    rsi_ai_protocol::MessageContent::Text { text } => text.as_str(),
                    _ => panic!("system should contain only text"),
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    assert_eq!(captured_system, actual_system);
    let tools = section(&handle, second_seq, EvidenceSection::Tools).await;
    assert!(tools.contains("todo_write"));
    assert!(tools.contains("directory_list"));
    let summary_request = EvidenceRead {
        intent_seq: second_seq,
        section: EvidenceSection::Tools,
        tool_summary: true,
        offset: 0,
        maximum_bytes: 4096,
    };
    let expected_summary = handle
        .evidence(summary_request.clone())
        .await
        .unwrap()
        .tool_summary_text()
        .unwrap();
    assert!(expected_summary.contains("run_code"));
    assert!(
        !expected_summary.contains("directory_list"),
        "only top-level tools are in the summary"
    );
    assert!(expected_summary.contains(&format!(
        "Compared with request {original_seq}: same tool definitions and choice."
    )));
    let config = section(&handle, second_seq, EvidenceSection::Configuration).await;
    assert!(!config.contains(KEY));
    assert!(!system.contains("inspect workspace context"));
    let RequestEvidence::Available { manifest, .. } = evidence else {
        unreachable!()
    };
    assert!(!manifest.is_empty());
    assert!(
        handle
            .evidence(EvidenceRead {
                tool_summary: false,
                intent_seq: 0,
                section: EvidenceSection::System,
                offset: 0,
                maximum_bytes: 8192
            })
            .await
            .is_err()
    );
    assert!(running.shutdown().await.is_clean());
    drop(handle);
    let running = RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile)
        .await
        .unwrap();
    let handle = running
        .session_service()
        .unwrap()
        .attach(&session_id)
        .await
        .unwrap();
    assert_eq!(
        section(&handle, second_seq, EvidenceSection::System).await,
        system
    );
    run_message_to_terminal(&handle, "after-restart").await;
    let facts = handle.history_before(None, 128).await.unwrap();
    let last = facts
        .facts
        .iter()
        .rev()
        .find(|fact| matches!(fact.body(), SessionFactBody::ModelIntent { .. }))
        .unwrap();
    let SessionFactBody::ModelIntent { evidence, .. } = last.body() else {
        unreachable!()
    };
    // A cold executor may resume from a checkpoint past the original metadata.
    // The durable section must stay byte-identical whether stored inline or reused.
    assert_eq!(
        section(&handle, last.seq(), EvidenceSection::Tools).await,
        tools
    );
    if let Some(EvidencePart::Reference { seq, .. }) = evidence.part(EvidenceSection::Tools) {
        assert_eq!(*seq, original_seq);
    }
    assert_eq!(requests.lock().unwrap().len(), 3);
    assert_eq!(
        handle
            .evidence(summary_request)
            .await
            .unwrap()
            .tool_summary_text()
            .unwrap(),
        expected_summary
    );
    assert!(running.shutdown().await.is_clean());
    server.abort();
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_evidence_above_former_turn_budget_is_retained_and_dispatches_once() {
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_: Bytes| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { chat() }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let running = RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile)
        .await
        .unwrap();
    let settings = running.settings_access().unwrap();
    let current = settings.read("rsi.agent").await.unwrap();
    let mut value = (*current.value).clone();
    value["system_prompt"] = serde_json::json!("fixture ".repeat(4096));
    settings
        .replace("rsi.agent", &current.version(), value)
        .await
        .unwrap();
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
            session_id: SessionId::new("evidence-fallback").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    run_message_to_terminal(&handle, "optional-evidence").await;
    let facts = handle.history_before(None, 128).await.unwrap();
    let intents = facts
        .facts
        .iter()
        .filter(|fact| matches!(fact.body(), SessionFactBody::ModelIntent { .. }))
        .collect::<Vec<_>>();
    assert_eq!(intents.len(), 1);
    assert!(matches!(
        intents[0].body(),
        SessionFactBody::ModelIntent {
            evidence: RequestEvidence::Available { .. },
            ..
        }
    ));
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(facts.facts.iter().any(|fact| matches!(
        fact.body(),
        SessionFactBody::TurnTerminal {
            outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
            ..
        }
    )));
    let response = handle
        .evidence(EvidenceRead {
            tool_summary: false,
            intent_seq: intents[0].seq(),
            section: EvidenceSection::System,
            offset: 0,
            maximum_bytes: 8192,
        })
        .await
        .unwrap();
    assert!(matches!(
        response.content,
        EvidencePageContent::Available { total_bytes, .. } if total_bytes > 16_384
    ));
    assert!(running.shutdown().await.is_clean());
    server.abort();
    let _ = server.await;
}
