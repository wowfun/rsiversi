use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    routing::{get, post},
};
use futures_util::{TryStreamExt, stream};
use rsi_ai_anthropic::{Messages, discover_models};
use rsi_ai_http_language::{Api, Dialect};
use rsi_ai_protocol::{
    AiError, ContentBlock, DispatchStatus, ErrorKind, ErrorPhase, FinishReason, LanguageAssembler,
    LanguageCallOrigin, LanguageEvent, LanguageModelLimits, LanguageRequest, MediaDescriptor,
    MediaId, MediaKind, Message, MessageContent, TokenUsage, ToolChoice, ToolDefinition,
};
use rsi_ai_provider::{LanguageAdapter, ModelCatalog};
use rsi_ai_testkit::{InMemoryMediaResolver, complete_language, language_context};
use rsi_ai_transport::{DEFAULT_SSE_FRAME_BYTES, ReqwestTransport, SseTermination, decode_sse};
use rsi_credentials_protocol::{CredentialSource, ResolvedCredential, SecretValue};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[test]
fn catalog_pages_and_rows_must_be_objects() {
    for page in [
        json!([[], false, null]),
        json!({"data":[["model",null,null,null]],"has_more":false}),
    ] {
        let mut models = Vec::new();
        assert!(Messages::parse_models(&serde_json::to_vec(&page).unwrap(), &mut models).is_err());
        assert!(models.is_empty());
    }
}

async fn decode(frames: Vec<Value>) -> Result<Vec<LanguageEvent>, AiError> {
    let start =
        json!({"type":"message_start","message":{"usage":{"input_tokens":2,"output_tokens":0}}});
    let events = std::iter::once(start)
        .chain(frames)
        .chain([json!({"type":"message_stop"})]);
    let body = stream::iter(events.map(|event| Ok(format!("data: {event}\n\n").into())));
    let sse = decode_sse(Box::pin(body), SseTermination::Eof, DEFAULT_SSE_FRAME_BYTES);
    Messages::decode(sse, ()).try_collect().await
}

#[tokio::test]
async fn streamed_service_failures_retain_codes_without_provider_diagnostics() {
    for (event, code, kind) in [
        (
            json!({"type":"error","error":{"type":"overloaded_error","message":"private"}}),
            Some("overloaded_error"),
            ErrorKind::Server,
        ),
        (
            json!({"type":"error","error":{"type":"gateway_busy","message":"private"}}),
            Some("gateway_busy"),
            ErrorKind::Protocol,
        ),
        (
            json!({"type":"error","error":{"type":"invalid code","message":"private"}}),
            None,
            ErrorKind::Protocol,
        ),
        (
            json!({"type":"message_delta","delta":{"stop_reason":"schema_enforcement_failed"},"usage":{"output_tokens":5}}),
            Some("schema_enforcement_failed"),
            ErrorKind::Server,
        ),
    ] {
        let error = decode(vec![event]).await.unwrap_err();
        assert_eq!(error.kind(), kind);
        assert_eq!(error.provider_code(), code);
        assert_eq!(error.phase(), ErrorPhase::Stream);
        assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
        assert!(!format!("{error:?}").contains("private"));
    }
}

#[tokio::test]
async fn signatures_require_an_open_thinking_block_and_their_aggregate_fits_one_envelope() {
    let start = json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"start"}});
    let close = json!({"type":"content_block_stop","index":0});
    let signature = |index, data: &str| json!({"type":"content_block_delta","index":index,"delta":{"type":"signature_delta","signature":data}});
    let end = |reason: &str| json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":3}});
    for frames in [
        vec![signature(0, "private"), end("end_turn")],
        vec![
            start.clone(),
            signature(1, "private"),
            close.clone(),
            end("end_turn"),
        ],
        vec![
            start.clone(),
            close.clone(),
            signature(0, "private"),
            end("end_turn"),
        ],
        vec![
            start.clone(),
            close.clone(),
            end("end_turn"),
            end("max_tokens"),
        ],
    ] {
        let error = decode(frames).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Protocol);
        assert!(!format!("{error:?}").contains("private"));
    }
    let chunk = "x".repeat(rsi_ai_protocol::MAX_EXTENSION_BYTES / 2);
    let mut frames = vec![
        start,
        signature(0, &chunk),
        signature(0, &chunk),
        close,
        end("end_turn"),
    ];
    assert!(matches!(
        decode(frames.clone()).await.unwrap().last(),
        Some(LanguageEvent::Finished { replay: None, .. })
    ));
    frames.pop();
    frames.extend([
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"a","name":"f","input":{}}}),
        json!({"type":"content_block_stop","index":1}),
        end("tool_use"),
    ]);
    assert_eq!(
        decode(frames).await.unwrap_err().kind(),
        ErrorKind::Protocol
    );
}

