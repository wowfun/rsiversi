use rsi_mcp_protocol::*;
use serde_json::json;
#[test]
fn compact_configuration_limit_includes_arguments_and_escaping() {
    use rsi_agent_session_protocol::{DomainStateValue, MAXIMUM_DOMAIN_STATE_BYTES};
    let path = std::env::current_exe().unwrap();
    let mut config:McpConfig=serde_json::from_value(json!({"servers": (0..4).map(|i|json!({
        "id": format!("local-{i}"),
        "transport":{"kind":"stdio","program":path,"cwd":path.parent().unwrap(),"arguments":["\"".repeat(20_000)]}
    })).collect::<Vec<_>>()})).unwrap();
    let remaining = MAXIMUM_DOMAIN_STATE_BYTES - serde_json::to_vec(&config).unwrap().len();
    for i in 0..4 {
        let TransportConfig::Stdio { arguments, .. } = &mut config.servers[i].transport else {
            unreachable!()
        };
        arguments[0].push_str(&"x".repeat(remaining / 4 + usize::from(i < remaining % 4)));
    }
    assert_eq!(
        DomainStateValue::encode(&config).unwrap().encoded_len(),
        MAXIMUM_DOMAIN_STATE_BYTES
    );
    config.validate().unwrap();
    let TransportConfig::Stdio { arguments, .. } = &mut config.servers[0].transport else {
        unreachable!()
    };
    arguments[0].push('x');
    assert!(config.validate().is_err());
}

#[test]
fn ssh_configuration_checks_literal_and_unresolved_overrides_before_connection() {
    let mut server: SshServer = serde_json::from_value(json!({
        "id": "fixture",
        "transport": {
            "target": "a".repeat(32), "command": "mcp", "cwd": "/work",
            "environment": {
                "API_TOKEN": {"kind": "credential", "reference": {"owner": "rsi.mcp", "slot": "test"}},
                "LANG": {"kind": "literal", "value": "zh_CN.UTF-8"}
            }
        }
    })).unwrap();
    server.transport.arguments = vec!["a".repeat(65536)];
    server.validate_ssh().unwrap();
    server.transport.arguments[0].push('b');
    assert!(server.validate_ssh().is_err());
    server.transport.arguments[0] = "bad\0arg".into();
    assert!(server.validate_ssh().is_err());
    server.transport.arguments.clear();
    let reference = server.transport.environment.remove("API_TOKEN").unwrap();
    for key in [
        "HOME",
        "LD_LIBRARY_PATH",
        "DBUS_SESSION_BUS_ADDRESS",
        "bad=name",
    ] {
        server
            .transport
            .environment
            .insert(key.into(), reference.clone());
        assert!(server.validate_ssh().is_err(), "{key}");
        server.transport.environment.remove(key);
    }
    server.validate_ssh().unwrap();
}

fn server(id: &str) -> ServerManifest {
    ServerManifest {
        templates: rsi_mcp_protocol::TemplateCatalog::Disabled,
        id: id.into(),
        target_sha256: "a".repeat(64),
        protocol_version: PROTOCOL_VERSIONS[0].into(),
        server_info: json!({"name":"fixture","version":"1"}),
        capabilities: json!({"tools":{}}),
        instructions: None,
        tools: vec![],
        resources: vec![],
    }
}
fn tool(server: &str, name: &str) -> FrozenTool {
    FrozenTool { definition: serde_json::from_value(json!({"name":name,"inputSchema":{"type":"object","properties":{"count":{"const":18_446_744_073_709_551_615_u64}}},"outputSchema":{"type":"object"},"annotations":{"readOnlyHint":true},"_meta":{"title":"完整 metadata"}})).unwrap(), selected: true, public_name: public_tool_name(server,name) }
}
#[test]
fn unselected_tools_require_safe_descriptions_and_bounded_object_schemas() {
    use rsi_tools_protocol::{MAXIMUM_TOOL_DESCRIPTION_BYTES, MAXIMUM_TOOL_JSON_BYTES};

    let mut catalog = server("fixture");
    let mut entry = tool("fixture", "tool 中文");
    entry.selected = false;
    entry.definition.description = Some("a".repeat(MAXIMUM_TOOL_DESCRIPTION_BYTES));
    catalog.tools.push(entry);
    catalog.validate().unwrap();

    for text in [
        "bad\u{1b}".into(),
        "x".repeat(MAXIMUM_TOOL_DESCRIPTION_BYTES + 1),
    ] {
        catalog.tools[0].definition.description = Some(text);
        assert_eq!(catalog.validate(), Err("Invalid MCP Tool metadata".into()));
    }
    catalog.tools[0].definition.description = None;
    catalog.tools[0].definition.input_schema = json!(true);
    assert!(catalog.validate().is_err());
    catalog.tools[0].definition.input_schema = json!({"extra":"x".repeat(MAXIMUM_TOOL_JSON_BYTES)});
    assert_eq!(
        catalog.validate(),
        Err("Invalid MCP Tool input schema".into())
    );
}

