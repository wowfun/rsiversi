use rsi_ai_protocol::{
    AiError, ContentBlock, ContentDelta, ContentStart, DispatchStatus, ErrorKind, ErrorPhase,
    FinishReason, LanguageAssembler, LanguageAssemblyError, LanguageEvent, LanguageOutput,
    ProviderExtension, Source, TokenUsage, ToolCall, Warning,
};

fn usage() -> TokenUsage {
    TokenUsage::new(12, 7, Some(3), None, Some(2)).unwrap()
}

#[test]
fn language_events_reject_unknown_keys_before_reading_their_values() {
    let input = br#"{"type":"content_finished","index":0,"unknown":"#;
    let error = serde_json::from_slice::<LanguageEvent>(input).unwrap_err();
    assert!(error.is_data(), "{error}");
}

#[test]
fn content_starts_are_closed_objects_even_inside_a_tagged_packet() {
    use rsi_ai_protocol::portable::ControlResponse;
    for content in [
        r#"["text"]"#,
        "[1]",
        r#"{"type":0}"#,
        r#"{"type":"text","extra":"x"}"#,
        r#"{"type":"reasoning","id":null}"#,
        r#"{"type":"text","type":"text"}"#,
        r#"{"type":"tool_call","id":"call","name":"read"}"#,
        r#"{"type":"tool_call","id":"call","name":"read","kind":0}"#,
        r#"{"type":"tool_call","id":"call","name":"read","kind":{"function":null}}"#,
    ] {
        let packet = format!(
            r#"{{"op":"language","event":{{"type":"content_started","content":{content},"index":0}}}}"#
        );
        assert!(
            serde_json::from_str::<ContentStart>(content).is_err(),
            "{content}"
        );
        assert!(
            serde_json::from_str::<ControlResponse>(&packet).is_err(),
            "{content}"
        );
    }
    let tool = r#"{"name":"read","kind":"function","id":"call","type":"tool_call"}"#;
    assert!(matches!(
        serde_json::from_str::<ContentStart>(tool),
        Ok(ContentStart::ToolCall {
            kind: rsi_ai_protocol::ToolCallKind::Function,
            ..
        })
    ));
}

#[test]
fn language_event_fields_follow_the_tag_even_when_it_arrives_last() {
    let replay = ProviderExtension::new("fixture", 1, serde_json::json!({"x":123})).unwrap();
    for event in [
        LanguageEvent::ContentStarted {
            index: 1,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 1,
            delta: ContentDelta::Reasoning("hidden".into()),
        },
        LanguageEvent::ContentFinished { index: 1 },
        LanguageEvent::Source {
            source: Source {
                id: "ref".into(),
                title: None,
                url: None,
            },
        },
        LanguageEvent::Warning {
            warning: Warning {
                code: "limit".into(),
                message: "bounded text".into(),
            },
        },
        LanguageEvent::Usage { usage: usage() },
        LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: Some(replay.clone()),
        },
        LanguageEvent::Failed {
            error: AiError::new(
                ErrorKind::Server,
                ErrorPhase::Stream,
                DispatchStatus::Dispatched,
                "stopped",
            )
            .unwrap(),
            replay: Some(replay),
        },
    ] {
        let mut value = serde_json::to_value(&event).unwrap();
        let fields = value.as_object_mut().unwrap();
        let tag = fields.shift_remove("type").unwrap();
        fields.insert("type".into(), tag);
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<LanguageEvent>(&json).unwrap(), event);
        assert_eq!(
            serde_json::from_value::<LanguageEvent>(value).unwrap(),
            event
        );
    }
    for invalid in [
        r#"{"type":"content_finished","index":1,"index":2}"#,
        r#"{"type":"content_finished","index":1,"replay":null}"#,
        r#"{"index":1,"content":{"type":"text"},"type":"content_finished"}"#,
        r#"{"type":"content_started","index":1,"content":{"type":"text"},"delta":{"type":"text","value":"x"}}"#,
        r#"{"type":"content_started","index":0}"#,
        r#"{"type":"finished","reason":"stop","replay":null,"replay":null}"#,
        r#"{"type":"finished","reason":"stop","type":"finished"}"#,
        r#"{"type":"finished","reason":"stop","index":null}"#,
        r#"{"type":"finished","error":null}"#,
        r#"{"type":"finished","reason":{"stop":null}}"#,
        r#"{"type":"usage","usage":{"input_tokens":1,"output_tokens":2,"reasoning_tokens":3}}"#,
        r#"{"type":"stopped","reason":"stop"}"#,
        r#"{"type":{"finished":null},"reason":"stop"}"#,
        r#"{"type":6,"reason":"stop"}"#,
        r#"{"reason":"stop"}"#,
    ] {
        assert!(
            serde_json::from_str::<LanguageEvent>(invalid).is_err(),
            "{invalid}"
        );
    }
    assert_eq!(
        serde_json::from_str::<LanguageEvent>(r#"{"reason":"stop","type":"fini\u0073hed"}"#)
            .unwrap(),
        LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: None
        }
    );
}

