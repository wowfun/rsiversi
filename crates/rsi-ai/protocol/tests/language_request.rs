use rsi_ai_protocol::{
    FreeformFormat, FreeformToolDefinition, HostedTool, LanguageModelLimits, LanguageModelProfiles,
    LanguageProfile, LanguageRequest, LanguageSettings, MAX_EXTENSION_BYTES,
    MAX_LANGUAGE_MEDIA_BYTES, MAX_LANGUAGE_MEDIA_OCCURRENCES, MAX_REQUEST_BYTES, MeasuredMessages,
    MediaDescriptor, MediaId, MediaKind, Message, MessageContent, ProviderExtension,
    ProviderExtensionFormat, ReasoningEffortId, ResponseFormat, ReviewCalibration, ToolCall,
    ToolCallKind, ToolChoice, ToolDefinition, validate_json_structure, validated_compact_json_fits,
    validated_compact_json_len,
};
use std::collections::BTreeMap;

#[test]
fn tool_result_allows_one_retention_notice_without_expanding_outer_message_limits() {
    let content = vec![
        MessageContent::Text {
            text: "bounded".into()
        };
        257
    ];
    let result = Message::tool_result("call", content.clone(), false).unwrap();
    let encoded = serde_json::to_value(&result).unwrap();
    let decoded: Message = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(decoded, result);
    assert!(Message::user(content.clone()).is_err());

    let mut too_many = content;
    too_many.push(MessageContent::Text {
        text: "extra".into(),
    });
    assert!(Message::tool_result("call", too_many, false).is_err());
    let mut encoded = encoded;
    let nested = encoded["content"][0]["content"]["content"]
        .as_array_mut()
        .unwrap();
    nested.push(nested[0].clone());
    assert!(serde_json::from_value::<Message>(encoded).is_err());
}

#[test]
fn composed_request_retentions_drop_on_a_small_stack_and_preserve_clone_ownership() {
    const CHILD: &str = "RSI_REQUEST_RETENTION_STACK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "composed_request_retentions_drop_on_a_small_stack_and_preserve_clone_ownership",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            struct Guard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut request =
                LanguageRequest::new(vec![Message::user_text("bounded ownership").unwrap()])
                    .unwrap();
            for _ in 0..8192 {
                request = request.with_retention(Guard(drops.clone()));
            }
            let earlier = request.clone();
            request = request.with_retention(Guard(drops.clone()));
            drop(request);
            assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
            drop(earlier);
            assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 8193);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn model_profiles_own_identifier_uniqueness_and_capacity_bounds() {
    let limits = LanguageModelLimits::new(128_000, 4_096, 16_384).expect("model limits");
    let profiles = LanguageModelProfiles::default()
        .with_profile("model-a", limits)
        .expect("first profile");

    assert_eq!(profiles.get("model-a"), Some(limits));
    assert_eq!(
        LanguageModelProfiles::try_from(BTreeMap::from([("model-a".to_owned(), limits)])).unwrap(),
        profiles
    );
    assert!(
        LanguageModelProfiles::try_from(BTreeMap::from([("line\nbreak".to_owned(), limits)]))
            .is_err()
    );
    assert_eq!(
        profiles
            .clone()
            .with_profile("model-a", limits)
            .expect_err("duplicate profile")
            .code(),
        "language_model_profiles.duplicate"
    );
    assert_eq!(
        profiles
            .with_profile("line\nbreak", limits)
            .expect_err("invalid model identifier")
            .code(),
        "language_model_profiles.invalid_id"
    );

    let mut full = LanguageModelProfiles::default();
    for index in 0..rsi_ai_protocol::MAX_LANGUAGE_MODEL_PROFILES {
        full = full
            .with_profile(format!("model-{index}"), limits)
            .expect("profile within capacity");
    }
    let mut bulk = full
        .iter()
        .map(|(key, limits)| (key.to_owned(), limits))
        .collect::<BTreeMap<_, _>>();
    bulk.insert("overflow".to_owned(), limits);
    assert_eq!(
        LanguageModelProfiles::try_from(bulk).unwrap_err().code(),
        "language_model_profiles.too_many"
    );
    assert_eq!(
        full.with_profile("overflow", limits)
            .expect_err("profile capacity")
            .code(),
        "language_model_profiles.too_many"
    );
}

