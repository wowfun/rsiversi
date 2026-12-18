use rsi_acp_protocol::{
    Error, FrameDecoder, MAX_FRAME_BYTES, decode, validate_permission, validate_prompt,
    validate_session_setup,
};
use serde_json::json;

#[test]
fn setup_and_list_share_the_utf8_working_directory_limit() {
    use rsi_acp_protocol::validate_list;
    let mut cwd = std::env::current_dir()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    cwd.push(std::path::MAIN_SEPARATOR);
    cwd.push('界');
    cwd.push_str(&"x".repeat(rsi_acp_protocol::MAX_CWD_BYTES - cwd.len()));
    let exact = json!({"cwd":cwd,"mcpServers":[]});
    validate_session_setup(&exact, false).unwrap();
    validate_list(&exact).unwrap();
    cwd.push('x');
    let oversized = json!({"cwd":cwd,"mcpServers":[]});
    assert!(validate_session_setup(&oversized, false).is_err());
    assert!(validate_list(&oversized).is_err());
}

#[test]
fn new_session_results_use_the_same_identity_bound_as_incoming_messages() {
    for id in [String::new(), "界".repeat(86)] {
        assert!(
            rsi_acp_protocol::validate_session_result("session/new", &json!({"sessionId":id}))
                .is_err()
        );
    }
    rsi_acp_protocol::validate_session_result(
        "session/new",
        &json!({"sessionId":"界".repeat(85)+"a"}),
    )
    .unwrap();
}

#[test]
fn malformed_capabilities_and_unsupported_authority_are_not_defaulted() {
    use rsi_acp_protocol::{validate_initialize, validate_list, validate_session_id};
    validate_initialize(&json!({"protocolVersion":1})).unwrap();
    for capabilities in [
        json!(null),
        json!([]),
        json!({"fs":null}),
        json!({"fs":{"readTextFile":"yes"}}),
        json!({"terminal":1}),
        json!({"session":false}),
    ] {
        assert!(
            validate_initialize(&json!({"protocolVersion":1,"clientCapabilities":capabilities}))
                .is_err()
        );
    }
    let cwd = std::env::current_dir().unwrap();
    validate_list(&json!({"cwd":cwd})).unwrap();
    assert!(validate_list(&json!({"cwd":"relative"})).is_err());
    assert!(validate_list(&json!({"cursor":"x".repeat(2049)})).is_err());
    assert!(validate_session_id(&json!({"sessionId":"x".repeat(257)})).is_err());
    for directories in [json!([cwd]), json!(false), json!(null)] {
        assert!(
            validate_session_setup(
                &json!({"cwd":cwd,"mcpServers":[],"additionalDirectories":directories}),
                false
            )
            .is_err()
        );
    }
}

#[test]
fn agent_capability_and_update_schemas_reject_silent_defaults_and_skips() {
    use rsi_acp_protocol::{validate_agent_initialize, validate_session_update};
    let minimal = json!({"protocolVersion":1});
    assert_eq!(
        validate_agent_initialize(&minimal).unwrap(),
        rsi_acp_protocol::observation::Capabilities::default()
    );
    assert!(
        validate_agent_initialize(
            &json!({"protocolVersion":1,"agentCapabilities":{"loadSession":"true"}})
        )
        .is_err()
    );
    assert!(validate_agent_initialize(&json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":true}}})).is_err());
    let valid = json!({"sessionId":"remote","update":{"sessionUpdate":"tool_call","toolCallId":"tool","title":"Example","content":[{"type":"content","content":{"type":"text","text":"result"}}]}});
    validate_session_update(&valid).unwrap();
    let mut malformed = valid;
    malformed["update"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"content","content":{"type":"text","text":123}}));
    assert!(validate_session_update(&malformed).is_err());
}

