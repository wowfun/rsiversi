use rsi_tools_protocol::{ToolContent, ToolOutputDeclaration, TypedToolOutput};
use serde::Serialize;
use serde_json::{Value, json};

fn declaration(schema: Value) -> ToolOutputDeclaration {
    ToolOutputDeclaration::new("example.result", 1, schema).unwrap()
}

#[test]
fn declaration_limit_includes_the_digest_and_escaped_schema() {
    use rsi_tools_protocol::MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES as LIMIT;

    let mut description = String::from("界\n\"");
    let measured = declaration(json!({"description": description})).encoded_len();
    description.push_str(&"x".repeat(LIMIT - measured));
    let exact = declaration(json!({"description": description}));
    assert_eq!(serde_json::to_vec(&exact).unwrap().len(), LIMIT);
    assert_eq!(exact.encoded_len(), LIMIT);
    description.push('x');
    assert!(
        ToolOutputDeclaration::new("example.result", 1, json!({"description": description}))
            .is_err()
    );
}

#[test]
fn object_comparisons_in_nested_unions_preserve_exclusivity_and_original_order() {
    let item = json!([{"z":1,"a":2}]);
    let canonical = json!([{"a":2,"z":1}]);
    for clause in [json!({"const":canonical}), json!({"enum":[null,canonical]})] {
        let contract = declaration(json!({
            "type":"object",
            "additionalProperties":{"items":{"oneOf":[{"type":"array"},clause]}}
        }));
        let value = json!({"list":[item]});
        let before = value.to_string();
        assert!(contract.validate_value(&value).is_err());
        assert_eq!(value.to_string(), before);
        contract
            .validate_value(&json!({"list":[[{"z":3,"a":2}]]}))
            .unwrap();
    }
}

#[test]
fn typed_output_checks_value_bounds_before_render_and_text_after_render() {
    let never = TypedToolOutput::new(declaration(json!(true)), |_: &Value| panic!("oversized"));
    let value = Value::String("x".repeat(rsi_tools_protocol::MAXIMUM_TOOL_JSON_BYTES));
    assert!(never.result(&value).is_err());
    let invalid = TypedToolOutput::new(declaration(json!(true)), |_: &Value| {
        vec![ToolContent::Text {
            text: "unsafe\0".into(),
        }]
    });
    assert!(invalid.result(&Value::Null).is_err());
}

#[test]
fn declaration_digest_is_order_independent_and_verified_at_decode() {
    let first = declaration(
        json!({"type":"object", "properties":{"z":{"type":"integer"},"a":{"type":"string"}}}),
    );
    let second = declaration(
        json!({"properties":{"a":{"type":"string"},"z":{"type":"integer"}}, "type":"object"}),
    );
    assert_eq!(first, second);
    let wire = serde_json::to_value(&first).unwrap();
    assert_eq!(
        serde_json::from_value::<ToolOutputDeclaration>(wire.clone()).unwrap(),
        first
    );
    let mut tampered = wire.clone();
    tampered["schema"]["properties"]["a"]["type"] = json!("boolean");
    assert!(serde_json::from_value::<ToolOutputDeclaration>(tampered).is_err());
    let mut extra = wire;
    extra["extra"] = json!(true);
    assert!(serde_json::from_value::<ToolOutputDeclaration>(extra).is_err());
    assert!(ToolOutputDeclaration::new("example.result", 0, json!({})).is_err());
}

#[test]
fn canonical_schema_digest_preserves_arrays_and_exact_number_text() {
    use sha2::{Digest as _, Sha256};
    let schema = serde_json::from_str(
        r#"{"type":"object","examples":[{"z":9007199254740993,"a":1.2300},{"b":2,"a":1}]}"#,
    )
    .unwrap();
    let declaration = declaration(schema);
    let expected =
        r#"{"examples":[{"a":1.2300,"z":9007199254740993},{"a":1,"b":2}],"type":"object"}"#;
    assert_eq!(
        serde_json::to_string(declaration.schema()).unwrap(),
        expected
    );
    assert_eq!(
        declaration.schema_digest(),
        format!("{:x}", Sha256::digest(expected.as_bytes()))
    );
}

