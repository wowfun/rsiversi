use std::{
    collections::BTreeMap,
    fmt::Write as _,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};
use futures_util::StreamExt as _;
use rsi_ai_openai_compatible::{ChatCompletionsAdapter, ChatCompletionsConfig};
use rsi_ai_protocol::{
    ContentBlock, ErrorKind, ErrorPhase, LanguageEvent, LanguageModelLimits, LanguageRequest,
    LanguageSettings, MAX_CONTENT_BLOCKS, MediaDescriptor, MediaId, MediaKind, Message,
    MessageContent, ReasoningEffortId, ResponseFormat, ToolCall, ToolCallKind,
};
use rsi_ai_provider::{AbortSignal, LanguageAdapter};
use rsi_ai_testkit::{InMemoryMediaResolver, complete_language, language_context};
use rsi_ai_transport::ReqwestTransport;
use rsi_credentials_protocol::{CredentialSource, ResolvedCredential, SecretValue};
use serde_json::{Value, json};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Option<(HeaderMap, Value)>>>);

fn model_limits() -> LanguageModelLimits {
    LanguageModelLimits::new(128_000, 4_096, 16_384).expect("model limits")
}

fn credential() -> ResolvedCredential {
    ResolvedCredential {
        secret: SecretValue::new("super-secret").expect("secret"),
        source: CredentialSource::Keyring,
    }
}

#[tokio::test]
async fn discovery_uses_the_same_version_base_as_inference() {
    let app = Router::new().route(
        "/v1/models",
        axum::routing::get(|| async { axum::Json(json!({"data": [{"id": "fixture-model"}]})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for suffix in ["", "/v1", "/v1/"] {
        let models = rsi_ai_openai_compatible::discover_models(
            &ReqwestTransport::new().unwrap(),
            &format!("http://{address}{suffix}"),
            &SecretValue::new("fixture-key").unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "fixture-model");
    }
    server.abort();
}

async fn complete(
    adapter: &ChatCompletionsAdapter,
    request: LanguageRequest,
) -> Result<rsi_ai_protocol::LanguageOutput, rsi_ai_testkit::LanguageRunError> {
    complete_language(
        adapter,
        language_context(
            "chat",
            "openai-compatible",
            "fixture-model",
            Some(credential()),
            None,
        ),
        "fixture-model",
        request,
    )
    .await
}

#[test]
fn chat_rejects_provider_hosted_tools_before_dispatch() {
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new("https://provider.invalid")
            .and_then(|config| config.with_model_profile("fixture", model_limits()))
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let request = LanguageRequest::new(vec![Message::user_text("Find a result").unwrap()])
        .unwrap()
        .with_hosted_tools(vec![rsi_ai_protocol::HostedTool::WebSearch {
            max_uses: None,
        }])
        .unwrap();
    let error = adapter.validate_request("fixture", &request).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.phase(), ErrorPhase::Prepare);
}

#[test]
fn chat_describe_uses_the_exact_configured_model_capacity() {
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new("http://127.0.0.1:9")
            .and_then(|config| config.with_model_profile("small", model_limits()))
            .and_then(|config| {
                config.with_model_profile(
                    "large",
                    LanguageModelLimits::new(1_000_000, 8_192, 65_536).expect("large limits"),
                )
            })
            .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );

    let small = adapter.describe("small").expect("small profile");
    let large = adapter.describe("large").expect("large profile");
    assert_eq!(small.context_window_tokens(), 128_000);
    assert_eq!(small.max_output_reserve_tokens(), 16_384);
    assert_eq!(large.context_window_tokens(), 1_000_000);
    assert_eq!(large.max_output_reserve_tokens(), 65_536);
    assert_eq!(
        adapter
            .describe("unknown")
            .expect_err("unknown model")
            .kind(),
        ErrorKind::InvalidRequest
    );
}

#[tokio::test]
async fn a_streamed_provider_error_supersedes_a_choice_finish() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_: axum::body::Bytes| async {
            let headers = [("x-request-id", "chat-id"), ("retry-after", "9")];
            let body = r#"data: {"choices":[{"delta":{"content":"partial"},"finish_reason":"stop"}]}

data: {"error":{"code":"upstream_error","message":"private diagnostic"}}

data: [DONE]

"#;
            (headers, body)
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = ChatCompletionsConfig::new(endpoint)
        .unwrap()
        .with_model_profile("fixture-model", model_limits())
        .unwrap();
    let adapter = ChatCompletionsAdapter::new(config, Arc::new(ReqwestTransport::new().unwrap()));
    let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
    let failure = complete(&adapter, request).await.unwrap_err();
    server.abort();
    let error = failure.provider_error().unwrap();
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert_eq!(error.phase(), ErrorPhase::Stream);
    assert_eq!(error.provider_code(), Some("upstream_error"));
    assert_eq!(error.request_id(), Some("chat-id"));
    assert_eq!(error.retry_after_ms(), None);
    assert!(!format!("{error:?}").contains("private"));
}

async fn chat(State(capture): State<Capture>, headers: HeaderMap, body: String) -> Response {
    *capture.0.lock().expect("capture lock") =
        Some((headers, serde_json::from_str(&body).expect("request JSON")));
    let events = [
        json!({"choices":[{"delta":{"role":"assistant","content":null,"reasoning_content":"think"},"finish_reason":null}]}),
        json!({"choices":[{"delta":{"content":"answer"},"finish_reason":null}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-1","type":"function","function":{"name":"lookup","arguments":"{\"q\":"}}]},"finish_reason":null}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"rust\"}"}}]},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"prompt_cache_hit_tokens":3}}),
    ];
    let mut body = String::new();
    for event in events {
        writeln!(&mut body, "data: {event}\n").expect("writing to String cannot fail");
    }
    body.push_str("data: [DONE]\n\n");
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .expect("response")
}

