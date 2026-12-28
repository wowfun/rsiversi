use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    routing::{get, post},
};
use futures_util::{TryStreamExt, stream};
use rsi_ai_gemini::{GenerateContent, discover_models};
use rsi_ai_http_language::{Api, Dialect};
use rsi_ai_protocol::{
    AiError, ContentBlock, DispatchStatus, ErrorKind, ErrorPhase, FinishReason, LanguageCallOrigin,
    LanguageEvent, LanguageModelLimits, LanguageRequest, Message, MessageContent, TokenUsage,
    ToolCall, ToolChoice, ToolDefinition,
};
use rsi_ai_provider::{LanguageAdapter, ModelCatalog};
use rsi_ai_testkit::{complete_language, language_context};
use rsi_ai_transport::{DEFAULT_SSE_FRAME_BYTES, ReqwestTransport, SseTermination, decode_sse};
use rsi_credentials_protocol::{CredentialSource, ResolvedCredential, SecretValue};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[test]
fn catalog_pages_and_rows_must_be_objects() {
    for page in [
        json!([[], null]),
        json!({"models":[["models/id",null,null,null,["generateContent"]]]}),
    ] {
        let mut models = Vec::new();
        assert!(
            GenerateContent::parse_models(&serde_json::to_vec(&page).unwrap(), &mut models)
                .is_err()
        );
        assert!(models.is_empty());
    }
}

async fn decode(event: Value) -> Result<Vec<LanguageEvent>, AiError> {
    decode_for(event, "test".into(), &[]).await
}

async fn decode_for(
    event: Value,
    scope: String,
    prior: &[&str],
) -> Result<Vec<LanguageEvent>, AiError> {
    let body = stream::iter([Ok(format!("data: {event}\n\n").into())]);
    let sse = decode_sse(Box::pin(body), SseTermination::Eof, DEFAULT_SSE_FRAME_BYTES);
    GenerateContent::decode(
        sse,
        (scope, prior.iter().map(|id| (*id).to_owned()).collect()),
    )
    .try_collect()
    .await
}

#[tokio::test]
async fn a_server_stop_and_a_malformed_function_call_have_distinct_failure_facts() {
    for (event, code, kind) in [
        (
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"private"}}),
            "RESOURCE_EXHAUSTED",
            ErrorKind::RateLimited,
        ),
        (
            json!({"candidates":[{"finishReason":"MALFORMED_RESPONSE"}]}),
            "MALFORMED_RESPONSE",
            ErrorKind::Server,
        ),
        (
            json!({"candidates":[{"finishReason":"MALFORMED_FUNCTION_CALL","finishMessage":"private"}]}),
            "MALFORMED_FUNCTION_CALL",
            ErrorKind::Protocol,
        ),
    ] {
        let error = decode(event).await.unwrap_err();
        assert_eq!(error.kind(), kind);
        assert_eq!(error.provider_code(), Some(code));
        assert_eq!(error.phase(), ErrorPhase::Stream);
        assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
        assert!(!format!("{error:?}").contains("private"));
    }
}

#[tokio::test]
async fn repeated_provider_ids_fail_the_stream_instead_of_changing_a_function_response_id() {
    let error = decode(json!({"candidates":[{"content":{"parts":[
        {"functionCall":{"name":"lookup","id":"same"}},
        {"functionCall":{"name":"lookup","id":"same"},"thoughtSignature":"private"}
    ]},"finishReason":"STOP"}]}))
    .await
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Protocol);
    assert_eq!(error.phase(), ErrorPhase::Stream);
    assert!(!format!("{error:?}").contains("private"));
}