#[test]
fn schemas_reject_resource_resolution_recursion_and_unbounded_shapes() {
    for schema in [
        json!({"$ref":"https://localhost/private"}),
        json!({"properties":{"secret":{"$ref":"#"}}}),
        json!({"pattern":"(a+)+$"}),
        json!({"allOf":[{},{}]}),
        json!({"not":{}}),
        json!({"oneOf":[]}),
        json!({"anyOf":[]}),
        json!({"type":"imaginary"}),
        json!({"type":["string","string"]}),
        json!({"required":["id","id"]}),
        json!({"enum":[]}),
        json!({"title":42}),
        json!({"examples":"not-an-array"}),
        json!({"description":"x".repeat(64 * 1024)}),
        json!({"enum":(0..1024).collect::<Vec<_>>()}),
    ] {
        assert!(ToolOutputDeclaration::new("test", 1, schema).is_err());
    }
    let mut deep = json!({});
    for _ in 0..33 {
        deep = json!({"items":deep});
    }
    assert!(ToolOutputDeclaration::new("test", 1, deep).is_err());
    // Admitted union combinators validate lazily on first value check.
    let union = declaration(json!({"oneOf":[{"type":"string"},{"type":"integer"}]}));
    union.validate_value(&json!("ok")).unwrap();
    union.validate_value(&json!(7)).unwrap();
    assert!(union.validate_value(&json!(true)).is_err());
    // Annotation data and user property names are not schema keywords.
    declaration(
        json!({"type":"object","properties":{"$ref":{"type":"string"}},"examples":[{"$ref":"data"}]}),
    );
}

#[derive(Serialize)]
struct Count {
    count: u32,
}

#[test]
fn author_helper_uses_one_value_and_rejects_mismatches_without_leaking_it() {
    let output = TypedToolOutput::new(
        declaration(json!({
            "type":"object", "properties":{"count":{"type":"integer"}},
            "required":["count"], "additionalProperties":false
        })),
        |value: &Count| {
            vec![ToolContent::Text {
                text: format!("Count: {}", value.count),
            }]
        },
    );
    let result = output.result(&Count { count: 7 }).unwrap();
    assert_eq!(result.value, json!({"count":7}));
    assert_eq!(
        result.content,
        vec![ToolContent::Text {
            text: "Count: 7".into()
        }]
    );
    assert!(!result.is_error);
    let error = output
        .declaration()
        .validate_value(&json!({"count":"private-secret"}))
        .unwrap_err();
    assert!(!error.to_string().contains("private-secret"));
    assert!(
        output
            .declaration()
            .validate_value(&json!({"count":1,"extra":true}))
            .is_err()
    );
    let wrong = TypedToolOutput::new(declaration(json!({"type":"string"})), |_: &Count| {
        panic!("invalid output must not render")
    });
    assert!(wrong.result(&Count { count: 7 }).is_err());
}