#[test]
fn assembled_bytes_count_the_admitted_prefix_without_replay_or_rejected_runs() {
    use rsi_ai_protocol::{ContentDeltaKind, LanguageStreamValidator, ToolCallKind};

    let mut validator = LanguageStreamValidator::new();
    validator
        .push(&LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::ToolCall {
                id: "call".into(),
                name: "read".into(),
                kind: ToolCallKind::Function,
            },
        })
        .unwrap();
    assert!(
        validator
            .push_deltas(0, ContentDeltaKind::ToolArguments, &["drop", ""])
            .is_err()
    );
    // The same borrowed fragment can appear often enough to wrap a 32-bit sum.
    let shared = "x".repeat(65_536);
    let run = vec![shared.as_str(); 65_537];
    let err = validator
        .push_deltas(0, ContentDeltaKind::ToolArguments, &run)
        .unwrap_err();
    assert_eq!(err.code(), "stream.output_too_large");
    assert_eq!(validator.assembled_bytes(), "callread".len());
    let accepted = validator
        .push_deltas(0, ContentDeltaKind::ToolArguments, &["{", "}"])
        .unwrap();
    assert_eq!(accepted, 2);
    for event in [
        LanguageEvent::ContentFinished { index: 0 },
        LanguageEvent::Source {
            source: Source {
                id: "ref".into(),
                title: Some("文".into()),
                url: Some("https://example.test".into()),
            },
        },
        LanguageEvent::Warning {
            warning: Warning {
                code: "warn".into(),
                message: "details".into(),
            },
        },
        LanguageEvent::Usage { usage: usage() },
        LanguageEvent::Finished {
            reason: FinishReason::ToolCalls,
            replay: Some(ProviderExtension::new("fixture", 1, serde_json::json!({"x":1})).unwrap()),
        },
    ] {
        validator.push(&event).unwrap();
    }
    assert_eq!(
        validator.assembled_bytes(),
        "callread{}ref文https://example.testwarndetails".len()
    );
}

#[test]
fn token_limit_is_incomplete_for_empty_text_reasoning_and_tool_arguments() {
    for start in [
        None,
        Some(ContentStart::Text),
        Some(ContentStart::Reasoning),
        Some(ContentStart::ToolCall {
            id: "partial".into(),
            name: "write".into(),
            kind: rsi_ai_protocol::ToolCallKind::Function,
        }),
    ] {
        let mut assembler = LanguageAssembler::new();
        if let Some(start) = start {
            let delta = match &start {
                ContentStart::Text => ContentDelta::Text("partial text".into()),
                ContentStart::Reasoning => ContentDelta::Reasoning("partial thought".into()),
                ContentStart::ToolCall { .. } => {
                    ContentDelta::ToolArguments("{\"content\":\"unfinished".into())
                }
            };
            assembler
                .push(&LanguageEvent::ContentStarted {
                    index: 0,
                    content: start,
                })
                .unwrap();
            assembler
                .push(&LanguageEvent::ContentDelta { index: 0, delta })
                .unwrap();
            assembler
                .push(&LanguageEvent::ContentFinished { index: 0 })
                .unwrap();
        }
        assembler
            .push(&LanguageEvent::Usage { usage: usage() })
            .unwrap();
        assembler
            .push(&LanguageEvent::Finished {
                reason: FinishReason::MaxTokens,
                replay: None,
            })
            .unwrap();
        let LanguageAssemblyError::Incomplete { partial } = assembler.finish().unwrap_err() else {
            panic!("expected incomplete output")
        };
        assert_eq!(partial.usage, Some(usage()));
    }
    let mut open = LanguageAssembler::new();
    open.push(&LanguageEvent::ContentStarted {
        index: 0,
        content: ContentStart::Text,
    })
    .unwrap();
    assert_eq!(
        open.push(&LanguageEvent::Finished {
            reason: FinishReason::MaxTokens,
            replay: None
        })
        .map(|()| open.finish().unwrap_err().code().to_owned())
        .unwrap(),
        "stream.incomplete"
    );
}