#[tokio::test]
async fn interleaved_calls_keep_empty_arguments_on_the_matching_block() {
    let events = decode(vec![
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"f","input":{}}}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"f","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"n\":1}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":3}}),
    ]).await.unwrap();
    let mut assembler = LanguageAssembler::new();
    for event in events {
        assembler.push(&event).unwrap();
    }
    let output = assembler.finish().unwrap();
    let [ContentBlock::ToolCall(a), ContentBlock::ToolCall(b)] = output.content.as_slice() else {
        panic!("expected two tool calls")
    };
    assert_eq!(a.arguments, "{}");
    assert_eq!(b.arguments, r#"{"n":1}"#);
}

fn router() -> Router {
    Router::new()
        .route("/v1/models",get(|headers:HeaderMap, uri:Uri| async move {
            assert_eq!(headers["x-api-key"],"fixture");
            assert_eq!(headers["anthropic-version"],"2023-06-01");
            if uri.query()==Some("limit=1000") {
                Json(json!({"has_more":true,"last_id":"c+d","data":[{"id":"m","display_name":"First","max_input_tokens":128_000,"max_tokens":8192}]}))
            } else {
                assert_eq!(uri.query(),Some("limit=1000&after_id=c%2Bd"));
                Json(json!({"has_more":false,"data":[{"id":"n"}]}))
            }
        }))
        .route("/v1/messages",post(|headers:HeaderMap, Json(body):Json<Value>| async move {
            assert_eq!(headers["x-api-key"],"fixture");
            assert!(headers.get("authorization").is_none());
            assert_eq!(body["model"],"m");
            assert_eq!(body["max_tokens"],4096);
            assert_eq!(body["stream"],true);
            assert_eq!(body["system"][0]["text"],"system");
            if body["messages"][0]["content"][0]["text"]=="break" {
                return "data: {\"type\":\"message_stop\",\"raw\":\"private-body\"}\n\n";
            }
            if body["messages"].as_array().unwrap().len()>1 {
                assert_eq!(body["messages"][1]["content"][0],json!({"type":"thinking","thinking":"one two","signature":"sig"}));
                assert_eq!(body["messages"][1]["content"][1],json!({"type":"text","text":"hello 世界"}));
                assert_eq!(body["messages"][1]["content"][2],json!({"type":"redacted_thinking","data":"opaque"}));
                assert_eq!(body["messages"][1]["content"][3],json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw=="}}));
                assert_eq!(body["messages"][1]["content"][4]["id"],"t1");
                assert_eq!(body["messages"][2]["content"][0]["tool_use_id"],"t1");
                return r#"data: {"type":"message_start","message":{"usage":{"input_tokens":12,"output_tokens":0}}}

data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":"done"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}

data: {"type":"message_stop"}

"#;
            }
            assert_eq!(body["tool_choice"]["type"],"any");
            assert_eq!(body["tools"][0]["name"],"lookup");
            assert_eq!(body["tools"][0]["input_schema"]["type"],"object");
            r#"event: message_start
data: {"type":"message_start","message":{"usage":{"input_tokens":3,"cache_read_input_tokens":7,"cache_creation_input_tokens":2,"output_tokens":0}}}

data: {"type":"ping"}

data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"one","signature":"s"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":" two"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"i"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"g"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":"hello"}}

data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" 世界"}}

data: {"type":"content_block_stop","index":1}

data: {"type":"content_block_start","index":2,"content_block":{"type":"redacted_thinking","data":"opaque"}}

data: {"type":"content_block_stop","index":2}

data: {"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"t1","name":"lookup","input":{}}}

data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"x\":"}}

data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"9}"}}

data: {"type":"content_block_stop","index":3}

data: {"type":"message_delta","delta":{"stop_reason":null},"usage":{"input_tokens":4,"output_tokens":7,"cache_read_input_tokens":8}}

data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":13,"output_tokens_details":{"thinking_tokens":3}}}

data: {"type":"message_stop"}

"#
        }))
}

