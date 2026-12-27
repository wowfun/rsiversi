use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    routing::{get, post},
};
use rsi_ai_anthropic::{Messages, discover_models};
use rsi_ai_http_language::Api;
use rsi_ai_protocol::{
    ContentBlock, ErrorKind, FinishReason, LanguageCallOrigin, LanguageModelLimits,
    LanguageRequest, Message, MessageContent, TokenUsage, ToolChoice, ToolDefinition,
};
use rsi_ai_provider::{LanguageAdapter, ModelCatalog};
use rsi_ai_testkit::{complete_language, language_context};
use rsi_ai_transport::ReqwestTransport;
use rsi_credentials_protocol::{CredentialSource, ResolvedCredential, SecretValue};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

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
                assert_eq!(body["messages"][1]["content"][2]["id"],"t1");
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

data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"one"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":" two"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":"hello"}}

data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" 世界"}}

data: {"type":"content_block_stop","index":1}

data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"lookup","input":{}}}

data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"x\":"}}

data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"9}"}}

data: {"type":"content_block_stop","index":2}

data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":13}}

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
    let catalog = ModelCatalog::new(
        BTreeMap::from([(
            "m".into(),
            LanguageModelLimits::new(128_000, 4096, 8192).unwrap(),
        )]),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
    )
    .unwrap();
    let adapter = Api::<Messages>::new(&endpoint, catalog)
        .unwrap()
        .with_transport(transport);
    (adapter, key, server)
}

#[tokio::test]
async fn messages_and_catalog_share_root_and_translate_fragmented_tool_input() {
    let (adapter, key, server) = fixture().await;
    let context = || {
        language_context(
            "deployment",
            "anthropic",
            "m",
            Some(ResolvedCredential {
                secret: key.clone(),
                source: CredentialSource::Keyring,
            }),
            None,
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
        Some(TokenUsage::new(12, 13, Some(7), Some(2), None).unwrap())
    );
    let ContentBlock::ToolCall(call) = &output.content[2] else {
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