#[test]
fn language_stream_bounds_and_validates_sources_and_warnings() {
    let mut invalid_source = LanguageAssembler::new();
    let error = invalid_source
        .push(&LanguageEvent::Source {
            source: Source {
                id: "source-1".to_owned(),
                title: Some("unsafe\0title".to_owned()),
                url: Some("https://example.test".to_owned()),
            },
        })
        .expect_err("unsafe source metadata");
    assert_eq!(error.code(), "stream.invalid_source");

    let mut invalid_warning = LanguageAssembler::new();
    let error = invalid_warning
        .push(&LanguageEvent::Warning {
            warning: Warning {
                code: "not a token".to_owned(),
                message: "warning".to_owned(),
            },
        })
        .expect_err("invalid warning code");
    assert_eq!(error.code(), "stream.invalid_warning");

    let mut too_many_sources = LanguageAssembler::new();
    for index in 0..256 {
        too_many_sources
            .push(&LanguageEvent::Source {
                source: Source {
                    id: format!("source-{index}"),
                    title: None,
                    url: None,
                },
            })
            .expect("source within count limit");
    }
    let error = too_many_sources
        .push(&LanguageEvent::Source {
            source: Source {
                id: "source-overflow".to_owned(),
                title: None,
                url: None,
            },
        })
        .expect_err("source count is bounded");
    assert_eq!(error.code(), "stream.too_many_sources");
}

#[test]
fn one_oversized_delta_reports_its_per_event_boundary() {
    let error = LanguageEvent::ContentDelta {
        index: 0,
        delta: ContentDelta::Text("x".repeat(rsi_ai_protocol::MAX_LANGUAGE_OUTPUT_BYTES + 1)),
    }
    .validate()
    .expect_err("one delta exceeds its individual bound");
    assert_eq!(error.code(), "stream.output_too_large");
    assert!(error.to_string().contains("per-event limit"));
}

#[test]
fn language_stream_assembles_interleaved_reasoning_text_and_tool_arguments() {
    let mut assembler = LanguageAssembler::new();
    let events = [
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Reasoning,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Reasoning("check ".to_owned()),
        },
        LanguageEvent::ContentStarted {
            index: 1,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 1,
            delta: ContentDelta::Text("done".to_owned()),
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Reasoning("facts".to_owned()),
        },
        LanguageEvent::ContentStarted {
            index: 2,
            content: ContentStart::ToolCall {
                id: "call-1".to_owned(),
                name: "lookup".to_owned(),
                kind: rsi_ai_protocol::ToolCallKind::Function,
            },
        },
        LanguageEvent::ContentDelta {
            index: 2,
            delta: ContentDelta::ToolArguments("{not-json".to_owned()),
        },
        LanguageEvent::ContentFinished { index: 0 },
        LanguageEvent::ContentFinished { index: 1 },
        LanguageEvent::ContentFinished { index: 2 },
        LanguageEvent::Usage { usage: usage() },
        LanguageEvent::Finished {
            reason: FinishReason::ToolCalls,
            replay: None,
        },
    ];

    for event in events {
        assembler.push(&event).expect("valid event");
    }

    assert_eq!(
        assembler.finish().expect("complete output"),
        LanguageOutput {
            content: vec![
                ContentBlock::Reasoning {
                    text: "check facts".to_owned(),
                },
                ContentBlock::Text {
                    text: "done".to_owned(),
                },
                ContentBlock::ToolCall(ToolCall {
                    id: "call-1".to_owned(),
                    name: "lookup".to_owned(),
                    arguments: "{not-json".to_owned(),
                    kind: rsi_ai_protocol::ToolCallKind::Function,
                }),
            ],
            finish_reason: FinishReason::ToolCalls,
            usage: Some(usage()),
            replay: None,
            warnings: Vec::new(),
            sources: Vec::new(),
        }
    );
}