#[test]
fn input_capacity_accounts_for_output_reserve_and_rejects_invalid_caps() {
    let profile = LanguageProfile::new(
        128_000,
        4_096,
        16_384,
        rsi_ai_protocol::ToolDialect::Responses,
        false,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    for (cap, capacity) in [
        (None, 123_904),
        (Some(1), 123_904),
        (Some(4_096), 123_904),
        (Some(8_192), 119_808),
        (Some(16_384), 111_616),
    ] {
        assert_eq!(profile.input_capacity_tokens(cap).unwrap(), capacity);
    }
    for cap in [0, 16_385, u32::MAX] {
        assert_eq!(
            profile.input_capacity_tokens(Some(cap)).unwrap_err().code(),
            "request.invalid_settings"
        );
    }
    let large = LanguageProfile::new(
        2_000_002,
        4_096,
        2_000_001,
        rsi_ai_protocol::ToolDialect::Responses,
        false,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    assert_eq!(
        large.input_capacity_tokens(Some(1_000_000)).unwrap(),
        1_000_002
    );
    assert!(large.input_capacity_tokens(Some(1_000_001)).is_err());
}
use serde_json::json;

fn image() -> MediaDescriptor {
    MediaDescriptor::new(
        MediaKind::Image,
        "image/png",
        68,
        MediaId::from_sha256([0xaa; 32]),
    )
    .expect("valid descriptor")
    .with_image_dimensions(1, 1)
    .expect("valid dimensions")
}

#[test]
fn freeform_tool_grammar_round_trips_without_removing_function_schema() {
    let tool = lookup().with_freeform(
        FreeformToolDefinition::new(FreeformFormat::Lark, "start: /.+/").expect("freeform grammar"),
    );
    let request = LanguageRequest::new(vec![Message::user_text("edit").expect("message")])
        .expect("request")
        .with_tools(vec![tool], ToolChoice::Auto)
        .expect("tools");
    let bytes = request.canonical_bytes().expect("canonical request");
    let decoded: LanguageRequest = serde_json::from_slice(&bytes).expect("decode request");
    let tool = &decoded.tools()[0];
    assert_eq!(tool.input_schema()["type"], "object");
    assert_eq!(
        tool.freeform().expect("freeform").format(),
        FreeformFormat::Lark
    );
    assert_eq!(tool.freeform().expect("freeform").grammar(), "start: /.+/");
}

#[test]
fn freeform_tool_grammar_is_bounded_at_construction() {
    let error = FreeformToolDefinition::new(
        FreeformFormat::Lark,
        "x".repeat(rsi_ai_protocol::MAX_FREEFORM_GRAMMAR_BYTES + 1),
    )
    .expect_err("oversized grammar");
    assert!(error.to_string().contains("freeform grammar"), "{error}");
}

#[test]
fn freeform_tool_grammar_counts_multibyte_text_as_utf8_bytes() {
    let error = FreeformToolDefinition::new(
        FreeformFormat::Lark,
        "é".repeat(rsi_ai_protocol::MAX_FREEFORM_GRAMMAR_BYTES / 2 + 1),
    )
    .expect_err("multibyte grammar exceeds the byte limit");
    assert!(error.to_string().contains("freeform grammar"), "{error}");
}

#[test]
fn aggregate_freeform_grammar_bound_counts_encoded_json_bytes() {
    let tools = (0..17)
        .map(|index| {
            ToolDefinition::new(format!("tool_{index}"), "", json!(true))
                .expect("tool")
                .with_freeform(
                    FreeformToolDefinition::new(
                        FreeformFormat::Lark,
                        "\n".repeat(rsi_ai_protocol::MAX_FREEFORM_GRAMMAR_BYTES),
                    )
                    .expect("individually bounded grammar"),
                )
        })
        .collect();
    let error = LanguageRequest::new(vec![Message::user_text("edit").expect("message")])
        .expect("request")
        .with_tools(tools, ToolChoice::Auto)
        .expect_err("encoded aggregate must remain bounded");
    assert_eq!(error.code(), "request.tool_schemas_too_large");
}

#[test]
fn language_model_limits_revalidate_relations_during_deserialization() {
    let error = serde_json::from_value::<LanguageModelLimits>(json!({
        "context_window_tokens": 1,
        "default_output_reserve_tokens": 10,
        "max_output_reserve_tokens": 20
    }))
    .expect_err("invalid relational limits must not deserialize");
    assert!(error.to_string().contains("token limits"), "{error}");
}

#[test]
fn language_profile_and_extension_formats_revalidate_during_deserialization() {
    let error = serde_json::from_value::<LanguageProfile>(json!({
        "context_window_tokens": 1,
        "default_output_reserve_tokens": 10,
        "max_output_reserve_tokens": 20,
        "tool_dialect": "responses",
        "supports_freeform_tools": true,
        "image_tool_result": {"support": "unknown"},
        "accepted_provider_extensions": [],
        "reasoning_efforts": {"supported":[],"default":null}
    }))
    .expect_err("invalid profile limits must not deserialize");
    assert!(error.to_string().contains("token limits"), "{error}");

    let error = serde_json::from_value::<ProviderExtensionFormat>(json!({
        "namespace": "not valid",
        "version": 1
    }))
    .expect_err("invalid extension namespace must not deserialize");
    assert!(error.to_string().contains("namespace"), "{error}");
}

#[test]
fn prepared_profiles_preserve_review_calibration_and_check_effort_and_extension_uniqueness() {
    let mut profile = json!({
        "context_window_tokens": 4096,
        "default_output_reserve_tokens": 128,
        "max_output_reserve_tokens": 512,
        "tool_dialect": "responses",
        "supports_freeform_tools": false,
        "image_tool_result": {"support": "unknown"},
        "accepted_provider_extensions": [
            {"namespace":"test", "version":1}, {"namespace":"test", "version":2}
        ],
        "reasoning_efforts": {"supported":["off","low"],"default":"low"}
    });
    let decoded: LanguageProfile = serde_json::from_value(profile.clone()).unwrap();
    assert_eq!(decoded.review_calibration(), ReviewCalibration::Standard);
    assert!(
        serde_json::to_value(&decoded)
            .unwrap()
            .get("review_calibration")
            .is_none()
    );
    let strict = decoded.with_review_calibration(ReviewCalibration::Strict);
    let wire = serde_json::to_value(&strict).unwrap();
    assert_eq!(wire["review_calibration"], "strict");
    assert_eq!(
        serde_json::from_value::<LanguageProfile>(wire).unwrap(),
        strict
    );
    let mut settings = json!({
        "requested_reasoning_effort":null,
        "effective_reasoning_effort":"low",
        "profile":profile
    });
    serde_json::from_value::<rsi_ai_protocol::PreparedLanguageSettings>(settings.clone()).unwrap();
    settings["effective_reasoning_effort"] = json!("off");
    assert!(serde_json::from_value::<rsi_ai_protocol::PreparedLanguageSettings>(settings).is_err());
    profile["accepted_provider_extensions"][1]["version"] = json!(1);
    let error = serde_json::from_value::<LanguageProfile>(profile).unwrap_err();
    assert!(error.to_string().contains("unique"));
}

#[test]
fn provider_extensions_are_closed_at_construction_and_decode() {
    assert!(ProviderExtension::new("not valid", 1, json!({"proof": true})).is_err());
    let error = serde_json::from_value::<ProviderExtension>(json!({
        "namespace": "not valid",
        "version": 1,
        "value": {"proof": true}
    }))
    .expect_err("a direct extension decode must validate its namespace");
    assert!(error.to_string().contains("namespace"), "{error}");
}

#[test]
fn provider_extension_bound_includes_its_complete_wire_envelope() {
    let error = ProviderExtension::new("fixture", 1, json!("x".repeat(MAX_EXTENSION_BYTES - 2)))
        .expect_err("a maximum-size value leaves no room for the extension envelope");
    assert_eq!(error.code(), "stream.extension_too_large");
}

fn call(id: &str) -> MessageContent {
    MessageContent::ToolCall(ToolCall {
        id: id.to_owned(),
        name: "lookup".to_owned(),
        arguments: "{}".to_owned(),
        kind: ToolCallKind::Function,
    })
}

#[test]
fn assistant_projection_keeps_visible_blocks_and_only_their_weight() {
    use std::borrow::Cow;
    let reasoning = || MessageContent::Reasoning {
        text: "private".into(),
        evidence: Some(ProviderExtension::new("fixture", 1, json!("signature")).unwrap()),
    };
    let text = || MessageContent::Text {
        text: "reply".into(),
    };
    let expected = Message::assistant(vec![text(), call("one")]).unwrap();
    let bytes = serde_json::to_vec(&expected).unwrap();
    for blocks in [
        vec![reasoning(), text(), call("one")],
        vec![text(), call("one"), reasoning()],
        vec![text(), reasoning(), call("one")],
        vec![
            reasoning(),
            reasoning(),
            text(),
            reasoning(),
            call("one"),
            reasoning(),
        ],
    ] {
        let mut original = Message::assistant(blocks).unwrap();
        let full = original.measure_retained().unwrap();
        assert!(full > bytes.len());
        for source in [Cow::Borrowed(&original), Cow::Owned(original.clone())] {
            let visible = Message::without_reasoning(source).unwrap();
            assert_eq!(*visible, expected);
            assert_eq!(serde_json::to_vec(&visible).unwrap(), bytes);
            assert_eq!(visible.encoded_len().unwrap(), bytes.len());
        }
        assert_eq!(serde_json::to_vec(&original).unwrap().len(), full);
    }
    let hidden = Message::assistant(vec![reasoning(), reasoning()]).unwrap();
    assert!(Message::without_reasoning(Cow::Owned(hidden)).is_none());
    assert!(matches!(
        Message::without_reasoning(Cow::Borrowed(&expected)),
        Some(Cow::Borrowed(_))
    ));
    let text = Message::user_text("plain").unwrap();
    let ptr = text.content().as_ptr();
    let visible = Message::without_reasoning(Cow::Owned(text)).unwrap();
    assert_eq!(visible.content().as_ptr(), ptr);
}

#[test]
fn tool_call_result_correlation_is_conversation_wide_and_unambiguous() {
    let error = LanguageRequest::new(vec![
        Message::assistant(vec![call("same")]).unwrap(),
        Message::assistant(vec![call("same")]).unwrap(),
    ])
    .expect_err("duplicate call ids");
    assert_eq!(error.code(), "request.duplicate_tool_call");

    let error = LanguageRequest::new(vec![
        Message::tool_result(
            "orphan",
            vec![MessageContent::Text {
                text: "result".to_owned(),
            }],
            false,
        )
        .unwrap(),
    ])
    .expect_err("orphan result");
    assert_eq!(error.code(), "request.orphan_tool_result");

    let result = || {
        Message::tool_result(
            "one",
            vec![MessageContent::Text {
                text: "result".to_owned(),
            }],
            false,
        )
        .unwrap()
    };
    let error = LanguageRequest::new(vec![
        Message::assistant(vec![call("one")]).unwrap(),
        result(),
        result(),
    ])
    .expect_err("duplicate results");
    assert_eq!(error.code(), "request.duplicate_tool_result");

    let error = LanguageRequest::new(vec![
        Message::tool_result(
            "later",
            vec![MessageContent::Text {
                text: "result".to_owned(),
            }],
            false,
        )
        .unwrap(),
        Message::assistant(vec![call("later")]).unwrap(),
    ])
    .expect_err("a result cannot precede its call");
    assert_eq!(error.code(), "request.orphan_tool_result");
}

#[test]
fn deserialization_enforces_tool_message_and_request_semantics() {
    let result = Message::tool_result(
        "one",
        vec![MessageContent::Text {
            text: "result".to_owned(),
        }],
        false,
    )
    .unwrap();
    let mut invalid_message = serde_json::to_value(&result).unwrap();
    let duplicate = invalid_message["content"][0].clone();
    invalid_message["content"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    assert!(serde_json::from_value::<Message>(invalid_message.clone()).is_err());

    let request =
        LanguageRequest::new(vec![Message::assistant(vec![call("one")]).unwrap(), result]).unwrap();
    let mut invalid_request = serde_json::to_value(request).unwrap();
    let mut malformed_message_request = invalid_request.clone();
    malformed_message_request["messages"][1] = invalid_message;
    let error = serde_json::from_value::<LanguageRequest>(malformed_message_request).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("a tool message must contain exactly one tool result")
    );
    invalid_request["messages"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    assert!(serde_json::from_value::<LanguageRequest>(invalid_request).is_err());
}

fn lookup() -> ToolDefinition {
    ToolDefinition::new(
        "lookup",
        "Read one value.",
        json!({
            "type": "object",
            "required": ["key"],
            "properties": {"key": {"type": "string"}},
            "additionalProperties": false
        }),
    )
    .expect("valid tool")
}

#[test]
fn rich_language_request_is_bounded_and_contains_only_media_descriptors() {
    let request = LanguageRequest::new(vec![
        Message::developer_text("Answer with one object.").expect("developer message"),
        Message::user(vec![
            MessageContent::Text {
                text: "Inspect this image.".to_owned(),
            },
            MessageContent::Image(image()),
        ])
        .expect("user message"),
    ])
    .expect("request")
    .with_tools(vec![lookup()], ToolChoice::Auto)
    .expect("tools")
    .with_hosted_tools(vec![HostedTool::WebSearch { max_uses: Some(3) }])
    .expect("hosted tools")
    .with_response_format(
        ResponseFormat::json_schema(
            "answer",
            Some("One answer object.".to_owned()),
            json!({
                "type": "object",
                "required": ["answer"],
                "properties": {"answer": {"type": "string"}},
                "additionalProperties": false
            }),
        )
        .expect("response format"),
    )
    .expect("structured request");

    let encoded = request.canonical_bytes().expect("canonical request");
    let text = String::from_utf8(encoded).expect("JSON UTF-8");
    assert!(text.contains("\"sha256\":\"aaaaaaaa"));
    assert!(!text.contains("base64"));
    assert!(!text.contains("data:"));
    assert!(!text.contains("file://"));
    assert!(!text.contains("/tmp/"));
}

fn media(kind: MediaKind, byte_len: u64) -> MediaDescriptor {
    let mime = match kind {
        MediaKind::Image => "image/png",
        MediaKind::Audio => "audio/wav",
    };
    MediaDescriptor::new(kind, mime, byte_len, MediaId::from_sha256([0xbb; 32]))
        .expect("media descriptor")
}

#[test]
fn invalid_block_kinds_and_nested_content_keep_their_exact_paths() {
    let wrong =
        Message::user(vec![MessageContent::Image(media(MediaKind::Audio, 10))]).unwrap_err();
    assert_eq!(wrong.field(), "message.content[0]");
    for block in [
        MessageContent::Text {
            text: "x\0y".into(),
        },
        MessageContent::Audio(media(MediaKind::Image, 10)),
    ] {
        let error =
            Message::tool_result("valid", vec![MessageContent::Image(image()), block], false)
                .unwrap_err();
        assert_eq!(error.code(), "message.invalid_content");
        assert_eq!(error.field(), "message.content[0].content[1]");
    }
    let error = Message::assistant(vec![MessageContent::ToolCall(ToolCall {
        id: "invalid id".into(),
        name: "x".into(),
        arguments: "{}".into(),
        kind: ToolCallKind::Function,
    })])
    .unwrap_err();
    assert_eq!(error.field(), "message.content[0]");
    assert!(error.to_string().contains("message.content[0].id"));
}

#[test]
fn language_request_bounds_media_occurrences_before_provider_io() {
    let exact = Message::user(
        (0..MAX_LANGUAGE_MEDIA_OCCURRENCES)
            .map(|_| MessageContent::Image(media(MediaKind::Image, 1)))
            .collect(),
    )
    .expect("per-message maximum equals aggregate media maximum");
    LanguageRequest::new(vec![exact]).expect("exact media occurrence limit");

    let overflow = LanguageRequest::new(vec![
        Message::user(
            (0..MAX_LANGUAGE_MEDIA_OCCURRENCES)
                .map(|_| MessageContent::Image(media(MediaKind::Image, 1)))
                .collect(),
        )
        .expect("full first message"),
        Message::user(vec![MessageContent::Image(media(MediaKind::Image, 1))])
            .expect("one extra media occurrence"),
    ])
    .expect_err("media occurrence overflow");
    assert_eq!(overflow.code(), "request.too_many_media");
}

#[test]
fn language_request_counts_media_nested_inside_tool_results() {
    let conversation = |direct_media| {
        vec![
            Message::user(
                (0..direct_media)
                    .map(|_| MessageContent::Image(media(MediaKind::Image, 1)))
                    .collect(),
            )
            .expect("direct media"),
            Message::assistant(vec![MessageContent::ToolCall(ToolCall {
                id: "call-1".to_owned(),
                name: "inspect".to_owned(),
                arguments: "{}".to_owned(),
                kind: ToolCallKind::Function,
            })])
            .expect("assistant tool call"),
            Message::tool_result(
                "call-1",
                vec![MessageContent::Image(media(MediaKind::Image, 1))],
                false,
            )
            .expect("image tool result"),
        ]
    };

    let request = LanguageRequest::new(conversation(MAX_LANGUAGE_MEDIA_OCCURRENCES - 1))
        .expect("nested image at exact aggregate limit");
    assert_eq!(request.unique_media_bytes(), 1);
    let wire = serde_json::to_value(&request).unwrap();
    assert!(wire.get("unique_media_bytes").is_none());
    let decoded = serde_json::from_value::<LanguageRequest>(wire).unwrap();
    assert_eq!(decoded.unique_media_bytes(), 1);
    let error = LanguageRequest::new(conversation(MAX_LANGUAGE_MEDIA_OCCURRENCES))
        .expect_err("nested image exceeds aggregate limit");
    assert_eq!(error.code(), "request.too_many_media");
}

#[test]
fn language_request_bounds_declared_media_bytes_with_checked_arithmetic() {
    let exact = LanguageRequest::new(vec![
        Message::user(vec![
            MessageContent::Audio(media(MediaKind::Audio, 128 * 1024 * 1024)),
            MessageContent::Audio(media(MediaKind::Audio, 128 * 1024 * 1024)),
        ])
        .expect("exact aggregate media bytes"),
    ])
    .expect("exact aggregate media bytes are admitted");
    assert_eq!(MAX_LANGUAGE_MEDIA_BYTES, 256 * 1024 * 1024);
    assert_eq!(exact.messages().len(), 1);
    assert_eq!(exact.unique_media_bytes(), 128 * 1024 * 1024);
    let distinct = LanguageRequest::new(vec![
        Message::user(vec![
            MessageContent::Audio(media(MediaKind::Audio, 3)),
            MessageContent::Image(media(MediaKind::Image, 3)),
        ])
        .unwrap(),
    ])
    .unwrap();
    assert_eq!(
        distinct.unique_media_bytes(),
        6,
        "the full descriptor identifies media"
    );

    let overflow = LanguageRequest::new(vec![
        Message::user(vec![
            MessageContent::Audio(media(MediaKind::Audio, 128 * 1024 * 1024)),
            MessageContent::Audio(media(MediaKind::Audio, 128 * 1024 * 1024)),
            MessageContent::Image(media(MediaKind::Image, 1)),
        ])
        .expect("individually valid media descriptors"),
    ])
    .expect_err("aggregate media byte overflow");
    assert_eq!(overflow.code(), "request.media_bytes_exceeded");
}

#[test]
fn request_rejects_duplicate_tool_names_before_provider_io() {
    let request =
        LanguageRequest::new(vec![Message::user_text("hello").expect("message")]).expect("request");
    let error = request
        .with_tools(vec![lookup(), lookup()], ToolChoice::Auto)
        .expect_err("duplicate tool names");
    assert_eq!(error.code(), "request.duplicate_tool");
    assert_eq!(error.field(), "tools");
}

#[test]
fn specific_choice_must_match_a_declared_name_at_the_ai_boundary() {
    let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
    for name in ["Lookup", "other", "_lookup", "lookup\n"] {
        let error = request
            .clone()
            .with_tools(vec![lookup()], ToolChoice::Specific(name.into()))
            .unwrap_err();
        assert_eq!(error.code(), "request.invalid_tool_choice");
        assert_eq!(error.field(), "tool_choice");
    }
    let name = format!("a.b-c_{}", "z".repeat(rsi_ai_protocol::MAX_ID_BYTES - 6));
    let tool = ToolDefinition::new(&name, "", json!(true)).unwrap();
    let request = request
        .with_tools(vec![tool], ToolChoice::Specific(name))
        .unwrap();
    let mut wire = serde_json::to_value(&request).unwrap();
    let decoded = serde_json::from_value::<LanguageRequest>(wire.clone()).unwrap();
    assert_eq!(decoded, request);
    wire["tools"][0]["name"] = json!("other");
    assert!(serde_json::from_value::<LanguageRequest>(wire).is_err());
}

#[test]
fn strict_response_names_follow_tool_grammar_and_the_ai_byte_limit() {
    let limit = "a".repeat(rsi_ai_protocol::MAX_ID_BYTES);
    let format = ResponseFormat::json_schema(&limit, None, json!(true)).unwrap();
    for name in ["", ".schema", "a/b", &format!("{limit}a")] {
        let error = ResponseFormat::json_schema(name, None, json!(true)).unwrap_err();
        assert_eq!(error.code(), "response_format.invalid_name");
        let mut wire = serde_json::to_value(&format).unwrap();
        wire["name"] = json!(name);
        assert!(serde_json::from_value::<ResponseFormat>(wire).is_err());
    }
}

#[test]
fn request_applies_narrower_ai_limits_to_imported_tool_definitions() {
    let request =
        LanguageRequest::new(vec![Message::user_text("hello").expect("message")]).expect("request");

    let tools_valid_ai_rejects = ToolDefinition::new(
        "a".repeat(rsi_tools_protocol::MAXIMUM_TOOL_IDENTIFIER_BYTES),
        "",
        serde_json::Value::Bool(true),
    )
    .expect("valid Tools definition");
    let error = request
        .clone()
        .with_tools(vec![tools_valid_ai_rejects], ToolChoice::Auto)
        .expect_err("AI owns the narrower provider-neutral name bound");
    assert_eq!(error.code(), "tool.invalid_name");

    let at_limit = ToolDefinition::new(
        "allowed",
        "",
        json!({"nodes": vec![serde_json::Value::Null; rsi_ai_protocol::MAX_JSON_NODES - 2]}),
    )
    .unwrap();
    request
        .clone()
        .with_tools(vec![at_limit], ToolChoice::Auto)
        .expect("exactly the AI node bound");

    let tools_valid_ai_rejects = ToolDefinition::new(
        "wide",
        "",
        json!({
            "nodes": vec![serde_json::Value::Null; rsi_ai_protocol::MAX_JSON_NODES - 1]
        }),
    )
    .expect("within the Tools JSON node bound");
    let error = request
        .with_tools(vec![tools_valid_ai_rejects], ToolChoice::Auto)
        .expect_err("AI owns its lower provider-neutral JSON node bound");
    assert_eq!(error.code(), "json.too_many_nodes");
}

#[test]
fn role_validation_rejects_reasoning_in_a_user_message() {
    let error = Message::user(vec![MessageContent::Reasoning {
        text: "private chain".to_owned(),
        evidence: None,
    }])
    .expect_err("reasoning is assistant-only");
    assert_eq!(error.code(), "message.invalid_content");
}

#[test]
fn response_schema_rejects_excessive_json_depth() {
    let mut schema = json!({"type": "string"});
    for _ in 0..=rsi_ai_protocol::MAX_JSON_DEPTH {
        schema = json!({"nested": schema});
    }
    let error =
        ResponseFormat::json_schema("too_deep", None, schema).expect_err("bounded JSON depth");
    assert_eq!(error.code(), "json.too_deep");
}

#[test]
fn admitted_nested_schema_canonicalizes_without_reapplying_envelope_depth() {
    let mut schema = json!({"type": "string"});
    for _ in 1..rsi_ai_protocol::MAX_JSON_DEPTH {
        schema = json!({"nested": schema});
    }
    let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()])
        .unwrap()
        .with_response_format(ResponseFormat::json_schema("nested", None, schema).unwrap())
        .unwrap();
    request.validate().unwrap();
    let bytes = request.canonical_bytes().unwrap();
    assert_eq!(bytes.len(), request.encoded_weight());
    let restored: LanguageRequest = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored.canonical_bytes().unwrap(), bytes);
}