#[test]
fn saved_manifest_round_trips_complete_metadata_and_exact_numbers() {
    let mut server = server("fixture");
    server.tools.push(tool("fixture", "tool 中文"));
    let manifest = McpManifest {
        servers: vec![server],
    };
    let snapshot = manifest.snapshot().unwrap();
    assert_eq!(snapshot.identity().version(), MANIFEST_CODEC_VERSION);
    let decoded: McpManifest = serde_json::from_value(snapshot.state().value().clone()).unwrap();
    assert_eq!(manifest, decoded);
    decoded.validate().unwrap();
    assert!(
        snapshot
            .state()
            .value()
            .to_string()
            .contains("18446744073709551615")
    );
    assert!(decoded.servers[0].tools[0].public_name.len() <= 64);
    assert_ne!(
        public_tool_name("fixture", "tool 中文"),
        public_tool_name("fixture", "tool____")
    );
}
fn compact_tool(server: &str, name: &str) -> FrozenTool {
    FrozenTool {
        definition: serde_json::from_value(json!({
            "name": name,
            "inputSchema": {"type": "object"}
        }))
        .unwrap(),
        selected: true,
        public_name: public_tool_name(server, name),
    }
}

#[test]
fn bounds_reject_complete_oversize_and_ambiguous_pairs_have_distinct_names() {
    let mut over_tools = server("fixture");
    over_tools.tools = (0..=MAXIMUM_TOOLS)
        .map(|i| compact_tool("fixture", &format!("t{i}")))
        .collect();
    assert_eq!(
        validate_manifest_catalog([&over_tools]),
        Err("MCP manifest exceeds server, Tool or resource limits".into())
    );

    let mut over_bytes = server("fixture");
    over_bytes.tools = (0..64)
        .map(|i| {
            let mut t = tool("fixture", &format!("tool{i}"));
            t.definition
                .extensions
                .insert("large".into(), "x".repeat(5000).into());
            t
        })
        .collect();
    assert_eq!(
        McpManifest {
            servers: vec![over_bytes]
        }
        .snapshot()
        .unwrap_err(),
        "Complete MCP manifest exceeds the 256 KiB Domain limit"
    );

    let mut one = self::server("a");
    one.tools.push(tool("a", "b__c"));
    let mut two = self::server("a__b");
    two.tools.push(tool("a__b", "c"));
    assert!(
        McpManifest {
            servers: vec![one, two]
        }
        .validate()
        .is_ok(),
        "valid raw pairs with the same joined text have distinct public identities"
    );
}
#[test]
fn invalid_schema_and_tampered_public_identity_do_not_restore() {
    let mut server = server("fixture");
    server.tools.push(tool("fixture", "echo"));
    server.tools[0].definition.input_schema = false.into();
    assert!(server.validate().is_err());
    server.tools[0] = tool("fixture", "echo");
    server.tools[0].public_name = "other".into();
    assert!(server.validate().is_err());
}
#[test]
fn aggregate_catalog_check_rejects_public_name_collisions_before_schema_validation() {
    let mut first = server("a");
    first.tools.push(tool("a", "echo"));
    let mut second = server("b");
    second.tools.push(tool("b", "echo"));
    validate_manifest_catalog([&first, &second]).unwrap();
    second.tools[0]
        .public_name
        .clone_from(&first.tools[0].public_name);
    assert_eq!(
        validate_manifest_catalog([&first, &second]),
        Err("MCP public Tool identity collision".into()),
    );
}
#[test]
fn endpoints_and_credentials_have_explicit_owners_and_no_ambient_resolution() {
    for endpoint in [
        "file:///tmp/mcp",
        "http://secret@localhost/",
        "http://localhost/#fragment",
    ] {
        let config = McpConfig {
            servers: vec![ServerConfig {
                resource_templates: false,
                id: "fixture".into(),
                enabled: true,
                tools: vec![],
                transport: TransportConfig::StreamableHttp {
                    oauth: None,
                    url: endpoint.into(),
                    credential: None,
                },
            }],
        };
        assert!(config.validate().is_err());
    }
    let config: McpConfig = serde_json::from_value(json!({"servers":[{"id":"fixture","transport":{"kind":"stdio","program":"python3","cwd":"/tmp"}}]})).unwrap();
    assert!(config.validate().is_err());
    let config: McpConfig = serde_json::from_value(json!({"servers":[{"id":"fixture","transport":{"kind":"streamable_http","url":"https://example.com/mcp","credential":{"owner":"another-owner","slot":"token"}}}]})).unwrap();
    assert!(config.validate().is_err());
}

