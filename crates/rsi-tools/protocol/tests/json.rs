use rsi_tools_protocol::{
    FreeformFormat, FreeformToolDefinition, MAXIMUM_FREEFORM_GRAMMAR_BYTES,
    MAXIMUM_TOOL_DESCRIPTION_BYTES, MAXIMUM_TOOL_IDENTIFIER_BYTES, MAXIMUM_TOOL_JSON_BYTES,
    MAXIMUM_TOOL_JSON_DEPTH, MAXIMUM_TOOL_JSON_NODES, ToolArguments, ToolCall, ToolDefinition,
    ToolExecutionPolicy, ToolInvocation, ToolResult, ToolScheduling, parse_tool_arguments,
};
use serde_json::json;

#[test]
fn paged_tool_result_envelope_preserves_component_limits_and_escaping() {
    use rsi_tools_protocol::MAXIMUM_TOOL_TEXT_BYTES;
    let valid = json!({
        "value": "v".repeat(MAXIMUM_TOOL_JSON_BYTES - 2),
        "metadata": {"x": "m".repeat(MAXIMUM_TOOL_JSON_BYTES - 8)},
        "content": [{"type":"text", "text":"\n".repeat(MAXIMUM_TOOL_TEXT_BYTES)}],
        "is_error": false, "enforcement": []
    });
    let wire = serde_json::to_vec(&valid).unwrap();
    assert!(wire.len() > 16 * 1024 * 1024);
    assert!(wire.len() < 17 * 1024 * 1024);
    let decoded: ToolResult = serde_json::from_slice(&wire).unwrap();
    assert_eq!(
        serde_json::to_value(decoded).unwrap()["content"],
        valid["content"]
    );
    drop((valid, wire));
    for (field, value, diagnostic) in [
        (
            "value",
            json!("v".repeat(MAXIMUM_TOOL_JSON_BYTES - 1)),
            "tool canonical result",
        ),
        (
            "metadata",
            json!({"x":"m".repeat(MAXIMUM_TOOL_JSON_BYTES - 7)}),
            "tool metadata",
        ),
        (
            "content",
            json!([
                {"type":"text", "text":"\n".repeat(MAXIMUM_TOOL_TEXT_BYTES / 2)},
                {"type":"text", "text":"\n".repeat(MAXIMUM_TOOL_TEXT_BYTES / 2 + 1)}
            ]),
            "tool result text",
        ),
    ] {
        let mut invalid = json!({"value":null,"content":[],"is_error":false,"enforcement":[]});
        invalid[field] = value;
        let wire = serde_json::to_vec(&invalid).unwrap();
        assert!(wire.len() < 17 * 1024 * 1024);
        let error = serde_json::from_slice::<ToolResult>(&wire)
            .unwrap_err()
            .to_string();
        assert!(error.contains(diagnostic), "{error}");
    }
}

#[test]
fn full_access_requirement_is_trusted_registration_data_not_model_wire() {
    let definition = ToolDefinition::new("manage", "manage", true.into())
        .unwrap()
        .requiring_full_access();
    assert!(definition.requires_full_access());
    let wire = serde_json::to_value(&definition).unwrap();
    assert!(wire.get("requires_full_access").is_none());
    let decoded: ToolDefinition = serde_json::from_value(wire).unwrap();
    assert!(!decoded.requires_full_access());
}

#[test]
fn tool_scheduling_is_process_local_and_defaults_exclusive_on_decode() {
    for scheduling in [ToolScheduling::ParallelSafe, ToolScheduling::ExclusiveFinal] {
        let definition = ToolDefinition::new("read", "read", true.into())
            .unwrap()
            .with_scheduling(scheduling);
        let value = serde_json::to_value(&definition).unwrap();
        assert!(value.get("scheduling").is_none());
        let decoded: ToolDefinition = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.scheduling(), ToolScheduling::Exclusive);
    }
}