#[test]
fn admitted_many_message_nodes_canonicalize_with_the_request_byte_bound() {
    let message = Message::user(vec![MessageContent::Text { text: "x".into() }; 256]).unwrap();
    let request = LanguageRequest::new(vec![message; 64]).unwrap();
    request.validate().unwrap();
    let bytes = request.canonical_bytes().unwrap();
    assert_eq!(bytes.len(), request.encoded_weight());
    let restored: LanguageRequest = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored.canonical_bytes().unwrap(), bytes);
}

#[test]
fn model_profile_cursor_is_exclusive_even_without_an_exact_key() {
    let mut profiles = LanguageModelProfiles::default();
    let limits = LanguageModelLimits::new(8192, 512, 1024).unwrap();
    for key in ["a", "c", "z"] {
        profiles.insert(key, limits).unwrap();
    }
    for (after, expected) in [
        (None, vec!["a", "c", "z"]),
        (Some("a"), vec!["c", "z"]),
        (Some("b"), vec!["c", "z"]),
        (Some("z"), vec![]),
    ] {
        assert_eq!(
            profiles
                .iter_after(after)
                .map(|(model, _)| model)
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn response_schema_reports_the_typed_json_node_limit() {
    let schema = json!({
        "nodes": vec![serde_json::Value::Null; rsi_ai_protocol::MAX_JSON_NODES]
    });
    let error = ResponseFormat::json_schema("too_many_nodes", None, schema)
        .expect_err("bounded JSON nodes");
    assert_eq!(error.code(), "json.too_many_nodes");
}

#[test]
fn compact_measurement_matches_the_parsed_number_spelling_and_escaped_utf8() {
    let mut text = (0..=127).map(char::from).collect::<String>();
    text.push_str("é树🚀\u{2028}");
    let quoted_bytes = serde_json::to_vec(&text).unwrap().len();
    assert_eq!(rsi_ai_protocol::json_escaped_str_len(&text), quoted_bytes);
    assert_eq!(
        text.chars()
            .map(rsi_ai_protocol::json_escaped_char_len)
            .sum::<usize>()
            + 2,
        quoted_bytes
    );
    let numbers: serde_json::Value = serde_json::from_str(
        "[-0,0,-2.5,18446744073709551616,-9223372036854775809,0.000000000000001,3.30,2.12e+70]",
    )
    .unwrap();
    let value = json!({(text.clone()): [numbers, text, null, false, true, {}, [], {"": ""}]});
    let expected = serde_json::to_vec(&value).unwrap().len();
    assert_eq!(validated_compact_json_len(&value).unwrap(), expected);
    for maximum in [0, expected - 1, expected, expected + 1, usize::MAX] {
        assert_eq!(
            validated_compact_json_fits(&value, maximum).unwrap(),
            maximum >= expected
        );
    }
}

#[test]
fn public_json_structure_validator_enforces_exact_depth_and_node_bounds() {
    fn require_standard_error<T: std::error::Error>() {}
    require_standard_error::<rsi_ai_protocol::JsonStructureError>();

    let mut exact_depth = serde_json::Value::Null;
    for _ in 0..rsi_ai_protocol::MAX_JSON_DEPTH {
        exact_depth = json!([exact_depth]);
    }
    validate_json_structure(&exact_depth).expect("exact depth");
    assert_eq!(
        validated_compact_json_len(&exact_depth).unwrap(),
        serde_json::to_vec(&exact_depth).unwrap().len()
    );
    let deep = json!([exact_depth]);
    assert_eq!(
        validate_json_structure(&deep).expect_err("depth overflow"),
        rsi_ai_protocol::JsonStructureError::TooDeep
    );
    assert_eq!(
        validated_compact_json_len(&deep).err(),
        validate_json_structure(&deep).err()
    );
    assert_eq!(
        validated_compact_json_fits(&deep, 0).err(),
        validate_json_structure(&deep).err()
    );

    let exact_nodes = json!(vec![
        serde_json::Value::Null;
        rsi_ai_protocol::MAX_JSON_NODES - 1
    ]);
    validate_json_structure(&exact_nodes).expect("array plus children equals node limit");
    assert_eq!(
        validated_compact_json_len(&exact_nodes).unwrap(),
        serde_json::to_vec(&exact_nodes).unwrap().len()
    );
    let wide = json!(vec![
        serde_json::Value::Null;
        rsi_ai_protocol::MAX_JSON_NODES
    ]);
    assert_eq!(
        validate_json_structure(&wide).expect_err("node overflow"),
        rsi_ai_protocol::JsonStructureError::TooManyNodes
    );
    assert_eq!(
        validated_compact_json_len(&wide).err(),
        validate_json_structure(&wide).err()
    );
    assert_eq!(
        validated_compact_json_fits(&wide, 0).err(),
        validate_json_structure(&wide).err()
    );
}

#[test]
fn language_settings_round_trip_in_the_canonical_request() {
    let settings = LanguageSettings::default()
        .with_max_output_tokens(4_096)
        .expect("token limit")
        .with_sampling(Some(0.25), Some(0.9))
        .expect("sampling")
        .with_seed(42)
        .with_stop(vec!["END".to_owned(), "STOP".to_owned()])
        .expect("stop sequences")
        .with_reasoning_effort(ReasoningEffortId::new("high").unwrap());
    let request = LanguageRequest::new(vec![Message::user_text("hello").expect("message")])
        .expect("request")
        .with_settings(settings.clone())
        .expect("settings");

    let encoded = request.canonical_bytes().expect("canonical request");
    let decoded: LanguageRequest = serde_json::from_slice(&encoded).expect("decode request");
    assert_eq!(decoded.settings(), &settings);
    assert_eq!(decoded.settings().max_output_tokens(), Some(4_096));
    assert_eq!(
        decoded.settings().reasoning_effort().cloned(),
        Some(ReasoningEffortId::new("high").unwrap())
    );
}

#[test]
fn language_settings_are_bounded_before_provider_io() {
    assert!(
        LanguageSettings::default()
            .with_max_output_tokens(0)
            .is_err()
    );
    assert!(
        LanguageSettings::default()
            .with_sampling(Some(f64::NAN), None)
            .is_err()
    );
    assert!(
        LanguageSettings::default()
            .with_sampling(None, Some(1.01))
            .is_err()
    );
    assert!(
        LanguageSettings::default()
            .with_stop(vec![String::new()])
            .is_err()
    );
    assert!(
        LanguageSettings::default()
            .with_stop((0..9).map(|index| format!("stop-{index}")).collect())
            .is_err()
    );
}

#[test]
fn language_settings_revalidate_during_deserialization() {
    let error = serde_json::from_value::<LanguageSettings>(json!({
        "max_output_tokens": 0,
        "temperature": null,
        "top_p": null,
        "seed": null,
        "stop": [],
        "reasoning_effort": null
    }))
    .expect_err("zero output tokens must not enter a typed setting");
    assert!(error.to_string().contains("generation settings"), "{error}");
}

#[test]
fn media_descriptor_revalidates_during_deserialization() {
    let error = serde_json::from_value::<MediaDescriptor>(json!({
        "kind": "image",
        "mime_type": "image/png",
        "byte_len": 0,
        "sha256": "a".repeat(64),
        "width": null,
        "height": null,
        "duration_ms": null
    }))
    .expect_err("empty media must not enter a typed descriptor");
    assert!(error.to_string().contains("media byte length"), "{error}");
}

#[test]
fn tool_definition_revalidates_during_deserialization() {
    let error = serde_json::from_value::<ToolDefinition>(json!({
        "name": "not a tool name",
        "description": "",
        "input_schema": true
    }))
    .expect_err("invalid tool names must not enter a typed definition");
    assert!(error.to_string().contains("tool name"), "{error}");
}

#[test]
fn response_format_revalidates_during_deserialization() {
    let error = serde_json::from_value::<ResponseFormat>(json!({
        "type": "json_schema",
        "name": "answer",
        "description": null,
        "schema": {"type": "string"},
        "strict": false
    }))
    .expect_err("non-strict schemas must not enter a typed response format");
    assert!(error.to_string().contains("must be strict"), "{error}");
}

#[test]
fn nested_language_dtos_reject_unknown_fields() {
    let request =
        LanguageRequest::new(vec![Message::user_text("hello").expect("message")]).expect("request");
    let mut value = serde_json::to_value(request).expect("request JSON");
    value["messages"][0]["content"][0]["content"]["unknown"] = json!(true);
    assert!(serde_json::from_value::<LanguageRequest>(value).is_err());

    let request =
        LanguageRequest::new(vec![Message::user_text("hello").expect("message")]).expect("request");
    let mut value = serde_json::to_value(request).expect("request JSON");
    value["tool_choice"]["unknown"] = json!(true);
    assert!(serde_json::from_value::<LanguageRequest>(value).is_err());
}

#[test]
fn deserialization_rejects_a_non_strict_response_schema() {
    let request = LanguageRequest::new(vec![Message::user_text("hello").expect("message")])
        .expect("request")
        .with_response_format(
            ResponseFormat::json_schema("answer", None, json!({"type":"string"}))
                .expect("response format"),
        )
        .expect("request");
    let mut value = serde_json::to_value(request).expect("request JSON");
    value["response_format"]["strict"] = json!(false);
    let error = serde_json::from_value::<LanguageRequest>(value)
        .expect_err("non-strict response format must fail at ingress");
    assert!(error.to_string().contains("must be strict"), "{error}");
}

#[test]
fn aggregate_request_size_is_enforced_at_construction() {
    let messages = (0..256)
        .map(|_| Message::user_text("x".repeat(65_536)).expect("bounded message"))
        .collect();
    let Err(error) = LanguageRequest::new(messages) else {
        panic!("aggregate request bound was not enforced");
    };
    assert_eq!(error.code(), "request.too_large");
}

#[test]
fn aggregate_request_size_is_rechecked_by_builders() {
    let request = LanguageRequest::new(vec![
        Message::user_text("x".repeat(MAX_REQUEST_BYTES - 200_000)).expect("bounded message"),
    ])
    .expect("base request remains below the aggregate limit");
    let error = request
        .with_extensions(vec![
            ProviderExtension::new("fixture", 1, json!("x".repeat(200_000))).unwrap(),
        ])
        .expect_err("builder must recheck the complete request size");
    assert_eq!(error.code(), "request.too_large");
}

#[test]
fn canonical_request_preserves_provider_extension_integers_above_two_to_the_53() {
    let extension: ProviderExtension = serde_json::from_str(
        r#"{"namespace":"fixture","version":1,"value":{"exact":9007199254740993}}"#,
    )
    .expect("exact extension");
    let request = LanguageRequest::new(vec![Message::user_text("hello").expect("message")])
        .expect("request")
        .with_extensions(vec![extension])
        .expect("extension");
    let encoded = request.canonical_bytes().expect("canonical request");
    let text = std::str::from_utf8(&encoded).expect("UTF-8 JSON");
    assert!(text.contains("9007199254740993"), "{text}");
    let restored: LanguageRequest = serde_json::from_slice(&encoded).expect("round trip");
    assert_eq!(restored.canonical_bytes().unwrap(), encoded);
}

#[test]
fn text_roles_and_mixed_messages_match_the_exact_request_encoding() {
    let controls: String = (1..=31).map(char::from).collect();
    let text = format!("{controls}你好🦀\\\"/");
    let part = MessageContent::Text { text: text.clone() };
    let mut messages = vec![
        Message::system_text(&text).unwrap(),
        Message::developer_text(&text).unwrap(),
        Message::user(vec![part.clone(), part.clone()]).unwrap(),
        Message::assistant(vec![part]).unwrap(),
        Message::user_text(text.repeat(2048)).unwrap(),
    ];
    for (index, message) in messages.iter_mut().enumerate() {
        let expected = serde_json::to_vec(message).unwrap().len();
        assert_eq!(message.encoded_len().unwrap(), expected);
        if index % 2 == 0 {
            assert_eq!(message.measure_retained().unwrap(), expected);
        }
    }
    let request = LanguageRequest::new(messages).unwrap();
    assert_eq!(
        request.encoded_weight(),
        request.canonical_bytes().unwrap().len()
    );
}

#[test]
fn retained_message_size_follows_the_blocks_and_replacements_use_their_own_size() {
    use std::borrow::Cow;

    let mut text = Message::user_text("a\\b\n\"界").unwrap();
    let original = text.clone();
    let expected = serde_json::to_vec(&text).unwrap();
    assert_eq!(text.measure_retained().unwrap(), expected.len());
    assert_eq!(text, original);
    assert_eq!(serde_json::to_vec(&text).unwrap(), expected);
    let mut forged = serde_json::to_value(&text).unwrap();
    forged["measured"] = 1.into();
    assert!(serde_json::from_value::<Message>(forged).is_err());

    let messages = vec![
        Cow::Borrowed(&text),
        Cow::Owned(text.clone()),
        Cow::Owned(original),
    ];
    let view = MeasuredMessages::new(messages).unwrap();
    assert_eq!(view.encoded_len(), 3 * expected.len() + 4);
    let replaced = view
        .try_replace(|_| Message::user_text("different text").map(Some))
        .unwrap();
    assert_eq!(
        replaced.encoded_len(),
        serde_json::to_vec(replaced.messages()).unwrap().len()
    );
    assert_eq!(MeasuredMessages::new(vec![]).unwrap().encoded_len(), 2);
}

#[test]
fn measured_messages_bind_their_weight_to_the_consumed_view() {
    use std::borrow::Cow;

    let text = Message::user_text("a\\b\n\"界").unwrap();
    let next = Message::user_text("continue").unwrap();
    let messages = vec![Cow::Borrowed(&text), Cow::Owned(next)];
    let expected = serde_json::to_vec(&messages).unwrap();
    let view = MeasuredMessages::new(messages).unwrap();
    assert_eq!(view.encoded_len(), expected.len());
    assert!(matches!(view.messages()[0], Cow::Borrowed(_)));
    let request = view
        .into_request(rsi_ai_protocol::LanguageRequestOptions::default())
        .unwrap();
    assert!(std::ptr::eq(
        request.messages()[0].content(),
        text.content()
    ));
    drop(text);
    assert_eq!(serde_json::to_vec(request.messages()).unwrap(), expected);
    assert_eq!(
        request.encoded_weight(),
        request.canonical_bytes().unwrap().len()
    );

    let orphan = Message::tool_result(
        "absent",
        vec![MessageContent::Text {
            text: "late".into(),
        }],
        false,
    )
    .unwrap();
    let view = MeasuredMessages::new(vec![Cow::Owned(orphan)]).unwrap();
    assert_eq!(
        view.into_request(rsi_ai_protocol::LanguageRequestOptions::default())
            .unwrap_err()
            .code(),
        "request.orphan_tool_result"
    );
}

#[test]
fn frozen_options_share_exact_complete_envelope_budget_and_wire() {
    use rsi_ai_protocol::LanguageRequestOptions;
    let tools = vec![
        ToolDefinition::new(
            "read",
            "quotes \" and Unicode 界",
            serde_json::json!({"type":"object", "properties":{"path":{"type":"string"}}}),
        )
        .unwrap(),
        ToolDefinition::new("free.text", "tab\tnewline\n", json!(false))
            .unwrap()
            .with_freeform(
                FreeformToolDefinition::new(FreeformFormat::Lark, "start: \"界\"\n").unwrap(),
            ),
    ];
    let settings = LanguageSettings::default()
        .with_max_output_tokens(8192)
        .unwrap()
        .with_optional_reasoning_effort(Some(ReasoningEffortId::new("high").unwrap()));
    let format = ResponseFormat::JsonSchema {
        name: "result".into(),
        description: None,
        schema: serde_json::json!({"type":"object"}),
        strict: true,
    };
    let hosted = vec![HostedTool::WebSearch { max_uses: Some(3) }];
    let extensions =
        vec![ProviderExtension::new("fixture", 1, json!({"opaque":"界\n\""})).unwrap()];
    let options = LanguageRequestOptions::new(
        tools.clone(),
        ToolChoice::Auto,
        hosted.clone(),
        format.clone(),
        settings.clone(),
        extensions.clone(),
    )
    .unwrap();
    let small = vec![Message::user_text("x").unwrap()];
    let request = LanguageRequest::new_with_options(small.clone(), options.clone()).unwrap();
    let chained = LanguageRequest::new(small.clone())
        .unwrap()
        .with_tools(tools, ToolChoice::Auto)
        .unwrap()
        .with_response_format(format)
        .unwrap()
        .with_settings(settings)
        .unwrap()
        .with_hosted_tools(hosted)
        .unwrap()
        .with_extensions(extensions)
        .unwrap();
    assert_eq!(request, chained);
    let wire = serde_json::to_value(&request).unwrap();
    assert_eq!(
        wire.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "messages",
            "tools",
            "tool_choice",
            "hosted_tools",
            "response_format",
            "settings",
            "extensions"
        ]
    );
    let message_bytes = serde_json::to_vec(&small).unwrap().len();
    let overhead = serde_json::to_vec(&request).unwrap().len() - message_bytes;
    assert_eq!(options.message_byte_budget() + overhead, MAX_REQUEST_BYTES);
    let text_len = options.message_byte_budget() - (message_bytes - 1);
    for extra in [0, 1] {
        // UTF-8, quote and backslash escaping must consume encoded bytes exactly.
        let prefix = "界\"\\\n";
        let prefix_bytes = serde_json::to_string(prefix).unwrap().len() - 2;
        let text = format!("{prefix}{}", "x".repeat(text_len - prefix_bytes + extra));
        let messages = vec![Message::user_text(text).unwrap()];
        let view = MeasuredMessages::new(messages.iter().map(std::borrow::Cow::Borrowed).collect())
            .unwrap();
        assert_eq!(view.encoded_len(), options.message_byte_budget() + extra);
        let measured = view.into_request(options.clone());
        let request = LanguageRequest::new_with_options(messages, options.clone());
        if extra == 0 {
            assert_eq!(measured.unwrap(), *request.as_ref().unwrap());
            assert_eq!(
                serde_json::to_vec(&request.unwrap()).unwrap().len(),
                MAX_REQUEST_BYTES
            );
        } else {
            assert_eq!(request.unwrap_err().code(), "request.too_large");
            assert_eq!(measured.unwrap_err().code(), "request.too_large");
        }
    }
}

#[test]
fn cached_request_weight_matches_wire_after_every_control_update_and_deserialization() {
    fn check(request: &LanguageRequest) {
        let expected = serde_json::to_vec(request).unwrap().len();
        assert_eq!(request.encoded_weight(), expected);
        assert_eq!(request.clone().encoded_weight(), expected);
    }
    let request =
        LanguageRequest::new(vec![Message::user_text("escaped \" 中文").unwrap()]).unwrap();
    check(&request);
    let original = request.clone();
    let request = request
        .with_tools(vec![lookup()], ToolChoice::Auto)
        .unwrap();
    check(&request);
    check(&original);
    let request = request
        .with_hosted_tools(vec![HostedTool::WebSearch { max_uses: Some(3) }])
        .unwrap();
    check(&request);
    let request = request
        .with_response_format(ResponseFormat::JsonSchema {
            name: "result".into(),
            description: None,
            schema: json!({"type":"object"}),
            strict: true,
        })
        .unwrap();
    check(&request);
    let request = request
        .with_extensions(vec![
            ProviderExtension::new("fixture.control", 0, json!({"escaped": "\n"})).unwrap(),
        ])
        .unwrap();
    check(&request);
    let request = request
        .with_settings(
            LanguageSettings::default()
                .with_max_output_tokens(42)
                .unwrap(),
        )
        .unwrap();
    check(&request);
    let restored: LanguageRequest =
        serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
    check(&restored);
    assert_eq!(request, restored);
    let retained = restored.with_retention(std::sync::Arc::new(()));
    check(&retained);
}

#[test]
fn cloned_validated_options_share_schema_storage_across_request_builds() {
    let options = rsi_ai_protocol::LanguageRequestOptions::new(
        vec![
            ToolDefinition::new(
                "test",
                "shared schema",
                serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}}),
            )
            .unwrap(),
        ],
        ToolChoice::Auto,
        vec![],
        rsi_ai_protocol::ResponseFormat::Text,
        LanguageSettings::default(),
        vec![],
    )
    .unwrap();
    let first = LanguageRequest::new_with_options(
        vec![Message::user_text("first").unwrap()],
        options.clone(),
    )
    .unwrap();
    let second =
        LanguageRequest::new_with_options(vec![Message::user_text("second").unwrap()], options)
            .unwrap();
    assert!(std::ptr::eq(
        first.tools().as_ptr(),
        second.tools().as_ptr()
    ));
    let decoded: LanguageRequest =
        serde_json::from_value(serde_json::to_value(&first).unwrap()).unwrap();
    assert_eq!(first, decoded);

    // R32: Equivalent nested tool schema objects in different key insertion orders produce
    // identical streaming `write_canonical` bytes and match `sort_all_objects` oracle!
    let schema_order_a: serde_json::Value = serde_json::from_str(
        r#"{"z_extra":false,"type":"object","properties":{"z":{"type":"integer"},"a":{"y":{"type":"boolean"},"b":{"type":"string"}}}}"#,
    )
    .unwrap();
    let schema_order_b: serde_json::Value = serde_json::from_str(
        r#"{"properties":{"a":{"b":{"type":"string"},"y":{"type":"boolean"}},"z":{"type":"integer"}},"type":"object","z_extra":false}"#,
    )
    .unwrap();
    let req_a = LanguageRequest::new(vec![Message::user_text("canonical order test").unwrap()])
        .unwrap()
        .with_tools(
            vec![ToolDefinition::new("probe", "desc", schema_order_a).unwrap()],
            ToolChoice::Auto,
        )
        .unwrap();
    let req_b = LanguageRequest::new(vec![Message::user_text("canonical order test").unwrap()])
        .unwrap()
        .with_tools(
            vec![ToolDefinition::new("probe", "desc", schema_order_b).unwrap()],
            ToolChoice::Auto,
        )
        .unwrap();
    let bytes_a = req_a.canonical_bytes().unwrap();
    let bytes_b = req_b.canonical_bytes().unwrap();
    assert_eq!(bytes_a, bytes_b);
    let mut streamed = Vec::new();
    assert_eq!(req_a.write_canonical(&mut streamed).unwrap(), bytes_a.len());
    assert_eq!(streamed, bytes_a);
    assert_eq!(req_a.encoded_weight(), streamed.len());
    let mut short = &mut [0_u8; 10][..];
    let error = req_a.write_canonical(&mut short).unwrap_err();
    assert_eq!(error.code(), "request.encoding");

    let mut oracle_val = serde_json::to_value(&req_a).unwrap();
    oracle_val.sort_all_objects();
    assert_eq!(bytes_a, serde_json::to_vec(&oracle_val).unwrap());
}