#[tokio::test]
async fn existing_ids_are_reserved_even_with_a_maximum_length_request_id() {
    let scope = "r".repeat(rsi_ai_protocol::MAX_ID_BYTES);
    let event = |id: Option<&str>| {
        json!({"candidates":[{"content":{"parts":[
        {"functionCall":{"name":"lookup","id":id}}
    ]},"finishReason":"STOP"}]})
    };
    let error = decode_for(event(Some("prior")), scope.clone(), &["prior"])
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Protocol);
    let events = decode_for(event(None), scope, &["gemini-0"]).await.unwrap();
    let LanguageEvent::ContentStarted {
        content: rsi_ai_protocol::ContentStart::ToolCall { id, .. },
        ..
    } = &events[0]
    else {
        panic!("expected a function")
    };
    assert_ne!(id, "gemini-0");
    assert!(!id.is_empty() && id.len() <= rsi_ai_protocol::MAX_ID_BYTES);
}

#[tokio::test]
async fn missing_call_ids_cannot_overwrite_another_signature() {
    let event = json!({"candidates":[{"content":{"parts":[
        {"functionCall":{"name":"lookup","id":"gemini-test-0"},"thoughtSignature":"first"},
        {"text":"","functionCall":{"name":"lookup","id":"same"},"thoughtSignature":"second"},
        {"functionCall":{"name":"lookup"},"thoughtSignature":"third"},
        {"functionCall":{"name":"lookup","id":""}},
        {"functionCall":{"name":"lookup"},"thoughtSignature":""}
    ]},"finishReason":"STOP"}]});
    let mut assembler = rsi_ai_protocol::LanguageAssembler::new();
    for event in decode(event).await.unwrap() {
        assembler.push(&event).unwrap();
    }
    let output = assembler.finish().unwrap();
    let ids = output
        .content
        .iter()
        .map(|block| {
            let ContentBlock::ToolCall(call) = block else {
                panic!("expected a function")
            };
            call.id.as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 5);
    assert_eq!(ids[..2], ["gemini-test-0", "same"]);
    assert_eq!(
        ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
        5
    );
    let replay = output.replay.unwrap();
    assert_eq!(replay.value().as_object().unwrap().len(), 3);
    for (id, expected) in ids.iter().zip(["first", "second", "third"]) {
        assert_eq!(replay.value()[*id], expected);
    }
}

#[tokio::test]
async fn an_incomplete_tool_response_carries_no_replay_authority() {
    let events = decode(json!({"candidates":[{"content":{"parts":[
        {"functionCall":{"name":"lookup"},"thoughtSignature":"private"}
    ]},"finishReason":"MAX_TOKENS"}]}))
    .await
    .unwrap();
    assert!(matches!(
        events.last(),
        Some(LanguageEvent::Finished {
            reason: FinishReason::MaxTokens,
            replay: None
        })
    ));
}

fn router() -> Router {
    Router::new()
        .route("/v1beta/models",get(|headers:HeaderMap,uri:Uri| async move {
            assert_eq!(headers["x-goog-api-key"],"fixture");
            if uri.query()==Some("pageSize=1000") {
                return Json(json!({"models":[
                    {"name":"models/e","supportedGenerationMethods":["embedContent"]}
                ], "nextPageToken":"a+b"}));
            }
            assert_eq!(uri.query(),Some("pageSize=1000&pageToken=a%2Bb"));
            Json(json!({"models":[
                {"name":"models/g-3.0","inputTokenLimit":128_000,"outputTokenLimit":8192,"supportedGenerationMethods":["generateContent"]},
                {"name":"gateway-alias"},
                {"displayName":"Nameless"},
                {"name":"models/"}
            ]}))
        }))
        .route("/v1beta/models/g-3.0:streamGenerateContent",post(|uri:Uri,headers:HeaderMap,Json(body):Json<Value>| async move {
            assert_eq!(uri.query(),Some("alt=sse"));
            assert_eq!(headers["x-goog-api-key"],"fixture");
            assert_eq!(body["systemInstruction"]["parts"][0]["text"],"system");
            if body["contents"][0]["parts"][0]["text"]=="truncate" {
                return "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"unfinished\"}]}}]}\n\n";
            }
            if body["contents"].as_array().unwrap().len()==1 {
                assert_eq!(body["tools"][0]["functionDeclarations"][0]["name"],"lookup");
                assert_eq!(body["generationConfig"]["thinkingConfig"],json!({"thinkingLevel":"XHIGH","includeThoughts":true}));
                assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"],"AUTO");
                return r#"data: {"candidates":[{"content":{"parts":[{"text":"private","thought":true}]}}]}

data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"lookup","args":{"x":9}},"thoughtSignature":"private-signature"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":4,"thoughtsTokenCount":6}}

"#;
            }
            let call=&body["contents"][1]["parts"][0];
            assert_eq!(call["functionCall"]["args"],json!({"x":9}));
            assert_eq!(call["thoughtSignature"],"private-signature");
            let result=&body["contents"][2]["parts"][0]["functionResponse"];
            assert_eq!(result["response"]["output"],"done");
            assert_eq!(result["name"],"lookup");
            assert_eq!(call["functionCall"]["id"],result["id"]);
            if body["tools"].is_array() {
                if body["contents"].as_array().unwrap().len()==3 {
                    return r#"data: {"candidates":[{"content":{"parts":[{"text":"another step","thought":true},{"functionCall":{"name":"lookup","args":{}},"thoughtSignature":"next-signature"}]},"finishReason":"STOP"}]}

"#;
                }
                let next = &body["contents"][3]["parts"][0];
                assert_ne!(call["functionCall"]["id"],next["functionCall"]["id"]);
                assert_eq!(next["thoughtSignature"],"next-signature");
                assert_eq!(next["functionCall"]["id"],body["contents"][4]["parts"][0]["functionResponse"]["id"]);
            }
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"answer\"}]},\"finishReason\":\"STOP\"}]}\n\n"
        }))
}

