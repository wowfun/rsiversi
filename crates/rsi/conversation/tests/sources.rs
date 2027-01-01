use rsi_agent_session_protocol::{EffectId, SessionFact, SessionFactBody, TurnId, TurnOutcome};
use rsi_conversation::{
    FactField, FieldWindow, MAXIMUM_WINDOW_BYTES, SourceRef, ToolOutcome, select_field,
};
use rsi_tools_protocol::{ToolContent, ToolResult, ToolResultIdentity};
use serde::ser::SerializeSeq;
use serde_json::json;

#[test]
fn shell_command_source_is_raw_bounded_and_variant_checked() {
    let command = "printf '界\\n'\n\t# \"quoted\"\\path";
    let source = SourceRef {
        seq: 7,
        field: FactField::ToolCommand,
    };
    for (name, arguments) in [
        ("bash", json!({"command":command})),
        ("pwsh", json!({"command":command})),
        ("other", json!({"command":command})),
        ("bash", json!({"command":3})),
        ("pwsh", json!({"command":3})),
        ("bash", json!({})),
    ] {
        let fact = SessionFact::new(
            7,
            1,
            SessionFactBody::ToolIntent {
                turn_id: TurnId::new("turn").unwrap(),
                effect_id: EffectId::new("tool").unwrap(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: EffectId::new("model").unwrap(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                identity: ToolResultIdentity::new("owner", "invoke", "call", "a".repeat(64))
                    .unwrap(),
                name: name.into(),
                arguments: arguments.clone().try_into().unwrap(),
                approval: None,
                parallel_safe: false,
            },
        )
        .unwrap();
        assert!(select_field(&fact, SourceRef { seq: 8, ..source }).is_none());
        if matches!(name, "bash" | "pwsh")
            && arguments
                .get("command")
                .is_some_and(serde_json::Value::is_string)
        {
            let tool = rsi_conversation::ToolState::from_fact(&fact).unwrap();
            assert_eq!(
                tool.argument_summary.as_deref(),
                Some("printf '界\\n'  # \"quoted\"\\path")
            );
            let field = select_field(&fact, source).unwrap();
            for start in 0..=command.len() {
                assert_eq!(
                    field.window(start, 8).unwrap(),
                    FieldWindow::text(command, start, 8).unwrap()
                );
            }
        } else {
            assert!(select_field(&fact, source).is_none());
        }
    }
    let wire = serde_json::to_value(source).unwrap();
    assert_eq!(serde_json::from_value::<SourceRef>(wire).unwrap(), source);
    assert!(serde_json::from_value::<FactField>(json!({"kind":"tool_command","index":0})).is_err());
}

#[test]
fn dense_patch_evidence_fits_the_pretty_source_window() {
    use rsi_conversation::{ToolValuePath, select_tool_value_path};
    let mut evidence = json!({"version":1,"omitted":false,"diffs":[]});
    for effect in 0..2000 {
        evidence["diffs"]
            .as_array_mut()
            .unwrap()
            .push(json!({"effect":effect,"unified_diff":"x"}));
        if serde_json::to_vec(&evidence).unwrap().len() > 32 * 1024 {
            evidence["diffs"].as_array_mut().unwrap().pop();
            break;
        }
    }
    assert!(serde_json::to_vec(&evidence).unwrap().len() > 32 * 1024 - 64);
    let fact = SessionFact::new(
        7,
        1,
        SessionFactBody::ToolResult {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("patch").unwrap(),
            identity: ToolResultIdentity::new("owner", "invoke", "call", "a".repeat(64)).unwrap(),
            result: ToolResult::new(
                json!({"unrelated":"x".repeat(2 * 1024 * 1024), "evidence":evidence}),
                vec![],
                false,
            )
            .unwrap()
            .into(),
            conclusion: None,
        },
    )
    .unwrap();
    let source = SourceRef {
        seq: 7,
        field: FactField::ToolValue,
    };
    let path = ToolValuePath::new(vec!["evidence".into()]).unwrap();
    let window = select_tool_value_path(&fact, source, &path)
        .unwrap()
        .window(0, 96 * 1024)
        .unwrap();
    assert!(!window.more);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&window.text).unwrap(),
        evidence
    );
}