#[test]
fn language_stream_rejects_out_of_order_or_post_terminal_events() {
    let mut missing_start = LanguageAssembler::new();
    let error = missing_start
        .push(&LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("orphan".to_owned()),
        })
        .expect_err("delta without start");
    assert_eq!(error.code(), "stream.content_not_started");

    let mut post_terminal = LanguageAssembler::new();
    for event in [
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("done".into()),
        },
        LanguageEvent::ContentFinished { index: 0 },
    ] {
        post_terminal.push(&event).unwrap();
    }
    post_terminal
        .push(&LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: None,
        })
        .expect("finish");
    let error = post_terminal
        .push(&LanguageEvent::Usage { usage: usage() })
        .expect_err("event after terminal");
    assert_eq!(error.code(), "stream.already_finished");
}

#[test]
fn language_stream_requires_every_block_to_close_before_terminal() {
    let mut assembler = LanguageAssembler::new();
    assembler
        .push(&LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        })
        .expect("start");
    let error = assembler
        .push(&LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: None,
        })
        .expect_err("open block");
    assert_eq!(error.code(), "stream.content_still_open");
}

#[test]
fn language_stream_requires_one_terminal_event() {
    let assembler = LanguageAssembler::new();
    let error = assembler.finish().expect_err("missing terminal");
    assert_eq!(error.code(), "stream.missing_finish");
}

#[test]
fn extension_weight_includes_the_wire_envelope_and_debug_hides_the_payload() {
    let value = serde_json::from_str::<serde_json::Value>(
        r#"{"signature":"opaque","key\"":[null,false,"世界\n",1.200e+17]}"#,
    )
    .unwrap();
    for version in [0, 9, 10, u32::MAX] {
        let extension = ProviderExtension::new("a\\b\"c", version, value.clone()).unwrap();
        let wire = serde_json::to_vec(&extension).unwrap();
        assert_eq!(extension.encoded_len(), wire.len());
        assert_eq!(
            serde_json::from_slice::<ProviderExtension>(&wire).unwrap(),
            extension
        );
        assert!(!format!("{extension:?}").contains("opaque"));
    }
    let wrap = |n| ProviderExtension::new("fixture", 1, serde_json::json!("x".repeat(n)));
    let room = rsi_ai_protocol::MAX_EXTENSION_BYTES - wrap(0).unwrap().encoded_len();
    assert_eq!(
        wrap(room).unwrap().encoded_len(),
        rsi_ai_protocol::MAX_EXTENSION_BYTES
    );
    assert_eq!(
        wrap(room + 1).unwrap_err().code(),
        "stream.extension_too_large"
    );
}

#[test]
fn provider_extensions_obey_the_shared_json_complexity_bound() {
    let mut value = serde_json::Value::Null;
    for _ in 0..=rsi_ai_protocol::MAX_JSON_DEPTH {
        value = serde_json::Value::Array(vec![value]);
    }

    let error = ProviderExtension::new("provider.test", 1, value)
        .expect_err("provider extensions use the shared JSON depth bound");
    assert_eq!(error.code(), "stream.invalid_extension");
}

#[test]
fn language_stream_preserves_content_index_order_when_blocks_finish_out_of_order() {
    let mut assembler = LanguageAssembler::new();
    for event in [
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Reasoning,
        },
        LanguageEvent::ContentStarted {
            index: 1,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Reasoning("first".to_owned()),
        },
        LanguageEvent::ContentDelta {
            index: 1,
            delta: ContentDelta::Text("second".to_owned()),
        },
        LanguageEvent::ContentFinished { index: 1 },
        LanguageEvent::ContentFinished { index: 0 },
        LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: None,
        },
    ] {
        assembler.push(&event).expect("valid interleaving");
    }

    assert_eq!(
        assembler.finish().expect("output").content,
        vec![
            ContentBlock::Reasoning {
                text: "first".to_owned(),
            },
            ContentBlock::Text {
                text: "second".to_owned(),
            },
        ]
    );
}