#[test]
fn rejects_ambiguous_envelopes_and_duplicate_nested_authority() {
    for input in [
        r#"{"jsonrpc":"2.0","method":"session/new","params":{"cwd":"/safe","cwd":"/other"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":0,"message":"secret"}}"#,
        r#"{"jsonrpc":"2.0","id":1.5,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
        r#"[{"jsonrpc":"2.0","method":"initialize"}]"#,
        r#"{"jsonrpc":"2.0","method":"initialize","params":[]}"#,
    ] {
        assert!(decode(input.as_bytes()).is_err(), "{input}");
    }
    assert!(decode(br#"{"jsonrpc":"2.0","id":"exact","result":{"fraction":1.23,"huge":18446744073709551617}}"#).is_ok());
}

#[test]
fn rpc_decimals_are_one_value_even_at_the_depth_or_width_limit() {
    use rsi_acp_protocol::{Message, RequestId};

    let nested = |depth| {
        format!(
            r#"{{"jsonrpc":"2.0","id":-7,"result":{}1.25{}}}"#,
            "[".repeat(depth),
            "]".repeat(depth)
        )
    };
    let Message::Response {
        id,
        result: Ok(result),
    } = decode(nested(31).as_bytes()).unwrap()
    else {
        panic!("expected a successful response");
    };
    assert_eq!(id, RequestId::Integer(-7));
    assert_eq!(
        result.to_string(),
        format!("{}1.25{}", "[".repeat(31), "]".repeat(31))
    );
    assert!(decode(nested(32).as_bytes()).is_err());
    let mut full = format!(
        r#"{{"jsonrpc":"2.0","id":0,"result":[{}1.25]}}"#,
        "0,".repeat(65_531)
    );
    assert!(decode(full.as_bytes()).is_ok());
    full.insert_str(full.find('[').unwrap() + 1, "0,");
    assert!(decode(full.as_bytes()).is_err());
}

#[test]
fn rpc_values_keep_key_order_and_exact_number_spelling() {
    use rsi_acp_protocol::Message;
    let Message::Notification{params,..} = decode(br#"{"jsonrpc":"2.0","method":"update","params":{"z":18446744073709551619,"a":[2.500,true,null]}}"#).unwrap() else {
        panic!("expected a notification");
    };
    assert_eq!(
        params.to_string(),
        r#"{"z":18446744073709551619,"a":[2.500,true,null]}"#
    );
    assert!(
        decode(br#"{"jsonrpc":"2.0","method":"update","params":{"z":true,"\u007a":2}}"#).is_err()
    );
}

#[test]
fn fragmented_frames_and_limits_do_not_accept_truncated_eof() {
    let wire = b"{\"jsonrpc\":\"2.0\",\"method\":\"initialize\"}\n";
    for split in 0..wire.len() {
        let mut decoder = FrameDecoder::default();
        assert!(decoder.push(&wire[..split]).unwrap().is_empty());
        let records = decoder.push(&wire[split..]).unwrap();
        assert_eq!(records, [wire[..wire.len() - 1].to_vec()]);
        assert!(decoder.finish().is_ok());
    }
    let mut decoder = FrameDecoder::default();
    decoder.push(b"{}").unwrap();
    assert_eq!(decoder.finish(), Err(Error::Frame));
    let mut decoder = FrameDecoder::default();
    for _ in 0..MAX_FRAME_BYTES / 65536 {
        decoder.push(&vec![b'a'; 65536]).unwrap();
    }
    assert_eq!(decoder.push(b"a"), Err(Error::Limit));
}

#[test]
fn intact_lines_borrow_the_chunk_and_split_records_survive_reuse() {
    use std::borrow::Cow;

    let mut decoder = FrameDecoder::default();
    let mut chunk = b"first\nsec".to_vec();
    let records = decoder.push(&chunk).unwrap();
    assert!(matches!(&records[..], [Cow::Borrowed(b"first")]));
    chunk.clear();
    chunk.extend_from_slice(b"ond\nthird\nlast");
    let records = decoder.push(&chunk).unwrap();
    assert!(matches!(&records[..],[Cow::Owned(a),Cow::Borrowed(b"third")] if a == b"second"));
    assert_eq!(decoder.finish(), Err(Error::Frame));
    let records = decoder.push(b"\n").unwrap();
    assert!(matches!(&records[..], [Cow::Owned(line)] if line == b"last"));
    assert!(decoder.finish().is_ok());
    assert_eq!(decoder.push(b"good\n\n"), Err(Error::Frame));
    assert_eq!(
        FrameDecoder::default().push(&vec![0; 65537]),
        Err(Error::Limit)
    );
}

#[test]
fn malformed_mcp_cannot_be_silently_skipped_by_schema() {
    let valid = json!({"cwd":std::env::current_dir().unwrap(),"mcpServers":[{"name":"server","command":std::env::current_exe().unwrap(),"args":[],"env":[{"name":"TOKEN","value":"private"}]}]});
    validate_session_setup(&valid, false).unwrap();
    let mut malformed = valid.clone();
    malformed["mcpServers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"broken"}));
    // Upstream deliberately skips this item; our owning boundary must reject it.
    let permissive: rsi_acp_protocol::schema::NewSessionRequest =
        serde_json::from_value(malformed.clone()).unwrap();
    assert_eq!(permissive.mcp_servers.len(), 1);
    assert_eq!(
        validate_session_setup(&malformed, false),
        Err(Error::Parameters)
    );
    for replacement in [
        json!(null),
        json!({}),
        json!([{"type":"http","name":"remote","url":"https://example.invalid"}]),
        json!([
            valid["mcpServers"][0].clone(),
            valid["mcpServers"][0].clone()
        ]),
    ] {
        let mut malformed = valid.clone();
        malformed["mcpServers"] = replacement;
        assert!(validate_session_setup(&malformed, false).is_err());
    }
    let mut duplicate_env = valid;
    duplicate_env["mcpServers"][0]["env"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"TOKEN","value":"other"}));
    assert!(validate_session_setup(&duplicate_env, false).is_err());
}

#[test]
fn permission_ids_remain_exact_and_unsupported_prompt_blocks_fail() {
    let mut request = json!({"sessionId":"s","toolCall":{"toolCallId":"t"},"options":[
        {"optionId":"peer-1","name":"Once","kind":"allow_once"},
        {"optionId":"peer-2","name":"Always","kind":"allow_always"},
        {"optionId":"peer-3","name":"Reject","kind":"reject_once"},
        {"optionId":"peer-4","name":"Never","kind":"reject_always"}]});
    validate_permission(&request).unwrap();
    request["options"][1]["optionId"] = json!("peer-1");
    assert!(validate_permission(&request).is_err());
    let prompt = json!({"sessionId":"s","prompt":[{"type":"text","text":"hello"},{"type":"resource_link","name":"file","uri":"file:///workspace/a"}]});
    validate_prompt(&prompt).unwrap();
    let mut malformed = prompt;
    malformed["prompt"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"image","data":""}));
    assert!(validate_prompt(&malformed).is_err());
}