#[test]
fn tool_subfields_select_exact_values_without_unrelated_payloads() {
    use rsi_conversation::{ToolValuePath, select_tool_value_path};
    let fact = SessionFact::new(
        7,
        1,
        SessionFactBody::ToolResult {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("effect").unwrap(),
            identity: ToolResultIdentity::new("owner", "invoke", "call", "a".repeat(64)).unwrap(),
            result: ToolResult::new(
                json!({"large": "x".repeat(2 * 1024 * 1024),
            "evidence": {"diffs": [{"unified_diff": "-旧\n+新\n"}]}, "a/b": true}),
                vec![],
                false,
            )
            .unwrap()
            .into(),
            conclusion: None,
        },
    )
    .unwrap();
    let source = SourceRef {
        seq: 7,
        field: FactField::ToolValue,
    };
    let path = ToolValuePath::new(
        ["evidence", "diffs", "0", "unified_diff"]
            .map(str::to_owned)
            .into(),
    )
    .unwrap();
    let selected = select_tool_value_path(&fact, source, &path).unwrap();
    assert_eq!(selected.window(0, 64).unwrap().text, "-旧\n+新\n");
    for key in ["01", "+0", "-1", "18446744073709551616"] {
        let path = ToolValuePath::new(vec!["evidence".into(), "diffs".into(), key.into()]).unwrap();
        assert!(select_tool_value_path(&fact, source, &path).is_none());
    }
    assert!(select_tool_value_path(&fact, SourceRef { seq: 8, ..source }, &path).is_none());
    assert!(
        select_tool_value_path(
            &fact,
            SourceRef {
                field: FactField::ToolArguments,
                ..source
            },
            &path
        )
        .is_none()
    );
    let literal = ToolValuePath::new(vec!["a/b".into()]).unwrap();
    assert_eq!(
        select_tool_value_path(&fact, source, &literal)
            .unwrap()
            .window(0, 64)
            .unwrap()
            .text,
        "true"
    );
    for value in [
        json!([]),
        json!(vec!["x"; 9]),
        json!(["x".repeat(65)]),
        json!(vec!["x".repeat(64); 5]),
    ] {
        assert!(serde_json::from_value::<ToolValuePath>(value).is_err());
    }
}

#[test]
fn source_identity_is_lossless_and_its_wire_grammar_is_closed() {
    let source = SourceRef {
        seq: u64::MAX,
        field: FactField::ToolText { index: 7 },
    };
    let value = serde_json::to_value(source).unwrap();
    assert_eq!(value["seq"], u64::MAX.to_string());
    assert_eq!(serde_json::from_value::<SourceRef>(value).unwrap(), source);
    let wide = SourceRef {
        seq: 1,
        field: FactField::InputText { index: 65_536 },
    };
    assert_eq!(
        serde_json::from_value::<SourceRef>(serde_json::to_value(wide).unwrap()).unwrap(),
        wide
    );
    for value in [
        json!({"seq":1,"field":{"kind":"tool_value"}}),
        json!({"seq":"0","field":{"kind":"tool_value"}}),
        json!({"seq":"01","field":{"kind":"tool_value"}}),
        json!({"seq":"18446744073709551616","field":{"kind":"tool_value"}}),
        json!({"seq":"1","field":{"kind":"tool_value","path":"password"}}),
        json!({"seq":"1","field":{"kind":"tool_value","index":null}}),
        json!({"seq":"1","field":{"kind":"tool_value","index":0}}),
        json!({"seq":"1","field":{"kind":"raw","index":0}}),
        json!({"seq":"1","field":{"kind":"tool_text","index":65536}}),
    ] {
        assert!(
            serde_json::from_value::<SourceRef>(value.clone()).is_err(),
            "accepted unexpected source: {value}"
        );
    }
}