async fn too_many_tool_calls() -> Response {
    let mut body = String::new();
    for index in 0..=MAX_CONTENT_BLOCKS {
        writeln!(
            &mut body,
            "data: {}\n",
            json!({
                "choices":[{
                    "delta":{"tool_calls":[{
                        "index":index,
                        "id":format!("call-{index}"),
                        "type":"function",
                        "function":{"name":"lookup","arguments":"{}"}
                    }]},
                    "finish_reason":null
                }]
            })
        )
        .expect("writing to String cannot fail");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .expect("response")
}

#[tokio::test]
async fn generic_chat_preserves_the_distinct_developer_role_by_default() {
    let capture = Capture::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new(format!("http://{address}"))
            .unwrap()
            .with_model_profile("fixture-model", model_limits())
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    complete(
        &adapter,
        LanguageRequest::new(vec![
            Message::system_text("Root policy").unwrap(),
            Message::developer_text("Sampled context").unwrap(),
            Message::user_text("Continue").unwrap(),
        ])
        .unwrap(),
    )
    .await
    .unwrap();
    let (_, body) = capture.0.lock().unwrap().take().unwrap();
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["role"], "developer");
    assert_eq!(body["messages"][1]["content"][0]["text"], "Sampled context");
    assert_eq!(body["messages"][2]["role"], "user");
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn file_input_becomes_an_explicit_handle_without_upload_or_media_admission() {
    let capture = Capture::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .with_state(capture.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new(format!("http://{address}"))
            .unwrap()
            .with_model_profile("fixture-model", model_limits())
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let block: MessageContent = serde_json::from_value(json!({
        "type":"file", "content":{"file":{"id":"a".repeat(64), "name":"report.csv", "bytes":8_000_000_000_u64}, "local_execution":false}
    })).unwrap();
    complete(
        &adapter,
        LanguageRequest::new(vec![Message::user(vec![block]).unwrap()]).unwrap(),
    )
    .await
    .unwrap();
    let (_, body) = capture.0.lock().unwrap().take().unwrap();
    let part = &body["messages"][0]["content"][0];
    assert_eq!(part["type"], "text");
    assert!(part["text"].as_str().unwrap().contains("no readable path"));
    assert!(part["text"].as_str().unwrap().contains("8000000000 bytes"));
    assert!(serde_json::to_vec(&body).unwrap().len() < 4096);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn chat_stream_rejects_tool_state_before_exceeding_content_bounds() {
    let app = Router::new().route("/v1/chat/completions", post(too_many_tool_calls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new(format!("http://{address}"))
            .and_then(|config| config.with_model_profile("fixture-model", model_limits()))
            .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );
    let prepared = adapter
        .prepare(
            language_context(
                "chat",
                "openai-compatible",
                "fixture-model",
                Some(credential()),
                None,
            ),
            "fixture-model".into(),
            LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap(),
        )
        .await
        .expect("prepare");
    let mut stream = prepared.start(AbortSignal::new()).await.expect("start");
    let mut starts = 0;
    let mut failure = None;
    while let Some(event) = stream.next().await {
        match event.expect("adapter event") {
            LanguageEvent::ContentStarted { .. } => starts += 1,
            LanguageEvent::Failed { error, .. } => {
                failure = Some(error);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(starts, MAX_CONTENT_BLOCKS);
    let failure = failure.expect("translator must terminate with a bounded failure");
    assert_eq!(failure.kind(), ErrorKind::OutputValidation);
}

#[tokio::test]
async fn chat_prepare_rejects_freeform_calls_retained_in_history() {
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new("http://127.0.0.1:9")
            .and_then(|config| config.with_model_profile("fixture-model", model_limits()))
            .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );
    let request = LanguageRequest::new(vec![
        Message::assistant(vec![MessageContent::ToolCall(ToolCall {
            id: "custom-call".to_owned(),
            name: "apply_patch".to_owned(),
            arguments: "*** Begin Patch\n*** End Patch".to_owned(),
            kind: ToolCallKind::Freeform,
        })])
        .expect("assistant history"),
        Message::tool_result(
            "custom-call",
            vec![MessageContent::Text {
                text: "Done".to_owned(),
            }],
            false,
        )
        .expect("tool result"),
    ])
    .expect("request");
    let error = complete(&adapter, request)
        .await
        .expect_err("freeform history must fail before provider I/O");
    let provider = error.provider_error().expect("structured provider error");
    assert_eq!(provider.kind(), ErrorKind::Unsupported);
    assert_eq!(provider.phase(), ErrorPhase::Prepare);
}

#[tokio::test]
async fn chat_prepare_rejects_nonadjacent_tool_results() {
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new("http://127.0.0.1:9")
            .and_then(|config| config.with_model_profile("fixture-model", model_limits()))
            .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );
    let request = LanguageRequest::new(vec![
        Message::assistant(vec![MessageContent::ToolCall(ToolCall {
            id: "call-1".to_owned(),
            name: "lookup".to_owned(),
            arguments: "{}".to_owned(),
            kind: ToolCallKind::Function,
        })])
        .expect("assistant history"),
        Message::user_text("interposed user message").expect("user message"),
        Message::tool_result(
            "call-1",
            vec![MessageContent::Text {
                text: "late result".to_owned(),
            }],
            false,
        )
        .expect("tool result"),
    ])
    .expect("provider-neutral history");

    let error = complete(&adapter, request)
        .await
        .expect_err("Chat history must fail before provider I/O");
    let provider = error.provider_error().expect("structured provider error");
    assert_eq!(provider.kind(), ErrorKind::InvalidRequest);
    assert_eq!(provider.phase(), ErrorPhase::Prepare);
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One end-to-end test proves the full normalized stream.
async fn chat_adapter_preserves_reasoning_tools_usage_and_redacts_auth() {
    let capture = Capture::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });

    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new(format!("http://{address}"))
            .and_then(|config| config.with_model_profile("deepseek-reasoner", model_limits()))
            .and_then(|config| {
                config.with_reasoning_efforts(
                    "deepseek-reasoner",
                    rsi_ai_protocol::ReasoningEffortProfile::new(
                        vec![ReasoningEffortId::new("medium").unwrap()],
                        None,
                    )
                    .unwrap(),
                )
            })
            .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );
    let image = [137, 80, 78, 71];
    let image_digest = "0f4636c78f65d3639ece5a064b5ae753e3408614a14fb18ab4d7540d2c248543";
    let media =
        InMemoryMediaResolver::new(BTreeMap::from([(image_digest.to_owned(), image.to_vec())]));

    let image = MediaDescriptor::new(
        MediaKind::Image,
        "image/png",
        4,
        MediaId::new(image_digest).unwrap(),
    )
    .unwrap();
    let prior = Message::assistant(vec![
        MessageContent::Reasoning {
            text: "prior thought".to_owned(),
            evidence: None,
        },
        MessageContent::ToolCall(ToolCall {
            id: "old-call".to_owned(),
            name: "lookup".to_owned(),
            arguments: "{}".to_owned(),
            kind: rsi_ai_protocol::ToolCallKind::Function,
        }),
        MessageContent::ToolCall(ToolCall {
            id: "old-call-2".to_owned(),
            name: "lookup".to_owned(),
            arguments: "{}".to_owned(),
            kind: rsi_ai_protocol::ToolCallKind::Function,
        }),
    ])
    .expect("assistant history");
    let output = complete_language(
        &adapter,
        language_context(
            "deepseek",
            "openai-compatible",
            "deepseek-reasoner",
            Some(credential()),
            Some((Arc::new(media), 4)),
        ),
        "deepseek-reasoner",
        LanguageRequest::new(vec![
            Message::user(vec![
                MessageContent::Text {
                    text: "hello".to_owned(),
                },
                MessageContent::Image(image.clone()),
            ])
            .expect("user"),
            prior,
            Message::tool_result(
                "old-call",
                vec![
                    MessageContent::Text {
                        text: "tool text".to_owned(),
                    },
                    MessageContent::Image(image.clone()),
                ],
                false,
            )
            .expect("rich tool result"),
            Message::tool_result(
                "old-call-2",
                vec![
                    MessageContent::Text {
                        text: "second tool text".to_owned(),
                    },
                    MessageContent::Image(image),
                ],
                false,
            )
            .expect("second rich tool result"),
        ])
        .expect("request")
        .with_settings(
            LanguageSettings::default()
                .with_max_output_tokens(321)
                .expect("tokens")
                .with_sampling(Some(0.4), Some(0.8))
                .expect("sampling")
                .with_seed(7)
                .with_stop(vec!["END".to_owned()])
                .expect("stop")
                .with_reasoning_effort(ReasoningEffortId::new("medium").unwrap()),
        )
        .expect("settings")
        .with_response_format(
            ResponseFormat::json_schema(
                "answer",
                None,
                json!({"type":"string", "const":"\0rsi-media-0\0"}),
            )
            .expect("response format"),
        )
        .expect("structured output"),
    )
    .await
    .expect("completion");

    assert_eq!(
        output.content,
        vec![
            ContentBlock::Reasoning {
                text: "think".to_owned()
            },
            ContentBlock::Text {
                text: "answer".to_owned()
            },
            ContentBlock::ToolCall(ToolCall {
                id: "call-1".to_owned(),
                name: "lookup".to_owned(),
                arguments: "{\"q\":\"rust\"}".to_owned(),
                kind: rsi_ai_protocol::ToolCallKind::Function,
            }),
        ]
    );
    let usage = output.usage.expect("usage");
    assert_eq!(usage.input_tokens(), 10);
    assert_eq!(usage.output_tokens(), 5);
    assert_eq!(usage.cache_read_tokens(), Some(3));

    let (headers, body) = capture.0.lock().expect("capture").take().expect("call");
    assert_eq!(headers["authorization"], "Bearer super-secret");
    assert_eq!(headers["transfer-encoding"], "chunked");
    assert!(!headers.contains_key("content-length"));
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["max_tokens"], 321);
    assert_eq!(body["temperature"], 0.4);
    assert_eq!(body["top_p"], 0.8);
    assert_eq!(body["seed"], 7);
    assert_eq!(body["stop"], json!(["END"]));
    assert_eq!(body["reasoning_effort"], "medium");
    assert_eq!(
        body["response_format"]["json_schema"]["schema"]["const"],
        "\0rsi-media-0\0"
    );
    assert_eq!(body["messages"][1]["reasoning_content"], "prior thought");
    assert_eq!(body["messages"][2]["role"], "tool");
    assert_eq!(body["messages"][2]["content"], "tool text");
    assert_eq!(body["messages"][3]["role"], "tool");
    assert_eq!(body["messages"][3]["content"], "second tool text");
    assert_eq!(body["messages"][4]["role"], "user");
    assert_eq!(body["messages"][5]["role"], "user");
    assert_eq!(
        body["messages"][4]["content"][0]["image_url"]["url"],
        "data:image/png;base64,iVBORw=="
    );
    assert_eq!(
        body["messages"][5]["content"][0]["image_url"]["url"],
        "data:image/png;base64,iVBORw=="
    );
    assert_eq!(
        body["messages"][0]["content"][1]["image_url"]["url"],
        "data:image/png;base64,iVBORw=="
    );
    assert!(!format!("{body:?}").contains("super-secret"));
}

#[tokio::test]
async fn thinking_switch_uses_the_configured_alias_and_is_opt_in() {
    let capture = Capture::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (enabled, effort, thinking, wire_effort) in [
        (true, Some("disabled-by-provider"), Some("disabled"), None),
        (true, Some("off"), Some("enabled"), Some("off")),
        (false, Some("off"), None, Some("off")),
        (true, None, None, None),
    ] {
        let mut config = ChatCompletionsConfig::new(format!("http://{address}"))
            .unwrap()
            .with_model_profile("fixture-model", model_limits())
            .unwrap()
            .with_reasoning_efforts(
                "fixture-model",
                rsi_ai_protocol::ReasoningEffortProfile::new(
                    vec![
                        ReasoningEffortId::new("disabled-by-provider").unwrap(),
                        ReasoningEffortId::new("off").unwrap(),
                    ],
                    None,
                )
                .unwrap(),
            )
            .unwrap();
        if enabled {
            config = config.with_disabled_reasoning_alias(
                ReasoningEffortId::new("disabled-by-provider").unwrap(),
            );
        }
        let adapter =
            ChatCompletionsAdapter::new(config, Arc::new(ReqwestTransport::new().unwrap()));
        let mut settings = LanguageSettings::default();
        if let Some(effort) = effort {
            settings = settings.with_reasoning_effort(ReasoningEffortId::new(effort).unwrap());
        }
        let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()])
            .unwrap()
            .with_settings(settings)
            .unwrap();
        complete(&adapter, request).await.unwrap();
        let (_, body) = capture.0.lock().unwrap().take().unwrap();
        assert_eq!(body["thinking"]["type"].as_str(), thinking);
        assert_eq!(body["reasoning_effort"].as_str(), wire_effort);
    }
    server.abort();
}