#[test]
fn bearer_endpoints_require_tls_outside_explicit_loopback() {
    for (url, allowed) in [
        ("https://example.com/mcp", true),
        ("http://localhost:8080/mcp", true),
        ("http://127.0.0.1/mcp", true),
        ("http://[::1]/mcp", true),
        ("http://example.com/mcp", false),
        ("http://localhost.evil.test/mcp", false),
        ("http://169.254.169.254/mcp", false),
        ("http://192.168.1.2/mcp", false),
        ("http://[::ffff:169.254.169.254]/mcp", false),
    ] {
        let config: McpConfig = serde_json::from_value(json!({"servers":[{
            "id":"fixture", "transport":{"kind":"streamable_http", "url":url,
            "credential":{"owner":"rsi.mcp", "slot":"token"}}
        }]}))
        .unwrap();
        assert_eq!(config.validate().is_ok(), allowed, "{url}");
    }
}

#[test]
fn selected_tools_leave_room_for_the_mcp_resource_reader() {
    let mut server = server("capacity");
    server.tools = (0..MAXIMUM_TOOLS)
        .map(|i| compact_tool("capacity", &format!("t{i}")))
        .collect();
    let mut manifest = McpManifest {
        servers: vec![server],
    };
    manifest.validate().unwrap();
    manifest.servers[0].instructions = Some("External instructions".into());
    assert_eq!(
        manifest.validate(),
        Err("Selected MCP Tools and resource reader exceed the shared Tool limit".into()),
        "the resource reader occupies the shared Tool budget"
    );
    manifest.servers[0].tools[0].selected = false;
    manifest.validate().unwrap();
}