#[test]
fn exact_fact_and_content_kind_replace_numeric_field_aliasing() {
    let result = SessionFact::new(
        7,
        1,
        SessionFactBody::ToolResult {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("tool").unwrap(),
            identity: ToolResultIdentity::new("owner", "invoke", "call", "a".repeat(64)).unwrap(),
            result: ToolResult::new(
                json!({"exit_code":7}),
                vec![ToolContent::Text {
                    text: "exact output".into(),
                }],
                false,
            )
            .unwrap()
            .into(),
            conclusion: None,
        },
    )
    .unwrap();
    let text = SourceRef {
        seq: 7,
        field: FactField::ToolText { index: 0 },
    };
    assert_eq!(
        select_field(&result, text)
            .unwrap()
            .window(0, 64)
            .unwrap()
            .text,
        "exact output"
    );
    for source in [
        SourceRef { seq: 8, ..text },
        SourceRef {
            field: FactField::ToolArguments,
            ..text
        },
        SourceRef {
            field: FactField::InputText { index: 0 },
            ..text
        },
        SourceRef {
            field: FactField::ToolImage { index: 0 },
            ..text
        },
        SourceRef {
            field: FactField::ToolText { index: 1 },
            ..text
        },
    ] {
        assert!(select_field(&result, source).is_none());
    }
    let value = select_field(
        &result,
        SourceRef {
            field: FactField::ToolValue,
            ..text
        },
    )
    .unwrap()
    .window(0, 64)
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&value.text).unwrap(),
        json!({"exit_code":7})
    );
    let terminal = SessionFact::new(
        8,
        1,
        SessionFactBody::TurnTerminal {
            turn_id: TurnId::new("turn").unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    assert!(
        select_field(
            &terminal,
            SourceRef {
                seq: 8,
                field: FactField::ToolValue
            }
        )
        .is_none()
    );
    assert!(
        select_field(
            &terminal,
            SourceRef {
                seq: 8,
                field: FactField::TurnOutcome
            }
        )
        .is_some()
    );
}

#[test]
fn json_windows_match_exact_pretty_source_at_every_utf8_boundary() {
    let value = json!({"unicode":["a界😀e\u{301}","\n\t\\\""],"number":serde_json::from_str::<serde_json::Value>("1.0000000000000000000001").unwrap()});
    let whole = serde_json::to_string_pretty(&value).unwrap();
    for start in 0..whole.len() + 7 {
        for size in [4, 5, 7, 16, 32, MAXIMUM_WINDOW_BYTES] {
            assert_eq!(
                FieldWindow::json(&value, start, size).unwrap(),
                FieldWindow::text(&whole, start, size).unwrap(),
                "start={start} size={size}"
            );
        }
    }
    for size in [0, 1, 3, MAXIMUM_WINDOW_BYTES + 1] {
        assert!(FieldWindow::json(&value, 0, size).is_err());
    }
}

#[test]
fn large_json_window_stops_its_serializer_instead_of_allocating_the_whole_value() {
    struct Many(std::cell::Cell<usize>);
    impl serde::Serialize for Many {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut seq = serializer.serialize_seq(Some(1_000_000))?;
            for _ in 0..1_000_000 {
                self.0.set(self.0.get() + 1);
                seq.serialize_element("界😀")?;
            }
            seq.end()
        }
    }
    let many = Many(std::cell::Cell::new(0));
    let window = FieldWindow::json(&many, 1024, 128).unwrap();
    assert!(
        many.0.get() < 200,
        "serializer traversed beyond the requested window"
    );
    assert!(window.more);
    assert!(window.text.len() <= 128);
    assert_eq!(window.end - window.start, window.text.len());
    let value = json!({"large":"界😀".repeat(500_000)});
    let window = FieldWindow::json(&value, 1_000_000, MAXIMUM_WINDOW_BYTES).unwrap();
    assert!(window.more && window.text.len() <= MAXIMUM_WINDOW_BYTES);
    assert!(window.end > window.start);
}