#[test]
fn strict_tool_arguments_reject_duplicate_keys_at_every_depth() {
    for text in [
        r#"{"a":1,"a":2}"#,
        r#"{"outer":{"a":1,"a":2}}"#,
        r#"[{"a":1,"a":2}]"#,
        r#"{"nested":[{"a":1,"\u0061":2}]}"#,
    ] {
        assert!(parse_tool_arguments(text).is_err(), "accepted {text}");
    }
    assert_eq!(
        parse_tool_arguments(r#"{"b":2,"a":[true,null]}"#).unwrap(),
        json!({"b": 2, "a": [true, null]})
    );
}

#[test]
fn strict_tool_arguments_enforce_depth_and_trailing_data() {
    let too_deep = format!(
        "{}0{}",
        "[".repeat(MAXIMUM_TOOL_JSON_DEPTH + 1),
        "]".repeat(MAXIMUM_TOOL_JSON_DEPTH + 1)
    );
    assert!(parse_tool_arguments(&too_deep).is_err());
    assert!(parse_tool_arguments("{} true").is_err());
}

#[test]
fn decimals_are_single_values_at_the_depth_and_node_limits() {
    let nested = format!(
        "{}1.25{}",
        "[".repeat(MAXIMUM_TOOL_JSON_DEPTH),
        "]".repeat(MAXIMUM_TOOL_JSON_DEPTH)
    );
    assert_eq!(parse_tool_arguments(&nested).unwrap().to_string(), nested);

    let mut wide = format!("[{}1.25]", "0,".repeat(MAXIMUM_TOOL_JSON_NODES - 2));
    assert_eq!(parse_tool_arguments(&wide).unwrap().to_string(), wide);
    wide.insert_str(1, "0,");
    assert!(parse_tool_arguments(&wide).is_err());
}

#[test]
fn arguments_preserve_number_spelling_and_bound_exponent_expansion() {
    let wire = r#"{"z":[-0.0,1.25e-2,1.00,18446744073709551615],"a":1E0}"#;
    let parsed = parse_tool_arguments(wire).unwrap();
    assert_eq!(
        parsed.to_string(),
        serde_json::from_str::<serde_json::Value>(wire)
            .unwrap()
            .to_string()
    );
    let mut text = format!(
        r#"[1e0,"{}"]"#,
        "x".repeat(MAXIMUM_TOOL_JSON_BYTES - r#"[1e+0,""]"#.len())
    );
    assert_eq!(
        parse_tool_arguments(&text).unwrap().to_string().len(),
        MAXIMUM_TOOL_JSON_BYTES
    );
    text.insert(6, 'x');
    assert_eq!(text.len(), MAXIMUM_TOOL_JSON_BYTES);
    assert!(parse_tool_arguments(&text).is_err());
}

#[test]
fn strict_tool_arguments_reject_out_of_range_integers_and_preserve_large_u64() {
    for text in ["18446744073709551616", "-9223372036854775809"] {
        assert!(
            parse_tool_arguments(text).is_err(),
            "accepted out-of-range integer {text}"
        );
    }
    assert_eq!(
        parse_tool_arguments("18446744073709551615").unwrap(),
        json!(u64::MAX)
    );
}

#[test]
fn strict_tool_arguments_reject_numbers_that_cannot_round_trip_exactly() {
    for text in ["1.0000000000000001", "18446744073709551617"] {
        assert!(
            parse_tool_arguments(text).is_err(),
            "accepted lossy number {text}"
        );
    }
    assert_eq!(
        parse_tool_arguments("9007199254740993").unwrap(),
        json!(9_007_199_254_740_993_u64)
    );
}

#[test]
fn request_digest_matches_sorted_json_and_preserves_call_order() {
    use sha2::{Digest as _, Sha256};

    for wire in [
        r#"{"z":0,"x":1,"ab":1.25,"a":-0.0,"y":[{"δ":null,"b":[2,1],"a":18446744073709551615}],"m":false}"#,
        r#"[true,null,{"a":"a\nb","b":"😃","c":"\"","d":1.00e+2}]"#,
        r#""plain text""#,
    ] {
        let call = ToolCall {
            id: "call".into(),
            name: "example.test_1-2".into(),
            arguments: parse_tool_arguments(wire).unwrap().try_into().unwrap(),
        };
        let original = call.arguments.to_string();
        let mut oracle = json!({"arguments": &call.arguments, "name": &call.name});
        oracle.sort_all_objects();
        let digest = Sha256::digest(serde_json::to_vec(&oracle).unwrap());
        let invocation = ToolInvocation::new("invoke", call).unwrap();
        assert_eq!(invocation.request_sha256(), format!("{digest:x}"));
        assert_eq!(invocation.call().arguments.to_string(), original);
    }
}

#[test]
fn request_identity_enforces_call_and_argument_bounds_excluding_the_envelope() {
    let invoke = |id: &str, name: &str, arguments: serde_json::Value| {
        ToolInvocation::new(
            "invoke",
            ToolCall {
                id: id.into(),
                name: name.into(),
                arguments: arguments.try_into()?,
            },
        )
    };
    assert!(
        invoke(
            "call",
            "tool",
            json!("x".repeat(MAXIMUM_TOOL_JSON_BYTES - 2))
        )
        .is_ok()
    );
    assert!(
        invoke(
            "call",
            "tool",
            json!("x".repeat(MAXIMUM_TOOL_JSON_BYTES - 1))
        )
        .is_err()
    );
    assert!(
        invoke(
            "call",
            "tool",
            serde_json::from_str("1.0000000000000001").unwrap()
        )
        .is_err()
    );
    assert!(invoke("call", "invalid\"", json!(null)).is_err());
    assert!(invoke("", "tool", json!(null)).is_err());
}

#[test]
fn invocation_binds_the_reviewed_call_and_detects_another_preparation() {
    let invoke = |id: &str, call: &str, text: &str| {
        ToolInvocation::from_json(id, call.into(), "echo".into(), text)
    };
    let wire = r#"{"b":1.25,"a":2}"#;
    let admitted = invoke("job", "call", wire).unwrap();
    assert!(invoke("", "call", wire).is_err());
    assert!(invoke("job", "call", r#"{"a":1,"a":2}"#).is_err());
    assert!(invoke("job", "call", "1.0000000000000001").is_err());
    assert!(admitted.clone().bind("invalid owner").is_err());
    let (call, identity) = admitted.clone().bind("owner").unwrap();
    let bound: &serde_json::Value = &call.arguments;
    let source: &serde_json::Value = &admitted.call().arguments;
    assert!(
        std::ptr::eq(bound, source),
        "provider copied admitted arguments"
    );
    assert_eq!(call.arguments.to_string(), wire);
    assert_eq!(identity.owner_id(), "owner");
    assert!(admitted.matches(&identity));
    assert!(
        invoke("job", "call", r#"{"a":2,"b":1.25}"#)
            .unwrap()
            .matches(&identity)
    );
    for changed in [
        invoke("other", "call", wire),
        invoke("job", "other", wire),
        invoke("job", "call", r#"{"b":1.25,"a":1}"#),
        ToolInvocation::from_json("job", "call".into(), "other".into(), wire),
    ] {
        assert!(!changed.unwrap().matches(&identity));
    }
}

#[test]
fn argument_decode_borrows_and_wire_admission_rechecks_bounds() {
    use ToolArguments;
    #[derive(serde::Deserialize)]
    struct Edit<'a> {
        text: &'a str,
    }
    let input = json!({"text":"revised"});
    let args = ToolArguments::try_from(input.clone()).unwrap();
    let edit: Edit<'_> = args.decode().unwrap();
    assert!(std::ptr::eq(edit.text, args["text"].as_str().unwrap()));
    let mut independent = args.clone().into_value();
    independent["text"] = json!("other");
    assert_eq!(serde_json::to_value(&args).unwrap(), input);
    let decoded = serde_json::from_value::<ToolArguments>(input).unwrap();
    assert_eq!(args, decoded);
    assert!(!std::ptr::eq(&raw const *args, &raw const *decoded));
    let too_big = json!("x".repeat(MAXIMUM_TOOL_JSON_BYTES - 1));
    assert!(serde_json::from_value::<ToolArguments>(too_big).is_err());
    let deep = (0..=MAXIMUM_TOOL_JSON_DEPTH).fold(serde_json::Value::Null, |inner, _| {
        serde_json::Value::Array(vec![inner])
    });
    assert!(serde_json::from_value::<ToolArguments>(deep).is_err());
}

#[test]
fn short_circuit_keeps_the_original_result_identity_and_exact_wire() {
    use rsi_tools_protocol::ToolResultIdentity;

    let original = ToolResultIdentity::new("owner", "effect", "call", "9".repeat(64)).unwrap();
    let decided = original.clone().with_short_circuit("hook").unwrap();
    assert_eq!(original.short_circuit_contribution(), None);
    assert_eq!(decided.short_circuit_contribution(), Some("hook"));
    assert_ne!(original, decided);
    let mut wire = json!({
        "owner_id": "owner",
        "invocation_id": "effect",
        "call_id": "call",
        "request_sha256": "9".repeat(64)
    });
    for identity in [original, decided] {
        if let Some(hook) = identity.short_circuit_contribution() {
            wire["short_circuit_contribution"] = json!(hook);
        }
        let bytes = serde_json::to_vec(&identity).unwrap();
        assert_eq!(bytes, serde_json::to_vec(&wire).unwrap());
        assert_eq!(
            serde_json::from_slice::<ToolResultIdentity>(&bytes).unwrap(),
            identity
        );
    }
    for key in [
        "owner_id",
        "invocation_id",
        "call_id",
        "request_sha256",
        "short_circuit_contribution",
        "extra",
    ] {
        let mut invalid = wire.clone();
        invalid[key] = json!("invalid identity");
        assert!(
            serde_json::from_value::<ToolResultIdentity>(invalid).is_err(),
            "{key}"
        );
    }
}

#[test]
fn durable_tool_result_deserialization_revalidates_text() {
    let value = json!({
        "value": null,
        "content": [{"type": "text", "text": "bad\u{0}"}],
        "is_error": false,
        "enforcement": []
    });
    assert!(
        serde_json::from_value::<ToolResult>(value)
            .unwrap_err()
            .to_string()
            .contains("tool result text")
    );
}

#[test]
fn durable_tool_result_rejects_noncanonical_enforcement_workspaces() {
    for workspace in [
        "relative/workspace",
        "/workspace/../escape",
        "/workspace/./child",
    ] {
        let value = json!({
            "value": null,
            "content": [],
            "is_error": false,
            "enforcement": [{
                "requested": "danger-full-access",
                "backend": {"kind": "unconfined"},
                "workspace": workspace,
                "filesystem": "unconfined",
                "scratch": "host",
                "network": "host"
            }]
        });
        assert!(
            serde_json::from_value::<ToolResult>(value).is_err(),
            "accepted noncanonical durable workspace {workspace:?}"
        );
    }
}

#[test]
fn tool_text_admission_and_display_use_the_same_ascii_rules() {
    use rsi_tools_protocol::{ToolContent, is_lossless_tool_text, safe_tool_chars, safe_tool_text};
    for code in 0..=127u8 {
        let c = char::from(code);
        let allowed = matches!(c, '\t' | '\r' | '\n' | ' '..='~');
        let text = format!("🦀{c}文\u{85}");
        let expected = if allowed {
            text.clone()
        } else {
            "🦀�文\u{85}".into()
        };
        assert_eq!(is_lossless_tool_text(text.as_bytes()), allowed);
        assert_eq!(safe_tool_text(text.as_bytes()), expected);
        assert_eq!(safe_tool_chars(&text).collect::<String>(), expected);
        let definition = ToolDefinition::new("check", &text, json!(true));
        let grammar = FreeformToolDefinition::new(FreeformFormat::Lark, &text);
        assert_eq!(definition.is_ok(), allowed, "description byte {code}");
        assert_eq!(grammar.is_ok(), allowed, "grammar byte {code}");
        if let Ok(definition) = definition {
            let freeform = definition.clone().with_freeform(grammar.unwrap());
            for tool in [definition, freeform] {
                assert_eq!(tool.encoded_len(), serde_json::to_vec(&tool).unwrap().len());
            }
        }
        let result = ToolResult::new(json!(null), vec![ToolContent::Text { text }], false);
        assert_eq!(result.is_ok(), allowed, "ASCII byte {code}");
    }
    assert!(!is_lossless_tool_text(b"ok\xff"));
    assert_eq!(safe_tool_text(b"ok\xff\x1b\n"), "ok��\n");
}

#[test]
fn model_facing_tool_text_rejects_terminal_escape_controls() {
    let value = json!({
        "value": null,
        "content": [{"type": "text", "text": "safe\u{1b}[31munsafe"}],
        "is_error": false,
        "enforcement": []
    });
    assert!(
        serde_json::from_value::<ToolResult>(value)
            .unwrap_err()
            .to_string()
            .contains("tool result text")
    );
}

#[test]
fn declaration_clones_share_payloads_and_keep_local_flags_independent() {
    let tool = ToolDefinition::new("parse", "Read JSON", json!({"type":"object"}))
        .unwrap()
        .with_freeform(FreeformToolDefinition::new(FreeformFormat::Lark, "start: WORD").unwrap());
    let other = tool.clone().requiring_full_access();
    assert!(!tool.requires_full_access());
    assert!(other.requires_full_access());
    assert!(std::ptr::eq(tool.input_schema(), other.input_schema()));
    assert!(std::ptr::eq(tool.description(), other.description()));
    assert!(std::ptr::eq(tool.name(), other.name()));
    assert!(std::ptr::eq(
        tool.freeform().unwrap().grammar(),
        other.freeform().unwrap().grammar()
    ));
    let wire = serde_json::to_value(other).unwrap();
    assert_eq!(
        wire,
        json!({
            "name":"parse", "description":"Read JSON", "input_schema":{"type":"object"},
            "freeform":{"format":"lark", "grammar":"start: WORD"}
        })
    );
    assert_eq!(
        serde_json::from_value::<ToolDefinition>(wire).unwrap(),
        tool
    );
}

#[test]
fn parsed_values_enforce_compact_limits_and_report_inexact_numbers_first() {
    use rsi_tools_protocol::validate_json;
    use serde_json::Value;
    let max_escaped = (MAXIMUM_TOOL_JSON_BYTES - 2) / 6;
    let check = |text| validate_json("value", &Value::String(text));
    check("\u{1f}".repeat(max_escaped)).unwrap();
    assert!(check("\u{1f}".repeat(max_escaped + 1)).is_err());
    check("x".repeat(max_escaped + 1)).unwrap();

    let inexact = serde_json::from_str("1.0000000000000001").unwrap();
    let invalid = Value::Array(vec![
        Value::String("x".repeat(MAXIMUM_TOOL_JSON_BYTES)),
        inexact,
    ]);
    assert!(
        validate_json("value", &invalid)
            .unwrap_err()
            .to_string()
            .contains("round-trip exactly")
    );
}

#[test]
fn admitted_sizes_follow_schema_values_and_the_current_quoted_grammar() {
    let schema = json!({"items": [true, null, {"description":"汉字\t\n\""}]});
    let bytes = serde_json::to_vec(&schema).unwrap().len();
    let definition = ToolDefinition::new("check", "", schema).unwrap();
    assert_eq!(definition.input_schema_nodes(), 6);
    assert_eq!(definition.encoded_schema_bytes(), bytes);
    let quoted = "start: \"中\" \n\t\\";
    let first = definition
        .with_freeform(FreeformToolDefinition::new(FreeformFormat::Lark, quoted).unwrap());
    let next = first
        .clone()
        .with_freeform(FreeformToolDefinition::new(FreeformFormat::Lark, "x").unwrap());
    assert_eq!(
        first.encoded_schema_bytes(),
        bytes + serde_json::to_vec(quoted).unwrap().len()
    );
    assert_eq!(next.encoded_schema_bytes(), bytes + 3);
    let decoded: ToolDefinition =
        serde_json::from_slice(&serde_json::to_vec(&first).unwrap()).unwrap();
    assert_eq!(decoded, first);
    for tool in [decoded, next] {
        assert_eq!(tool.encoded_len(), serde_json::to_vec(&tool).unwrap().len());
    }
    let boolean = ToolDefinition::new("check", "", json!(false)).unwrap();
    assert_eq!(
        (boolean.input_schema_nodes(), boolean.encoded_schema_bytes()),
        (1, 5)
    );
}

#[test]
fn typed_tool_definitions_enforce_json_structure_bounds() {
    let mut too_deep = serde_json::Value::Bool(true);
    for _ in 0..=MAXIMUM_TOOL_JSON_DEPTH {
        too_deep = json!({"nested": too_deep});
    }
    let too_many_nodes = json!({
        "nodes": vec![serde_json::Value::Null; MAXIMUM_TOOL_JSON_NODES]
    });
    for schema in [too_deep, too_many_nodes] {
        assert!(ToolDefinition::new("tool", "", schema.clone()).is_err());
        assert!(
            serde_json::from_value::<ToolDefinition>(json!({
                "name":"tool", "description":"", "input_schema":schema,
            }))
            .is_err()
        );
    }
}

#[test]
fn tool_definition_bounds_are_enforced_at_construction_and_decode() {
    for (name, description, schema) in [
        (String::new(), String::new(), json!(true)),
        ("bad name".into(), String::new(), json!(true)),
        (
            "x".repeat(MAXIMUM_TOOL_IDENTIFIER_BYTES + 1),
            String::new(),
            json!(true),
        ),
        ("tool".into(), "bad\u{1b}".into(), json!(true)),
        (
            "tool".into(),
            "x".repeat(MAXIMUM_TOOL_DESCRIPTION_BYTES + 1),
            json!(true),
        ),
        ("tool".into(), String::new(), json!([])),
        (
            "tool".into(),
            String::new(),
            json!({"padding":"x".repeat(MAXIMUM_TOOL_JSON_BYTES)}),
        ),
        (
            "tool".into(),
            String::new(),
            serde_json::from_str(r#"{"number":1.0000000000000001}"#).unwrap(),
        ),
    ] {
        assert!(ToolDefinition::new(&name, &description, schema.clone()).is_err());
        assert!(
            serde_json::from_value::<ToolDefinition>(json!({
                "name":name, "description":description, "input_schema":schema,
            }))
            .is_err()
        );
    }
}

#[test]
fn freeform_grammar_is_admitted_before_it_can_enter_a_definition() {
    for grammar in [
        String::new(),
        "bad\u{1b}".into(),
        "x".repeat(MAXIMUM_FREEFORM_GRAMMAR_BYTES + 1),
    ] {
        assert!(FreeformToolDefinition::new(FreeformFormat::Lark, &grammar).is_err());
        let wire = json!({"format":"lark", "grammar":grammar});
        assert!(serde_json::from_value::<FreeformToolDefinition>(wire.clone()).is_err());
        assert!(
            serde_json::from_value::<ToolDefinition>(json!({
                "name":"tool", "description":"", "input_schema":true, "freeform":wire,
            }))
            .is_err()
        );
    }
}

#[test]
fn definition_decode_is_closed_and_preserves_function_and_freeform_fields() {
    let wire = json!({
        "name":"tool", "description":"", "input_schema":false,
        "freeform":{"format":"lark", "grammar":"x".repeat(MAXIMUM_FREEFORM_GRAMMAR_BYTES)},
    });
    let definition: ToolDefinition = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&definition).unwrap(), wire);
    for field in ["scheduling", "program_role", "unknown"] {
        let mut invalid = wire.clone();
        invalid[field] = json!("untrusted");
        assert!(serde_json::from_value::<ToolDefinition>(invalid).is_err());
    }
    let mut invalid = wire;
    invalid["freeform"]["unknown"] = json!(true);
    assert!(serde_json::from_value::<ToolDefinition>(invalid).is_err());
}

#[test]
fn tool_deserialization_revalidates_calls_and_execution_policy() {
    assert!(
        serde_json::from_value::<ToolCall>(json!({
            "id": "x".repeat(MAXIMUM_TOOL_IDENTIFIER_BYTES + 1),
            "name": "tool",
            "arguments": null
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ToolExecutionPolicy>(json!({
            "mode": "workspace-write",
            "cwd": "relative",
            "workspace": "/workspace"
        }))
        .is_err()
    );
}

#[test]
fn only_the_issuer_can_bind_a_slot_to_one_admitted_input() {
    use rsi_tools_protocol::ToolArgumentIssuer;
    let owner = ToolArgumentIssuer::default();
    let peer = ToolArgumentIssuer::default();
    let slot = owner.proof(2);
    let mut call =
        ToolInvocation::from_json("job", "c".into(), "echo".into(), r#"{"x":1}"#).unwrap();
    let original = call.clone();
    assert!(!slot.matches(&call.call().arguments));
    owner.bind(2, &mut call);
    assert!(slot.matches(&call.call().arguments));
    assert!(!owner.proof(0).matches(&call.call().arguments));
    assert!(!peer.proof(2).matches(&call.call().arguments));
    assert!(!slot.matches(&original.call().arguments));
    assert_eq!(call.call(), original.call());
    assert_eq!(call.request_sha256(), original.request_sha256());
    let wire = serde_json::to_string(call.call()).unwrap();
    assert_eq!(wire, serde_json::to_string(original.call()).unwrap());
    let restored: ToolCall = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored, *call.call());
    assert!(!slot.matches(&restored.arguments));
    let (bound, _) = call.bind("owner").unwrap();
    assert!(slot.matches(&bound.arguments));
    assert_eq!(bound.arguments.into_value(), json!({"x":1}));
}