async fn fixture() -> (
    impl LanguageAdapter,
    SecretValue,
    tokio::task::JoinHandle<()>,
) {
    let app = router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let transport = Arc::new(ReqwestTransport::new().unwrap());
    let key = SecretValue::new("fixture").unwrap();
    let models = discover_models(&*transport, &endpoint, &key).await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].context_window_tokens, Some(128_000));
    assert_eq!(models[1].id, "n");
    let limits = LanguageModelLimits::new(128_000, 4096, 8192).unwrap();
    let catalog = ModelCatalog::new(
        BTreeMap::from([("m".into(), limits), ("n".into(), limits)]),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::from([("m".into(), true)]),
        BTreeMap::new(),
    )
    .unwrap();
    let adapter = Api::<Messages>::new(&endpoint, catalog)
        .unwrap()
        .with_transport(transport);
    (adapter, key, server)
}

fn admitted_image(adapter: &impl LanguageAdapter) -> (MessageContent, Arc<InMemoryMediaResolver>) {
    let digest = "0f4636c78f65d3639ece5a064b5ae753e3408614a14fb18ab4d7540d2c248543";
    let media = Arc::new(InMemoryMediaResolver::new(BTreeMap::from([(
        digest.to_owned(),
        vec![137, 80, 78, 71],
    )])));
    let image = MessageContent::Image(
        MediaDescriptor::new(
            MediaKind::Image,
            "image/png",
            4,
            MediaId::new(digest).unwrap(),
        )
        .unwrap(),
    );
    let user_image =
        LanguageRequest::new(vec![Message::user(vec![image.clone()]).unwrap()]).unwrap();
    adapter.validate_request("m", &user_image).unwrap();
    let rejected = adapter.validate_request("n", &user_image).unwrap_err();
    assert_eq!(rejected.kind(), ErrorKind::Unsupported);
    assert_eq!(rejected.dispatch_status(), DispatchStatus::NotStarted);
    (image, media)
}

#[tokio::test]
async fn messages_and_catalog_share_root_and_translate_fragmented_tool_input() {
    let (adapter, key, server) = fixture().await;
    let (image, media) = admitted_image(&adapter);
    let context = || {
        language_context(
            "deployment",
            "anthropic",
            "m",
            Some(ResolvedCredential {
                secret: key.clone(),
                source: CredentialSource::Keyring,
            }),
            Some((media.clone(), 4)),
        )
    };
    let request = |text| {
        LanguageRequest::new(vec![
            Message::system_text("system").unwrap(),
            Message::user_text(text).unwrap(),
        ])
        .unwrap()
    };
    let with_tools = request("find")
        .with_tools(
            vec![ToolDefinition::new("lookup", "Lookup", json!({"type":"object"})).unwrap()],
            ToolChoice::Required,
        )
        .unwrap();
    let mut output = complete_language(&adapter, context(), "m", with_tools)
        .await
        .unwrap();
    assert_eq!(output.visible_text(), "hello 世界");
    assert_eq!(output.finish_reason, FinishReason::ToolCalls);
    assert_eq!(
        output.usage,
        Some(TokenUsage::new(14, 13, Some(8), Some(2), Some(3)).unwrap())
    );
    assert_eq!(
        output.content[2],
        ContentBlock::Reasoning {
            text: "[Reasoning redacted]".into()
        }
    );
    assert!(!format!("{output:?}").contains("opaque"));
    let ContentBlock::ToolCall(call) = &output.content[3] else {
        panic!("expected a tool call")
    };
    assert_eq!(call.id, "t1");
    assert_eq!(call.arguments, r#"{"x":9}"#);
    let mut origin = LanguageCallOrigin {
        active_session: true,
        session_id: Some("s".into()),
        ..Default::default()
    };
    origin.capture_tool_replay(
        context().snapshot(),
        &adapter.describe("m").unwrap(),
        &mut output.replay,
    );
    assert!(output.replay.is_none());
    let follow = LanguageRequest::new(vec![
        Message::system_text("system").unwrap(),
        Message::user_text("find").unwrap(),
        Message::assistant(vec![
            MessageContent::Text {
                text: output.visible_text(),
            },
            image,
            MessageContent::ToolCall(call.clone()),
        ])
        .unwrap(),
        Message::tool_result(
            "t1",
            vec![MessageContent::Text { text: "ok".into() }],
            false,
        )
        .unwrap(),
    ])
    .unwrap();
    let result = complete_language(&adapter, context().with_origin(origin), "m", follow)
        .await
        .unwrap();
    assert_eq!(result.visible_text(), "done");
    let error = complete_language(&adapter, context(), "m", request("break"))
        .await
        .unwrap_err();
    assert_eq!(error.provider_error().unwrap().kind(), ErrorKind::Protocol);
    assert!(!format!("{error:?}").contains("private-body"));
    server.abort();
}