#[test]
fn unambiguous_clean_subset_disjoint_fallback_and_v3_corpus_refusal() {
    // 1. Clean subset: exact `mcp__{server}__{tool}` without hash suffix.
    assert_eq!(public_tool_name("fixture", "echo"), "mcp__fixture__echo");
    assert_eq!(
        public_tool_name("my-srv", "get_item_"),
        "mcp__my-srv__get_item_"
    );
    let exact_64_tool = "t".repeat(64 - "mcp__srv__".len());
    let clean_64 = public_tool_name("srv", &exact_64_tool);
    assert_eq!(clean_64.len(), 64);
    assert_eq!(clean_64, format!("mcp__srv__{exact_64_tool}"));

    // 2. 65-byte clean-character input falls back to `mcp_h__` within 64 ASCII bytes.
    let over_64_tool = format!("{exact_64_tool}x");
    let fallback_65 = public_tool_name("srv", &over_64_tool);
    assert_eq!(fallback_65.len(), 64);
    assert!(fallback_65.starts_with("mcp_h__"));
    assert!(fallback_65.is_ascii());

    // 3. Delimiter-adjacent underscores, double underscores, dotted server IDs, and Unicode use `mcp_h__` and never collide.
    let long_unicode = "Tool🚀Name".repeat(8);
    let pairs = [
        ("a_", "b"),
        ("a", "_b"),
        ("a", "b__c"),
        ("a__b", "c"),
        ("_srv", "tool"),
        ("github.com", "search_issues"),
        ("a", "中文"),
        ("a", "__"),
        ("SRV.Upper", long_unicode.as_str()),
    ];
    let mut seen = std::collections::BTreeSet::new();
    for (srv, tl) in pairs {
        let derived = public_tool_name(srv, tl);
        assert!(derived.starts_with("mcp_h__"), "{srv}/{tl} -> {derived}");
        assert!(derived.len() <= 64 && derived.is_ascii());
        assert!(
            derived.bytes().all(|ch| ch.is_ascii_lowercase()
                || ch.is_ascii_digit()
                || matches!(ch, b'_' | b'-'))
        );
        assert!(derived.ends_with(&digest(&(srv, tl))[..12]));
        assert!(
            seen.insert(derived),
            "unexpected collision on ({srv}, {tl})"
        );
    }
    assert!(
        public_tool_name("github.com", "search_issues")
            .starts_with("mcp_h__github_com_search_issues_")
    );

    // 4. Order-independent across servers and explicit codec v4 identity.
    assert_eq!(
        (
            public_tool_name("alpha", "run"),
            public_tool_name("beta", "run")
        ),
        ("mcp__alpha__run".to_owned(), "mcp__beta__run".to_owned())
    );
    let empty = McpManifest::default();
    empty.validate().unwrap();
    let snapshot = empty.snapshot().unwrap();
    assert_eq!(snapshot.identity().version(), 4);
    assert_eq!(snapshot.state().value(), &json!({"servers": []}));

    // 5. Immutable codec v3 fixture remains on disk and its v3 tool spelling is rejected by v4 validation.
    let v3_raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/persistence/mcp_manifest-v3.json"
    ))
    .unwrap();
    let v3_doc: serde_json::Value = serde_json::from_str(&v3_raw).unwrap();
    assert_eq!(v3_doc["payload"]["version"], 3);
    assert_ne!(
        v3_doc["payload"]["version"],
        u64::from(MANIFEST_CODEC_VERSION)
    );
    let v3_nonempty_str = v3_doc["payload"]["samples"][1].as_str().unwrap();
    let v3_manifest: McpManifest = serde_json::from_str(v3_nonempty_str).unwrap();
    assert_eq!(
        v3_manifest.validate(),
        Err("Invalid MCP Tool identity".into()),
        "v3 hashed spelling for clean (fixture, lookup) must be refused under v4"
    );
}

#[test]
fn complete_template_metadata_affects_manifest_identity_and_shares_resource_budget() {
    let mut server = server("fixture");
    let template: McpResourceTemplate = serde_json::from_value(json!({
        "uriTemplate":"fixture:{?name}","name":"Lookup",
        "_meta":{"unknown":{"exact":18_446_744_073_709_551_615_u64}}
    }))
    .unwrap();
    server.templates = TemplateCatalog::Available {
        templates: vec![template.clone()],
    };
    let original = digest(&server);
    let TemplateCatalog::Available { templates } = &mut server.templates else {
        unreachable!()
    };
    templates[0]
        .extensions
        .insert("title".into(), json!("new title"));
    assert_ne!(digest(&server), original);
    server.resources = (0..(MAXIMUM_RESOURCES - 1))
        .map(|i| {
            serde_json::from_value(json!({
                "uri":format!("f://{i}"), "name":"i"
            }))
            .unwrap()
        })
        .collect();
    validate_manifest_catalog([&server]).unwrap();
    server
        .resources
        .push(serde_json::from_value(json!({"uri":"f://overflow","name":"o"})).unwrap());
    assert_eq!(
        validate_manifest_catalog([&server]),
        Err("MCP manifest exceeds server, Tool or resource limits".into())
    );
    server.resources.clear();
    let TemplateCatalog::Available { templates } = &mut server.templates else {
        unreachable!()
    };
    templates[0]
        .extensions
        .insert("opaque".into(), json!("x".repeat(256 * 1024)));
    assert!(
        McpManifest {
            servers: vec![server]
        }
        .snapshot()
        .is_err()
    );
}