#[test]
fn startup_configuration_bounds_and_response_validation_are_exact() {
    use rsi_acp_protocol::configuration::{ConfigSelection, validate};
    let selection = || ConfigSelection {
        id: "model".into(),
        value: "provider/model".into(),
    };
    assert!(validate(&[selection()]).is_ok());
    assert!(validate(&[selection(), selection()]).is_err());
    assert!(
        validate(
            &(0..9)
                .map(|index| ConfigSelection {
                    id: index.to_string(),
                    value: "choice".into()
                })
                .collect::<Vec<_>>()
        )
        .is_err()
    );
    for (id, value) in [
        (String::new(), "choice".into()),
        ("model".into(), String::new()),
        ("a".repeat(257), "choice".into()),
        ("model".into(), "a".repeat(2049)),
        ("model".into(), "bad\0choice".into()),
    ] {
        assert!(validate(&[ConfigSelection { id, value }]).is_err());
    }
    assert!(
        validate(&[ConfigSelection {
            id: "model".into(),
            value: "a".repeat(2048)
        }])
        .is_ok()
    );
    for (id, value) in [
        ("model".to_owned(), "a".repeat(2048)),
        ("i".repeat(256), "choice".to_owned()),
    ] {
        assert!(
            rsi_acp_protocol::validate_set_config_option(
                &json!({"sessionId":"s","configId":id,"value":value})
            )
            .is_ok()
        );
    }
    for invalid in [
        json!({"sessionId":"s","configId":"i".repeat(257),"value":"choice"}),
        json!({"sessionId":"s","configId":"model","value":"v".repeat(2049)}),
        json!({"sessionId":"s","configId":"model","value":false}),
    ] {
        assert!(rsi_acp_protocol::validate_set_config_option(&invalid).is_err());
    }
    for invalid in [
        serde_json::json!({}),
        serde_json::json!({"configOptions":[{"id":"model","name":"Model","type":"select","currentValue":"x","options":[{"value":false,"name":"bad"}]}]}),
    ] {
        assert!(
            rsi_acp_protocol::validate_session_result("session/set_config_option", &invalid)
                .is_err()
        );
    }
    assert!(
        rsi_acp_protocol::validate_session_result(
            "session/set_config_option",
            &serde_json::json!({"configOptions":[]})
        )
        .is_ok()
    );
}