#[test]
fn fitting_a_cap_keeps_canonical_weight_and_retention_without_copying_messages() {
    let profile = LanguageProfile::new(
        22_000,
        4096,
        16_384,
        rsi_ai_protocol::ToolDialect::Responses,
        false,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    assert_eq!(profile.fitted_output_cap(16_384, 12_000), 7500);
    assert_eq!(profile.fitted_output_cap(800, 23_000), 800);
    assert_eq!(profile.fitted_output_cap(16_384, 23_000), 1024);
    let mut request =
        LanguageRequest::new(vec![Message::user_text("a".repeat(48_000)).unwrap()]).unwrap();
    assert!(!request.fit_output_cap(&profile));
    let mut request = request
        .with_settings(
            LanguageSettings::default()
                .with_max_output_tokens(16_384)
                .unwrap(),
        )
        .unwrap()
        .with_retention(());
    let ptr = request.messages().as_ptr();
    let shared = request.clone();
    assert!(!request.fit_output_cap(&profile));
    drop(shared);
    assert!(request.fit_output_cap(&profile));
    assert_eq!(ptr, request.messages().as_ptr());
    assert!(request.settings().max_output_tokens().unwrap() < 7500);
    assert_eq!(
        request.encoded_weight(),
        serde_json::to_vec(&request).unwrap().len()
    );
    assert!(!request.fit_output_cap(&profile));
    assert!(request.into_messages().is_err());
}