#[test]
fn provider_failure_is_terminal_and_exposes_validated_partial_output() {
    let mut assembler = LanguageAssembler::new();
    for event in [
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("partial".to_owned()),
        },
        LanguageEvent::ContentFinished { index: 0 },
        LanguageEvent::Failed {
            error: AiError::new(
                ErrorKind::Server,
                ErrorPhase::Stream,
                DispatchStatus::Dispatched,
                "provider stopped the stream",
            )
            .expect("bounded error"),
            replay: None,
        },
    ] {
        assembler.push(&event).expect("valid event");
    }

    let LanguageAssemblyError::Provider { error, partial } =
        assembler.finish().expect_err("provider failure")
    else {
        panic!("expected provider failure")
    };
    assert_eq!(error.kind(), ErrorKind::Server);
    assert_eq!(error.phase(), ErrorPhase::Stream);
    assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
    assert_eq!(error.safe_summary(), "provider stopped the stream");
    assert_eq!(
        partial.content,
        vec![ContentBlock::Text {
            text: "partial".to_owned(),
        }]
    );

    let error = assembler_after_failure_error();
    assert_eq!(error.code(), "stream.already_finished");
}

fn assembler_after_failure_error() -> rsi_ai_protocol::StreamError {
    let mut assembler = LanguageAssembler::new();
    assembler
        .push(&LanguageEvent::Failed {
            error: AiError::new(
                ErrorKind::Transport,
                ErrorPhase::FirstEvent,
                DispatchStatus::Unknown,
                "connection closed",
            )
            .expect("bounded error"),
            replay: None,
        })
        .expect("terminal failure");
    assembler
        .push(&LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: None,
        })
        .expect_err("second terminal")
}

#[test]
#[ignore = "report-only streamed text assembly cost; no timing threshold"]
fn report_streamed_assembler() {
    for count in [512, 2048, 8192] {
        let mut assembler = LanguageAssembler::new();
        assembler
            .push(&LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            })
            .unwrap();
        let event = LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("x".repeat(128)),
        };
        let started = std::time::Instant::now();
        for _ in 0..count {
            assembler.push(&event).unwrap();
        }
        std::hint::black_box(&assembler);
        eprintln!(
            "assembler events={count} retained_bytes={} elapsed_us={}",
            count * 128,
            started.elapsed().as_micros()
        );
    }
}

#[test]
fn assembler_preserves_escaped_text_metadata_and_replay() {
    let mut assembler = LanguageAssembler::new();
    for event in [
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("\u{0000}\n\"\\中文".repeat(1024)),
        },
        LanguageEvent::Warning {
            warning: Warning {
                code: "warning".into(),
                message: "\n\"\\".repeat(256),
            },
        },
        LanguageEvent::Source {
            source: Source {
                id: "source".into(),
                title: Some("中文".repeat(256)),
                url: None,
            },
        },
        LanguageEvent::Usage { usage: usage() },
        LanguageEvent::ContentFinished { index: 0 },
        LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: Some(
                ProviderExtension::new(
                    "fixture.replay",
                    0,
                    serde_json::json!({"data": "\"\\".repeat(1024)}),
                )
                .unwrap(),
            ),
        },
    ] {
        assembler.push(&event).unwrap();
    }
    let output = assembler.finish().unwrap();
    assert_eq!(
        output.content,
        [ContentBlock::Text {
            text: "\u{0000}\n\"\\中文".repeat(1024)
        }]
    );
    assert_eq!(output.warnings[0].message, "\n\"\\".repeat(256));
    assert_eq!(output.sources[0].title, Some("中文".repeat(256)));
    assert_eq!(output.replay.unwrap().value()["data"], "\"\\".repeat(1024));
}