#[tokio::test]
async fn retained_requests_translate_frozen_defaults_and_explicit_caps_without_rewrite() {
    let capture = Capture::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new(format!("http://{address}"))
            .unwrap()
            .with_model_profile("fixture-model", model_limits())
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    for explicit in [None, Some(128)] {
        let mut request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
        if let Some(cap) = explicit {
            request = request
                .with_settings(
                    LanguageSettings::default()
                        .with_max_output_tokens(cap)
                        .unwrap(),
                )
                .unwrap();
        }
        let guard = Arc::new(());
        let request = request.with_retention(guard.clone());
        let original = request.clone();
        let base = language_context(
            "chat",
            "openai-compatible",
            "fixture-model",
            Some(credential()),
            None,
        );
        let mut snapshot = base.snapshot().clone();
        snapshot.language_settings = Some(
            rsi_ai_protocol::PreparedLanguageSettings::new(
                adapter
                    .describe("fixture-model")
                    .unwrap()
                    .with_default_output_tokens(Some(321))
                    .unwrap(),
                None,
            )
            .unwrap(),
        );
        let context =
            rsi_ai_provider::PrepareContext::new(snapshot, Some(credential()), None).unwrap();
        let prepared = adapter
            .prepare(context, "fixture-model".into(), request)
            .await
            .unwrap();
        drop(original);
        assert!(Arc::strong_count(&guard) > 1);
        let mut stream = prepared.start(AbortSignal::default()).await.unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        drop(stream);
        assert_eq!(
            capture.0.lock().unwrap().as_ref().unwrap().1["max_tokens"],
            explicit.unwrap_or(321)
        );
        assert_eq!(Arc::strong_count(&guard), 1);
    }
    server.abort();
}