#[test]
fn tool_and_process_failures_remain_distinct() {
    for (value, error, expected) in [
        (json!({"exit_code":0}), false, ToolOutcome::Completed),
        (json!({"exit_code":7}), false, ToolOutcome::ProcessFailed),
        (json!({"signal":9}), false, ToolOutcome::ProcessFailed),
        (json!({"signal":null}), false, ToolOutcome::Completed),
        (json!({"exit_code":0}), true, ToolOutcome::ToolFailed),
        (json!({"exit_code":7}), true, ToolOutcome::ToolFailed),
    ] {
        assert_eq!(
            ToolOutcome::from_result(&ToolResult::new(value, Vec::new(), error).unwrap()),
            expected
        );
    }
}

fn check_fields(body: SessionFactBody, fields: &[(FactField, &str)]) {
    let fact = SessionFact::new(9, 1, body).unwrap();
    for &(field, expected) in fields {
        let source = SourceRef { seq: 9, field };
        assert_eq!(
            serde_json::from_value::<SourceRef>(serde_json::to_value(source).unwrap()).unwrap(),
            source
        );
        let window = select_field(&fact, source)
            .unwrap()
            .window(0, 4096)
            .unwrap();
        assert!(
            window.text.contains(expected),
            "field={field:?}, actual={}",
            window.text
        );
        assert!(select_field(&fact, SourceRef { seq: 10, field }).is_none());
        let image = rsi_conversation::MediaSource::select(&fact, source);
        if matches!(
            field,
            FactField::InputImage { .. } | FactField::ToolImage { .. } | FactField::ImageOutput
        ) {
            let image = image.expect("exact image source");
            assert_eq!(image.source, source);
            assert_eq!(image.media, &media());
            assert_eq!(image.label(), "[Image · image/png · 1×1 · 7 bytes]");
        } else {
            assert!(image.is_none());
        }
        assert!(
            rsi_conversation::MediaSource::select(&fact, SourceRef { seq: 10, field }).is_none()
        );
    }
}
fn media() -> rsi_media_protocol::MediaRef {
    rsi_media_protocol::MediaRef::new(
        rsi_media_protocol::MediaId::new("d".repeat(64)).unwrap(),
        "image/png",
        7,
        1,
        1,
    )
    .unwrap()
}

#[test]
fn authored_input_detail_counts_hidden_blocks_and_skips_claim_coordinates() {
    let image = media();
    let msg = |role, content| json!({"role":role, "attribution":{"id":"plugin","source":{}}, "content":content});
    let fact: SessionFact = serde_json::from_value(json!({
        "seq":8, "timestamp_ms":1, "type":"step_inputs_prepared", "turn_id":"turn", "step_id":"step",
        "decision":{"kind":"enter","messages":[
            {"kind":"added","message":msg("developer",json!([{"type":"text","text":"guidance"}]))},
            {"kind":"claimed","claim":{"fact_seq":1,"ordinal":0}},
            {"kind":"replacement","claim":{"fact_seq":2,"ordinal":0},"message":msg("user", json!([{"type":"image","media":image},{"type":"text","text":"after image"}]))}
        ]}
    })).unwrap();
    let field = |field| select_field(&fact, SourceRef { seq: 8, field });
    assert!(
        matches!(field(FactField::InputImage {index:1}), Some(rsi_conversation::FieldValue::Media(found)) if found == &image)
    );
    assert_eq!(
        field(FactField::InputText { index: 2 })
            .unwrap()
            .window(0, 64)
            .unwrap()
            .text,
        "after image"
    );
    assert!(field(FactField::InputText { index: 1 }).is_none());
}

#[test]
fn input_sources_preserve_text_and_media_kinds() {
    use rsi_agent_session_protocol::{AgentMessageContent, InputMessageSource, MessageId, StepId};

    check_fields(
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: TurnId::new("turn").unwrap(),
            text: "original input".into(),
            model: None,
            sandbox: rsi_sandbox::SandboxMode::ReadOnly,
            require_approval: false,
        },
        &[(FactField::TurnInput, "original input")],
    );
    check_fields(
        SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            source: InputMessageSource::Human {
                attribution: None,
                message_id: MessageId::new("input").unwrap(),
            },
            content: vec![
                AgentMessageContent::Text {
                    text: "entered input".into(),
                },
                AgentMessageContent::Image {
                    presentation: None,
                    media: media(),
                },
            ],
        },
        &[
            (FactField::InputText { index: 0 }, "entered input"),
            (FactField::InputImage { index: 1 }, "image/png"),
        ],
    );
}