#[test]
fn oauth_uses_dedicated_credentials_and_explicit_safe_endpoints() {
    let mut value = json!({"servers":[{"id":"docs","transport":{
        "kind":"streamable_http", "url":"https://example.invalid/mcp",
        "credential":{"owner":"rsi.mcp","slot":"docs"},
        "oauth":{"client_id":"public", "authorization_endpoint":"https://example.invalid/authorize",
            "token_endpoint":"http://127.0.0.1:5151/token", "scope":"read write"}
    }}]});
    let valid = |value: &serde_json::Value| {
        serde_json::from_value::<McpConfig>(value.clone())
            .is_ok_and(|config| config.validate().is_ok())
    };
    assert!(valid(&value));
    for url in [
        "http://example.invalid/token",
        "https://name@example.invalid/",
        "https://example.invalid/?code=x",
        "https://example.invalid/#state",
    ] {
        let mut bad = value.clone();
        bad["servers"][0]["transport"]["oauth"]["token_endpoint"] = json!(url);
        assert!(!valid(&bad));
    }
    let mut second = value["servers"][0].clone();
    second["id"] = json!("calendar");
    value["servers"].as_array_mut().unwrap().push(second);
    assert!(!valid(&value));
    value["servers"][1]["transport"]["credential"]["slot"] = json!("calendar");
    assert!(valid(&value));
    value["servers"][0]["transport"]
        .as_object_mut()
        .unwrap()
        .remove("credential");
    assert!(!valid(&value));
}

#[test]
fn wire_status_requires_canonical_epochs_and_unique_tools_without_reordering() {
    let mut status: McpStatus = serde_json::from_value(json!({
        "settings_pending":false, "fresh_ready":true, "servers":[{
            "id":"example-1", "transport":"http", "enabled":true, "ready":true,
            "last_verified_sha256":"a".repeat(64), "epoch":"18446744073709551615",
            "tools":[{"name":"z","selected":true},{"name":"a","selected":false}]
        }]
    }))
    .unwrap();
    status.validate().unwrap();
    for epoch in ["", " 3", "+1", "-0", "00", "01", "18446744073709551616"] {
        status.servers[0].epoch = epoch.into();
        assert!(status.validate().is_err(), "{epoch:?}");
    }
    status.servers[0].epoch = "0".into();
    status.validate().unwrap();
    status.servers[0].tools.push(McpToolChoice {
        name: "z".into(),
        selected: false,
    });
    assert!(status.validate().is_err());
    status.servers[0].tools.truncate(1);
    status.servers[0].tools[0].name = "bad\nname".into();
    assert!(status.validate().is_err());
    status.servers[0].tools.clear();
    status.servers[0].id = "bad id".into();
    assert!(status.validate().is_err());
}

#[test]
fn tool_selection_accepts_any_order_but_rejects_nonadjacent_duplicates() {
    let mut server: ServerConfig = serde_json::from_value(json!({
        "id":"local",
        "tools":["third","first","second"],
        "transport":{"kind":"streamable_http","url":"https://example.org/mcp"}
    }))
    .unwrap();
    server.validate().unwrap();
    assert_eq!(server.tools, ["third", "first", "second"]);
    server.tools.push("third".into());
    assert!(server.validate().is_err());
}