#[derive(Clone, Default)]
struct ScriptedSse(Arc<Mutex<std::collections::VecDeque<Vec<Value>>>>);

async fn scripted(State(queue): State<ScriptedSse>) -> Response {
    let frames = queue
        .0
        .lock()
        .unwrap()
        .pop_front()
        .expect("scripted stream");
    let mut body = String::new();
    for frame in frames {
        writeln!(&mut body, "data: {frame}\n").unwrap();
    }
    body.push_str("data: [DONE]\n\n");
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn cumulative_and_repeated_usage_snapshots_emit_once_per_request_and_reject_regression() {
    let queue = ScriptedSse::default();
    {
        let mut q = queue.0.lock().unwrap();
        // Request 1: pre-content keepalive, tool deltas + mid-stream usage, repeated identical usage, final usage-only frame.
        q.push_back(vec![
            json!({"choices":[]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]},"finish_reason":null}],"usage":{"prompt_tokens":100,"completion_tokens":4,"cache_read_input_tokens":40}}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.rs\"}"}}]},"finish_reason":null}],"usage":{"prompt_tokens":100,"completion_tokens":4,"cache_read_input_tokens":40}}),
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":9,"cache_read_input_tokens":40}}),
            json!({"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":12,"cache_read_input_tokens":40}}),
        ]);
        // Request 2: smaller fresh counters prove per-request cumulative state resets cleanly!
        q.push_back(vec![
            json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":20,"completion_tokens":2,"cache_read_input_tokens":5}}),
        ]);
        // Request 3: decreasing completion_tokens within one stream fails as a protocol error!
        q.push_back(vec![
            json!({"choices":[{"delta":{"content":"hi"},"finish_reason":null}],"usage":{"prompt_tokens":20,"completion_tokens":8}}),
            json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":20,"completion_tokens":5}}),
        ]);
        // Request 4: truncated stream with usage but no finish_reason emits zero Usage events and fails!
        q.push_back(vec![
            json!({"choices":[{"delta":{"content":"partial"},"finish_reason":null}],"usage":{"prompt_tokens":20,"completion_tokens":3}}),
        ]);
    }

    let app = Router::new()
        .route("/v1/chat/completions", post(scripted))
        .with_state(queue);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let adapter = ChatCompletionsAdapter::new(
        ChatCompletionsConfig::new(format!("http://{address}"))
            .unwrap()
            .with_model_profile("fixture-model", model_limits())
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );

    // Run Request 1
    let out1 = complete(
        &adapter,
        LanguageRequest::new(vec![Message::user_text("r1").unwrap()]).unwrap(),
    )
    .await
    .unwrap();
    let u1 = out1.usage.expect("settled usage 1");
    assert_eq!(u1.input_tokens(), 100);
    assert_eq!(u1.output_tokens(), 12);
    assert_eq!(u1.cache_read_tokens(), Some(40));

    // Run Request 2 (smaller counters succeed -> per-request reset!)
    let out2 = complete(
        &adapter,
        LanguageRequest::new(vec![Message::user_text("r2").unwrap()]).unwrap(),
    )
    .await
    .unwrap();
    let u2 = out2.usage.expect("settled usage 2");
    assert_eq!(
        (
            u2.input_tokens(),
            u2.output_tokens(),
            u2.cache_read_tokens()
        ),
        (20, 2, Some(5))
    );

    // Run Request 3 (decreasing counter rejected)
    let err3 = complete(
        &adapter,
        LanguageRequest::new(vec![Message::user_text("r3").unwrap()]).unwrap(),
    )
    .await
    .unwrap_err();
    assert!(format!("{err3:?}").contains("decreased"));

    // Run Request 4 (truncated stream emits zero Usage events before failing)
    let prepared4 = adapter
        .prepare(
            language_context(
                "chat",
                "openai-compatible",
                "fixture-model",
                Some(credential()),
                None,
            ),
            "fixture-model".into(),
            LanguageRequest::new(vec![Message::user_text("r4").unwrap()]).unwrap(),
        )
        .await
        .unwrap();
    let mut stream4 = prepared4.start(AbortSignal::default()).await.unwrap();
    let mut saw_usage = false;
    let mut saw_failed = false;
    while let Some(ev) = stream4.next().await {
        match ev.unwrap() {
            LanguageEvent::Usage { .. } => saw_usage = true,
            LanguageEvent::Failed { .. } => saw_failed = true,
            _ => {}
        }
    }
    assert!(!saw_usage, "truncated stream must not emit canonical Usage");
    assert!(saw_failed);

    server.abort();
}