#[test]
fn empty_and_interleaved_model_blocks_have_exact_readable_fields() {
    use rsi_agent_session_protocol::{ModelAttemptBuilder, ModelEventPurpose};
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};
    let mut builder = ModelAttemptBuilder::new();
    for index in 0..3 {
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index,
                    content: if index == 0 {
                        ContentStart::Reasoning
                    } else {
                        ContentStart::Text
                    },
                },
            )
            .unwrap();
    }
    for (index, part) in [(2, "ab界"), (1, "other"), (2, "🤝c"), (2, "tail")] {
        builder
            .push(
                1,
                LanguageEvent::ContentDelta {
                    index,
                    delta: ContentDelta::Text(part.into()),
                },
            )
            .unwrap();
    }
    builder
        .push(
            2,
            LanguageEvent::Finished {
                reason: FinishReason::MaxTokens,
                replay: None,
            },
        )
        .unwrap();
    let attempt = builder.finish(true).unwrap();
    let fact = SessionFact::new(
        9,
        1,
        SessionFactBody::ModelAttemptSettled {
            purpose: ModelEventPurpose::Conversation,
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("model").unwrap(),
            attempt,
        },
    )
    .unwrap();
    let field = |field| select_field(&fact, SourceRef { seq: 9, field });
    let empty = field(FactField::ModelReasoning { index: 0 }).expect("started field");
    assert_eq!(
        empty.window(7, 4).unwrap(),
        FieldWindow::text("", 7, 4).unwrap()
    );
    assert!(field(FactField::ModelText { index: 0 }).is_none());
    assert!(field(FactField::ModelText { index: 3 }).is_none());
    for (index, expected) in [(1, "other"), (2, "ab界🤝ctail")] {
        let selected = field(FactField::ModelText { index }).unwrap();
        for start in (0..=expected.len()).chain([usize::MAX]) {
            for maximum in 4..=14 {
                assert_eq!(
                    selected.window(start, maximum).unwrap(),
                    FieldWindow::text(expected, start, maximum).unwrap()
                );
            }
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)] // One source matrix covers model content, errors and generated media.
fn model_sources_preserve_delta_failure_and_generated_image_kinds() {
    use rsi_ai_protocol::{
        AiError, ContentDelta, ContentStart, DispatchStatus, ErrorKind, ErrorPhase, LanguageEvent,
    };
    for (delta, field, text) in [
        (
            ContentDelta::Text("assistant".into()),
            FactField::ModelText { index: 0 },
            "assistant",
        ),
        (
            ContentDelta::Reasoning("reasoning".into()),
            FactField::ModelReasoning { index: 0 },
            "reasoning",
        ),
        (
            ContentDelta::ToolArguments("{\"command\":".into()),
            FactField::ModelToolArguments { index: 0 },
            "{\"command\":",
        ),
    ] {
        let fact = SessionFact::new(
            9,
            1,
            SessionFactBody::ModelAttemptSettled {
                purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                turn_id: TurnId::new("turn").unwrap(),
                effect_id: EffectId::new("model").unwrap(),
                attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    [
                        (
                            0,
                            LanguageEvent::ContentStarted {
                                index: 0,
                                content: match &delta {
                                    ContentDelta::Text(_) => ContentStart::Text,
                                    ContentDelta::Reasoning(_) => ContentStart::Reasoning,
                                    ContentDelta::ToolArguments(_) => ContentStart::ToolCall {
                                        id: "call".into(),
                                        name: "tool".into(),
                                        kind: rsi_ai_protocol::ToolCallKind::Function,
                                    },
                                },
                            },
                        ),
                        (1, LanguageEvent::ContentDelta { index: 0, delta }),
                        (
                            2,
                            LanguageEvent::Finished {
                                reason: rsi_ai_protocol::FinishReason::MaxTokens,
                                replay: None,
                            },
                        ),
                    ],
                    true,
                )
                .unwrap(),
            },
        )
        .unwrap();
        for candidate in [
            FactField::ModelText { index: 0 },
            FactField::ModelReasoning { index: 0 },
            FactField::ModelToolArguments { index: 0 },
        ] {
            let selected = select_field(
                &fact,
                SourceRef {
                    seq: 9,
                    field: candidate,
                },
            );
            assert_eq!(selected.is_some(), candidate == field);
            if let Some(value) = selected {
                assert_eq!(value.window(0, 64).unwrap().text, text);
            }
        }
    }
    check_fields(
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("model").unwrap(),
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                [(
                    0,
                    LanguageEvent::Failed {
                        error: AiError::new(
                            ErrorKind::Server,
                            ErrorPhase::Stream,
                            DispatchStatus::Dispatched,
                            "safe provider diagnostic",
                        )
                        .unwrap(),
                        replay: None,
                    },
                )],
                true,
            )
            .unwrap(),
        },
        &[(FactField::ModelFailure, "safe provider diagnostic")],
    );
    check_fields(
        SessionFactBody::ImageOutput {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("image").unwrap(),
            index: 0,
            media: media(),
        },
        &[(FactField::ImageOutput, "image/png")],
    );
}