async fn fixture() -> (
    impl LanguageAdapter,
    SecretValue,
    tokio::task::JoinHandle<()>,
) {
    let app = router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let transport = Arc::new(ReqwestTransport::new().unwrap());
    let key = SecretValue::new("fixture").unwrap();
    let models = discover_models(&*transport, &endpoint, &key).await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[1].id, "gateway-alias");
    assert_eq!(models[0].id, "g-3.0");
    assert_eq!(models[0].max_output_tokens, Some(8192));
    let catalog = ModelCatalog::new(
        BTreeMap::from([(
            "g-3.0".into(),
            LanguageModelLimits::new(128_000, 4096, 8192).unwrap(),
        )]),
        BTreeMap::new(),
        BTreeMap::from([(
            "g-3.0".into(),
            rsi_ai_protocol::ReasoningEffortProfile::new(
                vec![rsi_ai_protocol::ReasoningEffortId::new("xhigh").unwrap()],
                None,
            )
            .unwrap(),
        )]),
        BTreeMap::new(),
        BTreeMap::new(),
    )
    .unwrap();
    let adapter = Api::<GenerateContent>::new(&endpoint, catalog)
        .unwrap()
        .with_transport(transport);
    (adapter, key, server)
}

fn messages(text: &str) -> Vec<Message> {
    vec![
        Message::system_text("system").unwrap(),
        Message::user_text(text).unwrap(),
    ]
}