#[tokio::test]
async fn custom_chat_values_override_only_the_declared_model_and_allow_protocol_off() {
    let capture = Capture::default();
    let app = Router::new()
        .route("/gateway/infer", post(chat))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for off in [None, Some("disabled")] {
        let catalog = rsi_ai_provider::ModelCatalog::new(
            BTreeMap::from([
                ("fixture-model".into(), model_limits()),
                ("text".into(), model_limits()),
            ]),
            BTreeMap::new(),
            serde_json::from_value(
                serde_json::json!({"fixture-model":{"supported":["off","high"],"default":"high"}}),
            )
            .unwrap(),
            BTreeMap::from([("fixture-model".into(), true)]),
            serde_json::from_value(
                serde_json::json!({"fixture-model":{"off":off,"high":"strong"}}),
            )
            .unwrap(),
        )
        .unwrap();
        let adapter = ChatCompletionsAdapter::new(
            ChatCompletionsConfig::new(format!("http://{address}"))
                .unwrap()
                .with_path("/gateway/infer")
                .unwrap()
                .with_image_input(false)
                .with_catalog(catalog),
            Arc::new(ReqwestTransport::new().unwrap()),
        );
        let profile = adapter.describe("fixture-model").unwrap();
        assert_eq!(
            profile
                .reasoning_efforts()
                .default_effort()
                .unwrap()
                .as_str(),
            "high"
        );
        let image = MediaDescriptor::new(
            MediaKind::Image,
            "image/png",
            4,
            MediaId::from_sha256([0x00; 32]),
        )
        .unwrap();
        let request = LanguageRequest::new(vec![
            Message::user(vec![MessageContent::Image(image)]).unwrap(),
        ])
        .unwrap();
        adapter.validate_request("fixture-model", &request).unwrap();
        assert_eq!(
            adapter
                .validate_request("text", &request)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        for (choice, wire) in [(None, Some("strong")), (Some("off"), off)] {
            let mut settings = LanguageSettings::default();
            if let Some(choice) = choice {
                settings = settings.with_reasoning_effort(ReasoningEffortId::new(choice).unwrap());
            }
            let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()])
                .unwrap()
                .with_settings(settings)
                .unwrap();
            complete(&adapter, request).await.unwrap();
            let (_, body) = capture.0.lock().unwrap().take().unwrap();
            assert_eq!(
                body.get("reasoning_effort")
                    .map(|value| value.as_str().unwrap()),
                wire
            );
            assert!(body.get("thinking").is_none());
        }
    }
    server.abort();
}
