use std::sync::Arc;

use axum::{Router, routing::post};
use rsi_ai_deepseek::{DeepSeekAdapter, DeepSeekConfig, DeepSeekProtocol};
use rsi_ai_protocol::{
    LanguageModelLimits, LanguageRequest, LanguageSettings, Message, ReasoningEffortId,
};
use rsi_ai_provider::LanguageAdapter;
use rsi_ai_testkit::{complete_language, language_context};
use rsi_ai_transport::ReqwestTransport;
use rsi_credentials_protocol::{CredentialSource, ResolvedCredential, SecretValue};

#[tokio::test]
async fn disabled_effort_uses_each_protocols_wire_value() {
    use rsi_ai_protocol::ReasoningEffortProfile;
    for protocol in [
        DeepSeekProtocol::Responses,
        DeepSeekProtocol::ChatCompletions,
    ] {
        let received = Arc::new(std::sync::Mutex::new(None));
        let capture = received.clone();
        let path = if protocol == DeepSeekProtocol::Responses {
            "/responses"
        } else {
            "/chat/completions"
        };
        let app = Router::new().route(path, post(move |axum::Json(body): axum::Json<serde_json::Value>| async move {
            *capture.lock().unwrap() = Some(body);
            if protocol == DeepSeekProtocol::Responses {
                "data: {\"type\":\"response.created\",\"sequence_number\":0}\n\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"answer\",\"delta\":\"ok\",\"sequence_number\":1}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"reply\",\"status\":\"completed\",\"usage\":{\"input_tokens\":2,\"output_tokens\":1}},\"sequence_number\":2}\n\n"
            } else {
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let off = ReasoningEffortId::new("off").unwrap();
        let config = DeepSeekConfig::new(endpoint, protocol)
            .unwrap()
            .with_default_output_tokens("model", 4096)
            .unwrap()
            .with_model_profile(
                "model",
                LanguageModelLimits::new(128_000, 4096, 8192).unwrap(),
            )
            .unwrap()
            .with_reasoning_efforts(
                "model",
                ReasoningEffortProfile::new(vec![off.clone()], Some(off.clone())).unwrap(),
            )
            .unwrap();
        let adapter = DeepSeekAdapter::new(config, Arc::new(ReqwestTransport::new().unwrap()));
        assert_eq!(
            adapter
                .describe("model")
                .unwrap()
                .reasoning_efforts()
                .resolve(Some(&off))
                .unwrap(),
            Some(off.clone())
        );
        let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()])
            .unwrap()
            .with_settings(LanguageSettings::default().with_reasoning_effort(off))
            .unwrap();
        assert_eq!(
            complete_language(&adapter, context("model"), "model", request)
                .await
                .unwrap()
                .visible_text(),
            "ok"
        );
        let body = received.lock().unwrap().take().unwrap();
        if protocol == DeepSeekProtocol::Responses {
            assert_eq!(body["reasoning"]["effort"], "none");
        } else {
            assert_eq!(body["thinking"]["type"], "disabled");
            assert!(body.get("reasoning_effort").is_none());
        }
        server.abort();
        let _ = server.await;
    }
}

fn context(model: &str) -> rsi_ai_provider::PrepareContext {
    language_context(
        "deepseek",
        "deepseek",
        model,
        Some(ResolvedCredential {
            secret: SecretValue::new("test").expect("secret"),
            source: CredentialSource::Keyring,
        }),
        None,
    )
}

#[tokio::test]
async fn responses_rejects_unsupported_media_and_unknown_custom_tools_before_dispatch() {
    use rsi_ai_protocol::{
        FreeformFormat, FreeformToolDefinition, MediaDescriptor, MediaId, MediaKind,
        MessageContent, ToolCall, ToolCallKind, ToolDefinition,
    };
    let adapter = DeepSeekAdapter::new(
        DeepSeekConfig::new("http://127.0.0.1:9", DeepSeekProtocol::Responses)
            .unwrap()
            .with_default_output_tokens("model", 4096)
            .unwrap()
            .with_model_profile(
                "model",
                LanguageModelLimits::new(128_000, 4096, 16384).unwrap(),
            )
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let image = MessageContent::Image(
        MediaDescriptor::new(
            MediaKind::Image,
            "image/png",
            1,
            MediaId::from_sha256([0x11; 32]),
        )
        .unwrap(),
    );
    let audio = MessageContent::Audio(
        MediaDescriptor::new(
            MediaKind::Audio,
            "audio/wav",
            1,
            MediaId::from_sha256([0x22; 32]),
        )
        .unwrap(),
    );
    let call = ToolCall {
        id: "call".into(),
        name: "custom".into(),
        arguments: "input".into(),
        kind: ToolCallKind::Freeform,
    };
    let tool = |name| {
        ToolDefinition::new(name, "Custom tool", serde_json::json!({"type":"object"}))
            .unwrap()
            .with_freeform(
                FreeformToolDefinition::new(FreeformFormat::Lark, "start: /.+/").unwrap(),
            )
    };
    let base = LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
    let requests = [
        LanguageRequest::new(vec![Message::user(vec![image.clone()]).unwrap()]).unwrap(),
        LanguageRequest::new(vec![Message::user(vec![audio]).unwrap()]).unwrap(),
        LanguageRequest::new(vec![
            Message::assistant(vec![MessageContent::ToolCall(ToolCall {
                arguments: "{}".into(),
                kind: ToolCallKind::Function,
                ..call.clone()
            })])
            .unwrap(),
            Message::tool_result("call", vec![image], false).unwrap(),
        ])
        .unwrap(),
        LanguageRequest::new(vec![
            Message::assistant(vec![MessageContent::ToolCall(call)]).unwrap(),
        ])
        .unwrap(),
        base.clone()
            .with_tools(vec![tool("custom")], rsi_ai_protocol::ToolChoice::Auto)
            .unwrap(),
    ];
    for request in requests {
        let failure = adapter
            .prepare(context("model"), "model".into(), request)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.kind(), rsi_ai_protocol::ErrorKind::Unsupported);
        assert_eq!(
            failure.dispatch_status(),
            rsi_ai_protocol::DispatchStatus::NotStarted
        );
    }
    adapter
        .validate_request(
            "model",
            &base
                .with_tools(vec![tool("apply_patch")], rsi_ai_protocol::ToolChoice::Auto)
                .unwrap(),
        )
        .unwrap();
}

#[test]
fn image_support_follows_the_exact_model_on_both_protocols() {
    use rsi_ai_protocol::{
        ImageToolResultCapability, ImageToolResultMode, MediaDescriptor, MediaId, MediaKind,
        MessageContent, ToolCall, ToolCallKind,
    };
    let image = MessageContent::Image(
        MediaDescriptor::new(
            MediaKind::Image,
            "image/png",
            1,
            MediaId::from_sha256([0x11; 32]),
        )
        .unwrap(),
    );
    let user = LanguageRequest::new(vec![Message::user(vec![image.clone()]).unwrap()]).unwrap();
    let tool = LanguageRequest::new(vec![
        Message::assistant(vec![MessageContent::ToolCall(ToolCall {
            id: "call".into(),
            name: "inspect".into(),
            arguments: "{}".into(),
            kind: ToolCallKind::Function,
        })])
        .unwrap(),
        Message::tool_result("call", vec![image.clone()], false).unwrap(),
    ])
    .unwrap();
    let assistant = LanguageRequest::new(vec![Message::assistant(vec![image]).unwrap()]).unwrap();
    for (protocol, projection) in [
        (
            DeepSeekProtocol::Responses,
            ImageToolResultMode::FunctionOutput,
        ),
        (
            DeepSeekProtocol::ChatCompletions,
            ImageToolResultMode::AdjacentUserMessage,
        ),
    ] {
        for (model, declared, images) in [
            ("deepseek-flash", None, true),
            ("deepseek-v4-pro", None, false),
            ("deepseek-flash-other", None, false),
            ("custom", Some(true), true),
            ("deepseek-flash", Some(false), false),
        ] {
            let mut config = DeepSeekConfig::official(protocol)
                .with_model_profile(
                    model,
                    LanguageModelLimits::new(128_000, 4096, 16384).unwrap(),
                )
                .unwrap();
            if let Some(enabled) = declared {
                config = config.with_image_input(model, enabled).unwrap();
            }
            let adapter = DeepSeekAdapter::new(config, Arc::new(ReqwestTransport::new().unwrap()));
            let expected = if images {
                ImageToolResultCapability::Yes(projection)
            } else {
                ImageToolResultCapability::No
            };
            assert_eq!(
                adapter.describe(model).unwrap().image_tool_result(),
                expected
            );
            for request in [&user, &tool] {
                let result = adapter.validate_request(model, request);
                if images {
                    result.unwrap();
                } else {
                    assert_eq!(
                        result.unwrap_err().dispatch_status(),
                        rsi_ai_protocol::DispatchStatus::NotStarted
                    );
                }
            }
            assert_eq!(
                adapter
                    .validate_request(model, &assistant)
                    .unwrap_err()
                    .kind(),
                rsi_ai_protocol::ErrorKind::Unsupported
            );
        }
    }
}

#[tokio::test]
async fn stateless_responses_rejects_remote_state_before_dispatch() {
    use rsi_ai_openai::{OpenAiConfig, OpenAiResponsesAdapter, ResponsesState};
    let config = OpenAiConfig::new("http://127.0.0.1:9")
        .unwrap()
        .with_model_profile(
            "model",
            LanguageModelLimits::new(128_000, 4096, 16384).unwrap(),
        )
        .unwrap()
        .with_responses_options(
            "/responses",
            ResponsesState::Stateless,
            rsi_ai_protocol::MessageRole::System,
        )
        .unwrap();
    let adapter = OpenAiResponsesAdapter::new(config, Arc::new(ReqwestTransport::new().unwrap()));
    let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
    let failure = adapter
        .prepare_deferred(context("model"), "model".into(), request.clone())
        .await
        .err()
        .unwrap();
    assert_eq!(failure.kind(), rsi_ai_protocol::ErrorKind::Unsupported);
    assert_eq!(
        failure.dispatch_status(),
        rsi_ai_protocol::DispatchStatus::NotStarted
    );
    let replay = request
        .with_extensions(vec![
            rsi_ai_protocol::ProviderExtension::new(
                "openai.responses.replay",
                0,
                serde_json::json!({"response_id":"old"}),
            )
            .unwrap(),
        ])
        .unwrap();
    let failure = adapter
        .prepare(context("model"), "model".into(), replay)
        .await
        .err()
        .unwrap();
    assert_eq!(failure.kind(), rsi_ai_protocol::ErrorKind::Unsupported);
    assert_eq!(
        failure.dispatch_status(),
        rsi_ai_protocol::DispatchStatus::NotStarted
    );
}

#[tokio::test]
async fn deepseek_defaults_to_stateless_responses_with_plain_reasoning() {
    let received = Arc::new(std::sync::Mutex::new(None));
    let capture = received.clone();
    let app = Router::new().route("/responses", post(move |axum::Json(body): axum::Json<serde_json::Value>| async move {
        *capture.lock().unwrap() = Some(body);
        concat!(
            "data: {\"type\":\"response.created\",\"sequence_number\":0}\n\n",
            "data: {\"type\":\"response.reasoning_text.delta\",\"item_id\":\"reason\",\"delta\":\"reasoning\",\"sequence_number\":1}\n\n",
            "data: {\"type\":\"response.reasoning_text.done\",\"item_id\":\"reason\",\"text\":\"reasoning\",\"sequence_number\":2}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"answer\",\"delta\":\"ok\",\"sequence_number\":3}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"stateless-id\",\"status\":\"completed\",\"usage\":{\"input_tokens\":2,\"output_tokens\":3}},\"sequence_number\":4}\n\n"
        )
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let adapter = DeepSeekAdapter::new(
        DeepSeekConfig::new(format!("http://{address}"), DeepSeekProtocol::Responses)
            .unwrap()
            .with_default_output_tokens("deepseek-v4-flash", 4096)
            .unwrap()
            .with_model_profile(
                "deepseek-v4-flash",
                LanguageModelLimits::new(128_000, 4096, 16384).unwrap(),
            )
            .unwrap(),
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let output = complete_language(
        &adapter,
        context("deepseek-v4-flash"),
        "deepseek-v4-flash",
        LanguageRequest::new(vec![
            Message::developer_text("Sampled context").unwrap(),
            Message::assistant(vec![rsi_ai_protocol::MessageContent::Reasoning {
                text: "prior plain reasoning".into(),
                evidence: None,
            }])
            .unwrap(),
            Message::user_text("hi").unwrap(),
        ])
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(output.visible_text(), "ok");
    assert!(output.replay.is_none());
    assert!(output.content.iter().any(|block| matches!(block, rsi_ai_protocol::ContentBlock::Reasoning { text, .. } if text == "reasoning")));
    let body = received.lock().unwrap().take().unwrap();
    assert_eq!(body["input"][0]["role"], "system");
    assert_eq!(
        body["input"][1],
        serde_json::json!({
            "type":"reasoning", "content":[{"type":"reasoning_text", "text":"prior plain reasoning"}]
        })
    );
    assert!(body.get("previous_response_id").is_none());
    assert!(body.get("background").is_none());
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn deepseek_uses_its_chat_path_and_requires_the_done_sentinel() {
    let received = Arc::new(std::sync::Mutex::new(None));
    let capture = received.clone();
    let app = Router::new().route(
        "/chat/completions",
        post(move |axum::Json(body): axum::Json<serde_json::Value>| async move {
            *capture.lock().unwrap() = Some(body);
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });

    let adapter = DeepSeekAdapter::new(
        DeepSeekConfig::new(
            format!("http://{address}"),
            DeepSeekProtocol::ChatCompletions,
        )
        .and_then(|config| {
            config
                .with_default_output_tokens("deepseek-chat", 4096)
                .unwrap()
                .with_model_profile(
                    "deepseek-chat",
                    LanguageModelLimits::new(128_000, 4_096, 16_384).expect("model limits"),
                )
        })
        .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );
    let output = complete_language(
        &adapter,
        context("deepseek-chat"),
        "deepseek-chat",
        LanguageRequest::new(vec![
            Message::system_text("Root instructions").unwrap(),
            Message::user_text("hi").unwrap(),
            Message::developer_text("Sampled time: 42").unwrap(),
        ])
        .expect("request"),
    )
    .await
    .expect("complete");
    assert_eq!(output.visible_text(), "ok");
    assert_eq!(
        received.lock().unwrap().as_ref().unwrap()["messages"],
        serde_json::json!([
            {"role":"system", "content":[{"type":"text", "text":"Root instructions"}]},
            {"role":"user", "content":[{"type":"text", "text":"hi"}]},
            {"role":"system", "content":[{"type":"text", "text":"Sampled time: 42"}]},
        ])
    );
}

#[tokio::test]
async fn deepseek_rejects_unsupported_settings_during_prepare() {
    let adapter = DeepSeekAdapter::new(
        DeepSeekConfig::new("http://127.0.0.1:9", DeepSeekProtocol::ChatCompletions)
            .and_then(|config| {
                config
                    .with_default_output_tokens("deepseek-reasoner", 4096)
                    .unwrap()
                    .with_model_profile(
                        "deepseek-reasoner",
                        LanguageModelLimits::new(128_000, 4_096, 16_384).expect("model limits"),
                    )
            })
            .expect("config"),
        Arc::new(ReqwestTransport::new().expect("transport")),
    );
    let request = LanguageRequest::new(vec![Message::user_text("hi").expect("message")])
        .expect("request")
        .with_settings(
            LanguageSettings::default()
                .with_reasoning_effort(ReasoningEffortId::new("high").unwrap()),
        )
        .expect("request settings");
    let error = complete_language(
        &adapter,
        context("deepseek-reasoner"),
        "deepseek-reasoner",
        request,
    )
    .await
    .expect_err("unsupported setting");
    let provider = error.provider_error().expect("provider failure");
    assert_eq!(provider.kind().code(), "provider.unsupported");
    assert!(provider.to_string().contains("reasoning effort"));
}

#[test]
fn output_default_fits_the_model_and_honors_explicit_overrides() {
    for protocol in [
        DeepSeekProtocol::Responses,
        DeepSeekProtocol::ChatCompletions,
    ] {
        let config = DeepSeekConfig::official(protocol)
            .with_model_profile(
                "model",
                LanguageModelLimits::new(1_000_000, 256_000, 256_000).unwrap(),
            )
            .unwrap()
            .with_model_profile(
                "small",
                LanguageModelLimits::new(128_000, 4096, 65_536).unwrap(),
            )
            .unwrap()
            .with_default_output_tokens("custom", 8192)
            .unwrap()
            .with_model_profile(
                "custom",
                LanguageModelLimits::new(128_000, 4096, 65_536).unwrap(),
            )
            .unwrap();
        let adapter = DeepSeekAdapter::new(config, Arc::new(ReqwestTransport::new().unwrap()));
        assert_eq!(
            adapter.describe("model").unwrap().review_calibration(),
            rsi_ai_protocol::ReviewCalibration::Strict
        );
        assert_eq!(
            adapter.describe("model").unwrap().default_output_tokens(),
            Some(256_000)
        );
        assert_eq!(
            adapter.describe("small").unwrap().default_output_tokens(),
            Some(65_536)
        );
        assert_eq!(
            adapter.describe("custom").unwrap().default_output_tokens(),
            Some(8192)
        );
    }
    assert!(
        DeepSeekConfig::default()
            .with_default_output_tokens("model", 65_537)
            .unwrap()
            .with_model_profile(
                "model",
                LanguageModelLimits::new(128_000, 4096, 65_536).unwrap()
            )
            .is_err()
    );
}

#[tokio::test]
async fn empty_eof_and_early_disconnect_are_retryable_but_invalid_json_is_not() {
    use rsi_ai_protocol::{DispatchStatus, ErrorKind};
    for protocol in [
        DeepSeekProtocol::Responses,
        DeepSeekProtocol::ChatCompletions,
    ] {
        let partial = if protocol == DeepSeekProtocol::Responses {
            "data: {\"type\":\"response.created\",\"sequence_number\":0}\n\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"answer\",\"delta\":\"partial\",\"sequence_number\":1}\n\n"
        } else {
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n"
        };
        for (body, expected) in [
            ("", ErrorKind::EmptyResponse),
            (partial, ErrorKind::Transport),
            ("data: not-json\n\n", ErrorKind::Protocol),
        ] {
            let path = if protocol == DeepSeekProtocol::Responses {
                "/responses"
            } else {
                "/chat/completions"
            };
            let app = Router::new().route(path, post(move || async move { body }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let adapter = DeepSeekAdapter::new(
                DeepSeekConfig::new(endpoint, protocol)
                    .unwrap()
                    .with_model_profile(
                        "model",
                        LanguageModelLimits::new(1_000_000, 256_000, 256_000).unwrap(),
                    )
                    .unwrap(),
                Arc::new(ReqwestTransport::new().unwrap()),
            );
            let error = complete_language(
                &adapter,
                context("model"),
                "model",
                LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap(),
            )
            .await
            .unwrap_err();
            let error = error.provider_error().unwrap();
            assert_eq!(error.kind(), expected, "{protocol:?}: {error}");
            assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
            server.abort();
            let _ = server.await;
        }
    }
}

#[tokio::test]
async fn retry_after_and_http_dispatch_evidence_survive_both_protocols() {
    use rsi_ai_protocol::{DispatchStatus, ErrorKind};
    for protocol in [
        DeepSeekProtocol::Responses,
        DeepSeekProtocol::ChatCompletions,
    ] {
        for status in [429, 503] {
            let path = if protocol == DeepSeekProtocol::Responses {
                "/responses"
            } else {
                "/chat/completions"
            };
            let app = Router::new().route(
                path,
                post(move || async move {
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        [("retry-after", "7")],
                        "busy",
                    )
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let adapter = DeepSeekAdapter::new(
                DeepSeekConfig::new(endpoint, protocol)
                    .unwrap()
                    .with_model_profile(
                        "model",
                        LanguageModelLimits::new(1_000_000, 256_000, 256_000).unwrap(),
                    )
                    .unwrap(),
                Arc::new(ReqwestTransport::new().unwrap()),
            );
            let error = complete_language(
                &adapter,
                context("model"),
                "model",
                LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap(),
            )
            .await
            .unwrap_err();
            let error = error.provider_error().unwrap();
            assert_eq!(
                error.kind(),
                if status == 429 {
                    ErrorKind::RateLimited
                } else {
                    ErrorKind::Server
                }
            );
            assert_eq!(error.status(), Some(status));
            assert_eq!(error.retry_after_ms(), Some(7000));
            assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
            server.abort();
            let _ = server.await;
        }
    }
}
