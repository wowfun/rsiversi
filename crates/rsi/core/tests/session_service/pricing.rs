use super::*;

const LONG_PROMPT: &str = "STREAM_100K_ROUND_1";

async fn priced_chat(request: Bytes) -> Response {
    use std::fmt::Write as _;

    let (fragment, chunks, input, output) =
        if std::str::from_utf8(&request).unwrap().contains(LONG_PROMPT) {
            ("x".repeat(400), 250, 32, 25_000)
        } else {
            ("done".to_owned(), 1, 5, 2)
        };
    let event = |delta| {
        let data = serde_json::json!({"choices":[{"delta":delta, "finish_reason":null}]});
        format!("data: {data}\n\n")
    };
    let mut body = event(serde_json::json!({"role":"assistant","content":fragment}));
    if chunks > 1 {
        let next = event(serde_json::json!({"content":fragment}));
        for _ in 1..chunks {
            body.push_str(&next);
        }
    }
    let end = serde_json::json!({
        "choices":[{"delta":{}, "finish_reason":"stop"}],
        "usage":{"prompt_tokens":input,"completion_tokens":output}
    });
    write!(body, "data: {end}\n\ndata: [DONE]\n\n").unwrap();
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

async fn check_long_reply_and_cost(handle: &Arc<dyn rsi_session_protocol::SessionHandle>) {
    run_message_with_text_to_terminal(handle, "streamed", LONG_PROMPT).await;
    let page = handle.history_before(None, 128).await.unwrap();
    let attempt = page
        .facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ModelAttemptSettled { attempt, .. }
                if attempt
                    .usage()
                    .is_some_and(|tokens| tokens.output_tokens() == 25_000) =>
            {
                Some(attempt)
            }
            _ => None,
        })
        .expect("settled 100k answer");
    let (answer, _) = attempt.extract_visible_text_and_reasoning();
    assert_eq!(answer.len(), 100_000);
    assert!(answer.bytes().all(|byte| byte == b'x'));
    let metrics = handle.metrics().await.unwrap();
    assert!(metrics.complete && metrics.summary.configured_cost.is_complete());
    assert_eq!(metrics.summary.reported_attempts, 2);
    assert_eq!(metrics.summary.tokens.input_tokens(), 5 + 32);
    assert_eq!(metrics.summary.tokens.output_tokens(), 2 + 25_000);
    assert_eq!(
        metrics.summary.configured_cost.totals[0].nanos,
        5_400 + 32 * 1_000 + 25_000 * 200
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // Old and new Sessions are compared across a real configuration update.
async fn configured_prices_freeze_at_creation_and_are_copied_into_actual_intents() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(priced_chat)),
        )
        .await
        .unwrap();
    });
    let running = RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile)
        .await
        .unwrap();
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap()
        .id;
    let create = |id: &str| CreateSession {
        fork: None,
        workspace_id: workspace.clone(),
        session_id: SessionId::new(id).unwrap(),
        agent_preset_id: None,
    };
    let service = running.session_service().unwrap();
    let original = service.create(create("unpriced")).await.unwrap();
    run_message_to_terminal(&original, "discover-route").await;
    let facts = original.history_before(None, 128).await.unwrap();
    let prepared = facts
        .facts
        .iter()
        .find_map(|fact| {
            if let SessionFactBody::ModelIntent {
                snapshot,
                price_quote,
                ..
            } = fact.body()
            {
                assert!(price_quote.is_none());
                Some(snapshot.clone())
            } else {
                None
            }
        })
        .unwrap();
    let settings = running.settings_access().unwrap();
    let current = settings.read("rsi.agent").await.unwrap();
    let mut value = (*current.value).clone();
    value["pricing"] = serde_json::json!([{"model":{"deployment":prepared.deployment_id,"model":prepared.model}, "endpoint_fingerprint":prepared.endpoint_fingerprint, "currency":"USD", "input_nanos":100, "output_nanos":200}]);
    settings
        .replace("rsi.agent", &current.version(), value)
        .await
        .unwrap();
    let priced = service.create(create("priced")).await.unwrap();
    run_message_to_terminal(&priced, "priced-turn").await;
    run_message_to_terminal(&original, "still-unpriced").await;
    let totals = priced.metrics().await.unwrap();
    assert!(totals.complete);
    assert!(totals.summary.configured_cost.is_complete());
    assert_eq!(totals.summary.configured_cost.totals[0].nanos, 900);
    for handle in [&original, &priced] {
        let expected = usize::from(Arc::ptr_eq(handle, &priced));
        let facts = handle.history_before(None, 128).await.unwrap();
        assert_eq!(
            facts
                .facts
                .iter()
                .filter(|fact| matches!(
                    fact.body(),
                    SessionFactBody::ModelIntent {
                        price_quote: Some(_),
                        ..
                    }
                ))
                .count(),
            expected
        );
    }
    let current = settings.read("rsi.agent").await.unwrap();
    let mut value = (*current.value).clone();
    value["pricing"][0]["input_nanos"] = serde_json::json!(1_000);
    settings
        .replace("rsi.agent", &current.version(), value)
        .await
        .unwrap();
    run_message_to_terminal(&priced, "frozen-again").await;
    assert_eq!(
        priced
            .metrics()
            .await
            .unwrap()
            .summary
            .configured_cost
            .totals[0]
            .nanos,
        1_800,
        "priced Session evidence: {:#?}",
        priced.history_before(None, 128).await.unwrap()
    );
    let updated = service.create(create("new-prices")).await.unwrap();
    run_message_to_terminal(&updated, "new-price-turn").await;
    assert_eq!(
        updated
            .metrics()
            .await
            .unwrap()
            .summary
            .configured_cost
            .totals[0]
            .nanos,
        5_400
    );
    check_long_reply_and_cost(&updated).await;
    assert!(running.shutdown().await.is_clean());
    server.abort();
    let _ = server.await;
}