#[test]
fn portable_v4_roundtrips_declarations_and_spill_references() {
    use rsi_tools_protocol::{
        ToolDefinition,
        portable::{self, Definition, Response, Scheduling},
    };
    let output = declaration(json!({"type":"string"}));
    let response = Response::Description {
        tools: vec![Definition {
            definition: ToolDefinition::new("echo", "Echo", json!({"type":"object"})).unwrap(),
            output: Some(output.clone()),
            timeout_ms: 1000,
            scheduling: Scheduling::Exclusive,
            requires_full_access: true,
        }],
    };
    let Response::Description { tools } =
        portable::decode(&portable::encode(&response).unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(tools[0].output.as_ref(), Some(&output));
    assert_eq!(portable::VERSION, 4);
    assert!(tools[0].requires_full_access);
    assert!(!tools[0].definition.requires_full_access());
    assert!(
        serde_json::to_value(&tools[0].definition)
            .unwrap()
            .get("output")
            .is_none()
    );
    let result = rsi_tools_protocol::ToolResult::new(json!("ok"), vec![], false).unwrap();
    let wire = serde_json::to_value(&result).unwrap();
    assert_eq!(wire.as_object().unwrap().len(), 4);
    assert!(wire.get("output").is_none());
    let mut result = result;
    result
        .push_spill(rsi_spill::SpillRef {
            locator: rsi_spill::SpillLocator::new(
                &rsi_spill::SpillScope::new("session", "portable"),
                [7; 16],
            ),
            bytes: 100_000,
        })
        .unwrap();
    let expected = result.clone();
    let Response::Result { result } =
        portable::decode::<Response>(&portable::encode(&Response::Result { result }).unwrap())
            .unwrap()
    else {
        panic!("result frame")
    };
    assert_eq!(result, expected);
}

#[test]
fn result_changes_check_bounded_fields_before_replacement() {
    use rsi_tools_protocol::{MAXIMUM_TOOL_CONTENT_ITEMS, ToolResult};
    let mut result = ToolResult::new(json!({"answer": 42}), vec![], true).unwrap();
    let text = ToolContent::Text {
        text: "unchanged".into(),
    };
    result.replace_content(vec![text.clone()]).unwrap();
    assert!(
        result
            .replace_content(vec![ToolContent::Text {
                text: "bad\0".into()
            }])
            .is_err()
    );
    assert!(
        result
            .replace_content(vec![text.clone(); MAXIMUM_TOOL_CONTENT_ITEMS + 1])
            .is_err()
    );
    assert_eq!(result.content, [text]);
    let reference = rsi_spill::SpillRef {
        locator: rsi_spill::SpillLocator::new(
            &rsi_spill::SpillScope::new("session", "fixture"),
            [2; 16],
        ),
        bytes: 1,
    };
    for _ in 0..MAXIMUM_TOOL_CONTENT_ITEMS {
        result.push_spill(reference.clone()).unwrap();
    }
    assert!(result.push_spill(reference).is_err());
    assert_eq!(result.spills.len(), MAXIMUM_TOOL_CONTENT_ITEMS);
    assert_eq!(result.value, json!({"answer": 42}));
    let encoded = serde_json::to_vec(&result).unwrap();
    assert_eq!(
        serde_json::from_slice::<ToolResult>(&encoded).unwrap(),
        result
    );

    let mut invalid = result.into_fields();
    invalid.concludes_turn = true;
    let wire = serde_json::to_vec(&invalid).unwrap();
    assert!(ToolResult::try_from(invalid).is_err());
    assert!(serde_json::from_slice::<ToolResult>(&wire).is_err());
}

#[test]
fn tool_output_retains_bounded_metadata_separately_from_model_content() {
    use rsi_tools_protocol::{ToolOutput, ToolResult};

    let output =
        json!({"value":0,"content":[],"is_error":false,"metadata":{"ui":{"cwd":"nested dir"}}});
    let result = serde_json::from_value::<ToolOutput>(output.clone())
        .unwrap()
        .into_result()
        .unwrap();
    assert_eq!(result.metadata.as_deref(), Some(&output["metadata"]));
    assert!(result.content.is_empty());
    let mut wire = serde_json::to_value(&result).unwrap();
    assert_eq!(
        serde_json::from_value::<ToolResult>(wire.clone()).unwrap(),
        result
    );
    for invalid in [
        json!("scalar"),
        json!({"ui": "x".repeat(rsi_tools_protocol::MAXIMUM_TOOL_JSON_BYTES)}),
    ] {
        wire["metadata"] = invalid;
        assert!(serde_json::from_value::<ToolResult>(wire.clone()).is_err());
    }
    wire.as_object_mut().unwrap().remove("metadata");
    assert!(
        serde_json::from_value::<ToolResult>(wire)
            .unwrap()
            .metadata
            .is_none()
    );
}

#[test]
fn object_constants_and_enums_ignore_property_order_without_rewriting_output() {
    let original: Value = serde_json::from_str(r#"{"z":1,"a":{"z":2,"a":3}}"#).unwrap();
    for schema in [json!({"const":original}), json!({"enum":[original]})] {
        let contract = declaration(schema);
        contract.validate_value(&original).unwrap();
        let reordered: Value = serde_json::from_str(r#"{"a":{"a":3,"z":2},"z":1}"#).unwrap();
        contract.validate_value(&reordered).unwrap();
        assert!(
            contract
                .validate_value(&json!({"z":2,"a":{"z":2,"a":3}}))
                .is_err()
        );
        let output = TypedToolOutput::new(contract, |_: &Value| Vec::new());
        let result = output.result(&original).unwrap();
        assert_eq!(
            serde_json::to_string(&result.value).unwrap(),
            serde_json::to_string(&original).unwrap()
        );
    }
}