#[tokio::test]
async fn a_repeated_cursor_cannot_loop_through_filtered_pages() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route("/v1beta/models", get(move || {
        let n = count.fetch_add(1, Ordering::SeqCst);
        async move {
            Json(json!({
                "models":[{"name":"models/embed","supportedGenerationMethods":["embedContent"]}],
                "nextPageToken":(["A", "B", "A"].get(n))
            }))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let key = SecretValue::new("fixture").unwrap();
    let error = discover_models(&ReqwestTransport::new().unwrap(), &endpoint, &key)
        .await
        .unwrap_err();
    server.abort();
    assert_eq!(error.kind(), ErrorKind::Protocol);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn filtering_does_not_bypass_the_wire_row_limit() {
    let row = json!({"name":"models/embed","supportedGenerationMethods":["embedContent"]});
    let limit = rsi_ai_protocol::MAX_DISCOVERED_MODELS;
    for n in [limit, limit + 1] {
        let page = serde_json::to_vec(&json!({"models": vec![row.clone(); n]})).unwrap();
        let mut out = Vec::new();
        assert_eq!(
            GenerateContent::parse_models(&page, &mut out).is_ok(),
            n == limit
        );
        assert!(out.is_empty());
    }
}

fn with_lookup(rows: Vec<Message>) -> LanguageRequest {
    LanguageRequest::new(rows)
        .unwrap()
        .with_tools(
            vec![ToolDefinition::new("lookup", "Lookup", json!({"type":"object"})).unwrap()],
            ToolChoice::Auto,
        )
        .unwrap()
}

fn append_lookup(rows: &mut Vec<Message>, call: &ToolCall) {
    rows.push(Message::assistant(vec![MessageContent::ToolCall(call.clone())]).unwrap());
    rows.push(
        Message::tool_result(
            &call.id,
            vec![MessageContent::Text {
                text: "done".into(),
            }],
            false,
        )
        .unwrap(),
    );
}

#[tokio::test]
async fn only_the_bound_live_tool_sequence_receives_function_signatures() {
    let (adapter, key, server) = fixture().await;
    let context = |deployment| {
        language_context(
            deployment,
            "gemini",
            "g-3.0",
            Some(ResolvedCredential {
                secret: key.clone(),
                source: CredentialSource::Keyring,
            }),
            None,
        )
    };
    let mut origin = LanguageCallOrigin {
        active_session: true,
        session_id: Some("session".into()),
        ..Default::default()
    };
    let with_tools = with_lookup(messages("find"))
        .with_settings(
            rsi_ai_protocol::LanguageSettings::default()
                .with_reasoning_effort(rsi_ai_protocol::ReasoningEffortId::new("xhigh").unwrap()),
        )
        .unwrap();
    let mut answer = complete_language(
        &adapter,
        context("a").with_origin(origin.clone()),
        "g-3.0",
        with_tools,
    )
    .await
    .unwrap();
    assert_eq!(answer.finish_reason, FinishReason::ToolCalls);
    assert_eq!(
        answer.usage,
        Some(TokenUsage::new(5, 10, None, None, Some(6)).unwrap())
    );
    assert_eq!(answer.visible_text(), "");
    let ContentBlock::ToolCall(call) = &answer.content[1] else {
        panic!("expected function")
    };
    assert!(!call.id.is_empty());
    origin.capture_tool_replay(
        context("a").snapshot(),
        &adapter.describe("g-3.0").unwrap(),
        &mut answer.replay,
    );
    assert!(answer.replay.is_none());
    assert!(!format!("{origin:?}").contains("private-signature"));
    let mut other = origin.clone();
    other.session_id = Some("other".into());
    let mut translation = origin.clone();
    translation.purpose = Some("translation".into());
    for (deployment, origin) in [("b", origin.clone()), ("a", other), ("a", translation)] {
        assert!(
            context(deployment)
                .with_origin(origin)
                .tool_replay()
                .is_empty()
        );
    }
    let follow = context("a").with_origin(origin.clone());
    assert!(follow.origin().tool_replay.is_none());
    let mut rows = messages("find");
    append_lookup(&mut rows, call);
    // The fixture repeats its request ID, as a fresh router can after restart.
    let mut next = complete_language(&adapter, follow, "g-3.0", with_lookup(rows.clone()))
        .await
        .unwrap();
    let ContentBlock::ToolCall(second) = &next.content[1] else {
        panic!("expected another function")
    };
    assert_ne!(call.id, second.id);
    origin.capture_tool_replay(
        context("a").snapshot(),
        &adapter.describe("g-3.0").unwrap(),
        &mut next.replay,
    );
    append_lookup(&mut rows, second);
    let result = complete_language(
        &adapter,
        context("a").with_origin(origin),
        "g-3.0",
        with_lookup(rows),
    )
    .await
    .unwrap();
    assert_eq!(result.visible_text(), "answer");
    let error = complete_language(
        &adapter,
        context("a"),
        "g-3.0",
        LanguageRequest::new(messages("truncate")).unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.provider_error().unwrap().kind(), ErrorKind::Protocol);
    server.abort();
}