#[test]
fn structured_sources_keep_rejected_arguments_and_redacted_provider_identity() {
    use rsi_agent_session_protocol::{ContributionId, ToolRejection};
    use rsi_ai_protocol::{AiCapability, PreparedCallSnapshot, RetryPolicy};
    let identity = ToolResultIdentity::new("owner", "invoke", "call", "a".repeat(64)).unwrap();
    let turn = TurnId::new("turn").unwrap();
    let effect = EffectId::new("tool").unwrap();
    check_fields(
        SessionFactBody::ToolIntent {
            origin: model_tool_origin(),

            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            identity: identity.clone(),
            name: "bash".into(),
            arguments: json!({"command":"exit 7"}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        &[
            (FactField::ToolArguments, "exit 7"),
            (FactField::ToolCommand, "exit 7"),
        ],
    );
    check_fields(
        SessionFactBody::ToolRejected {
            additional_contexts: Vec::new(),
            origin: model_tool_origin(),
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            identity: identity.clone(),
            name: "bash".into(),
            arguments: json!({"command":"never executed"}).try_into().unwrap(),
            rejection: ToolRejection::PolicyDenied {
                contribution_id: ContributionId::new("fixture.policy").unwrap(),
                reason: "plan mode denied".into(),
            },
        },
        &[
            (FactField::ToolArguments, "never executed"),
            (FactField::ToolCommand, "never executed"),
            (FactField::ToolRejection, "plan mode denied"),
        ],
    );
    check_fields(
        SessionFactBody::ToolResult {
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            identity,
            result: ToolResult::new(
                json!({}),
                vec![ToolContent::Image { media: media() }],
                false,
            )
            .unwrap()
            .into(),
            conclusion: None,
        },
        &[(FactField::ToolImage { index: 0 }, "image/png")],
    );
    let snapshot = PreparedCallSnapshot {
        language_settings: None,
        call_id: "call".into(),
        deployment_id: "fixture".into(),
        provider_family: "deepseek".into(),
        capability: AiCapability::Language,
        model: "fixture".into(),
        protocol: "openai-responses".into(),
        transport: "http".into(),
        endpoint_fingerprint: "sha256-fixture".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    };
    check_fields(
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            snapshot: snapshot.clone(),
        },
        &[(FactField::ModelSnapshot, "openai-responses")],
    );
    let snapshot = PreparedCallSnapshot {
        capability: AiCapability::Image,
        ..snapshot
    };
    check_fields(
        SessionFactBody::ImageIntent {
            turn_id: turn,
            effect_id: effect,
            snapshot,
        },
        &[(FactField::ModelSnapshot, "image")],
    );
}

fn model_tool_origin() -> rsi_agent_session_protocol::ToolOrigin {
    rsi_agent_session_protocol::ToolOrigin::Model {
        effect_id: EffectId::new("source-model").unwrap(),
    }
}