#[test]
fn assembler_preserves_maximum_metadata_counts_and_usage() {
    let mut assembler = LanguageAssembler::new();
    for index in 0..rsi_ai_protocol::MAX_SOURCES {
        assembler
            .push(&LanguageEvent::Source {
                source: Source {
                    id: format!("source-{index}"),
                    title: None,
                    url: None,
                },
            })
            .unwrap();
    }
    for _ in 0..rsi_ai_protocol::MAX_WARNINGS {
        assembler
            .push(&LanguageEvent::Warning {
                warning: Warning {
                    code: "warning".into(),
                    message: "warning".into(),
                },
            })
            .unwrap();
    }
    let usage = TokenUsage::new(u64::MAX, 0, Some(u64::MAX), None, Some(0)).unwrap();
    assembler.push(&LanguageEvent::Usage { usage }).unwrap();
    assembler
        .push(&LanguageEvent::Finished {
            reason: FinishReason::Cancelled,
            replay: None,
        })
        .unwrap();
    let output = assembler.finish().unwrap();
    assert_eq!(output.sources.len(), rsi_ai_protocol::MAX_SOURCES);
    assert_eq!(output.warnings.len(), rsi_ai_protocol::MAX_WARNINGS);
    assert_eq!(output.usage, Some(usage));
}

#[test]
fn assembler_preserves_maximum_escaped_provider_failure() {
    let mut assembler = LanguageAssembler::new();
    let summary = "\"".repeat(rsi_ai_protocol::MAX_ERROR_SUMMARY_BYTES);
    assembler
        .push(&LanguageEvent::Failed {
            error: AiError::new(
                ErrorKind::Server,
                ErrorPhase::Stream,
                DispatchStatus::Dispatched,
                &summary,
            )
            .unwrap(),
            replay: None,
        })
        .unwrap();
    let LanguageAssemblyError::Provider { error, .. } = assembler.finish().unwrap_err() else {
        panic!("provider failure expected")
    };
    assert_eq!(error.safe_summary(), summary);
}

#[test]
fn packed_deltas_match_individual_events_and_leave_rejected_runs_out() {
    use rsi_ai_protocol::ContentDeltaKind::{Reasoning, Text, ToolArguments};

    let mut packed = LanguageAssembler::new();
    let mut individual = LanguageAssembler::new();
    let fragments = ["a", "中", "🙂"];
    let malformed = ["not accepted".to_owned(), String::new()];
    for (index, content, kind) in [
        (0, ContentStart::Text, Text),
        (1, ContentStart::Reasoning, Reasoning),
        (
            2,
            ContentStart::ToolCall {
                id: "call".into(),
                name: "save".into(),
                kind: rsi_ai_protocol::ToolCallKind::Freeform,
            },
            ToolArguments,
        ),
    ] {
        let open = LanguageEvent::ContentStarted { index, content };
        packed.push(&open).unwrap();
        individual.push(&open).unwrap();
        assert!(packed.push_deltas(index, kind, &malformed).is_err());
        assert!(packed.push_deltas(index, kind, &[] as &[&str]).is_err());
        assert!(packed.push_deltas(u32::MAX, kind, &fragments).is_err());
        let other = if kind == Text { Reasoning } else { Text };
        assert!(packed.push_deltas(index, other, &fragments).is_err());
        packed.push_deltas(index, kind, &fragments).unwrap();
        for text in &fragments {
            individual
                .push(&LanguageEvent::ContentDelta {
                    index,
                    delta: kind.delta((*text).to_owned()),
                })
                .unwrap();
        }
        let close = LanguageEvent::ContentFinished { index };
        packed.push(&close).unwrap();
        individual.push(&close).unwrap();
        assert!(packed.push_deltas(index, kind, &fragments).is_err());
    }
    let finish = LanguageEvent::Finished {
        reason: FinishReason::ToolCalls,
        replay: None,
    };
    packed.push(&finish).unwrap();
    individual.push(&finish).unwrap();
    assert!(packed.push_deltas(0, Text, &fragments).is_err());
    assert_eq!(packed.finish().unwrap(), individual.finish().unwrap());
}