#[test]
fn escaped_maximum_model_identity_fits_startup_and_live_selection_bounds() {
    use rsi_acp_protocol::configuration::{ConfigSelection, validate};
    // ModelRef accepts 256 printable ASCII bytes per identifier, including
    // quotes and backslashes; both need escaping inside its opaque JSON value.
    let identifier = "\\\"".repeat(128);
    assert_eq!(identifier.len(), 256);
    let model = json!({"deployment":identifier,"model":identifier});
    let value = serde_json::to_string(&model).unwrap();
    assert_eq!(value.len(), 1052);
    validate(&[ConfigSelection {
        id: "model".into(),
        value: value.clone(),
    }])
    .unwrap();
    let request = json!({"sessionId":"s","configId":"model","value":value});
    rsi_acp_protocol::validate_set_config_option(&request).unwrap();
    let encoded = serde_json::to_vec(&request).unwrap();
    let decoded: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(decoded["value"].as_str().unwrap()).unwrap(),
        model
    );
}

#[test]
fn outbound_stdio_uses_the_same_compact_bound_as_inbound_setup() {
    use rsi_acp_protocol::{MAX_MCP_BYTES, McpServers, schema::McpServerStdio};
    let root = std::env::current_dir().unwrap();
    let mut server = McpServerStdio::new("local", root.join("server"));
    server.args = vec!["\\".repeat(8192); 15];
    server.args.push(String::new());
    let remaining = MAX_MCP_BYTES - serde_json::to_vec(&[&server]).unwrap().len();
    server
        .args
        .last_mut()
        .unwrap()
        .push_str(&"x".repeat(remaining));
    let servers = McpServers::from_stdio(vec![server.clone()]).unwrap();
    assert!(!format!("{servers:?}").contains("local"));
    let encoded = servers.into_value();
    assert_eq!(encoded, json!([server]));
    assert_eq!(serde_json::to_vec(&encoded).unwrap().len(), MAX_MCP_BYTES);
    validate_session_setup(&json!({"cwd":root, "mcpServers":encoded}), false).unwrap();

    server.args.last_mut().unwrap().push('x');
    assert!(matches!(
        McpServers::from_stdio(vec![server.clone()]),
        Err(Error::Limit)
    ));
    assert_eq!(
        validate_session_setup(&json!({"cwd":root, "mcpServers":[server]}), false),
        Err(Error::Limit)
    );
    assert_eq!(McpServers::default().into_value(), json!([]));
    let duplicate = McpServerStdio::new("same", root.join("server"));
    assert!(matches!(
        McpServers::from_stdio(vec![duplicate.clone(), duplicate]),
        Err(Error::Parameters)
    ));
}
