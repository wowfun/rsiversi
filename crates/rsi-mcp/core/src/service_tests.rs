use super::*;
use rsi_mcp_protocol::{McpManifest, ServerManifest};

fn catalog_server(id: &str, tools: usize, resources: usize) -> ServerManifest {
    ServerManifest {
        templates: rsi_mcp_protocol::TemplateCatalog::Disabled,
        id: id.into(),
        target_sha256: "a".repeat(64),
        protocol_version: rsi_mcp_protocol::LATEST_PROTOCOL_VERSION.into(),
        server_info: json!({"escaped":"\"\\\n界", "exact":18_446_744_073_709_551_615_u64}),
        capabilities: json!({}),
        instructions: None,
        tools: (0..tools)
            .map(|index| {
                let name = format!("tool{index}");
                rsi_mcp_protocol::FrozenTool {
                    public_name: rsi_mcp_protocol::public_tool_name(id, &name),
                    definition: serde_json::from_value(
                        json!({"name":name,"inputSchema":{"type":"object"}}),
                    )
                    .unwrap(),
                    selected: true,
                }
            })
            .collect(),
        resources: (0..resources)
            .map(|index| {
                serde_json::from_value(json!({"uri":format!("r:{index}"),"name":"r"})).unwrap()
            })
            .collect(),
    }
}

fn check_catalog(servers: Vec<ServerManifest>, accepted: bool) {
    let manifest = McpManifest { servers };
    let frozen: Vec<_> = manifest
        .servers
        .iter()
        .cloned()
        .map(|server| Arc::new(FrozenServer::new(server).unwrap()))
        .collect();
    for (server, original) in frozen.iter().zip(&manifest.servers) {
        assert_eq!(server.sha256(), rsi_mcp_protocol::digest(original));
    }
    let result = FrozenCatalog::new(&frozen);
    assert_eq!(manifest.validate().is_ok(), accepted);
    assert_eq!(result.is_ok(), accepted);
    if let Ok(catalog) = result {
        assert_eq!(
            catalog.snapshot().unwrap().state(),
            manifest.snapshot().unwrap().state()
        );
    }
}

#[test]
fn frozen_and_decoded_catalogs_share_order_count_and_registration_limits() {
    check_catalog(vec![], true);
    for count in [64, 65] {
        check_catalog(
            (0..count)
                .map(|index| catalog_server(&format!("server{index:02}"), 0, 0))
                .collect(),
            count == 64,
        );
    }
    for ids in [["a", "b"], ["b", "a"], ["a", "a"]] {
        check_catalog(
            ids.map(|id| catalog_server(id, 0, 0)).into(),
            ids == ["a", "b"],
        );
    }
    check_catalog(
        vec![catalog_server("a", 512, 0), catalog_server("b", 512, 0)],
        true,
    );
    check_catalog(
        vec![catalog_server("a", 513, 0), catalog_server("b", 512, 0)],
        false,
    );
    check_catalog(
        vec![catalog_server("a", 0, 2048), catalog_server("b", 0, 2048)],
        true,
    );
    check_catalog(
        vec![catalog_server("a", 0, 2048), catalog_server("b", 0, 2049)],
        false,
    );
    for tools in [1023, 1024] {
        let mut reader = catalog_server("b", 0, 0);
        reader.instructions = Some("attributed instructions".into());
        check_catalog(vec![catalog_server("a", tools, 0), reader], tools == 1023);
    }
    let mut unselected = catalog_server("a", 1024, 1);
    for tool in &mut unselected.tools {
        tool.selected = false;
    }
    check_catalog(vec![unselected], true);
}

#[test]
fn frozen_and_decoded_catalogs_count_all_json_nodes_across_servers() {
    fn nodes(value: &Value) -> usize {
        1 + match value {
            Value::Array(values) => values.iter().map(nodes).sum::<usize>(),
            Value::Object(fields) => fields.values().map(nodes).sum(),
            _ => 0,
        }
    }
    let mut servers = vec![catalog_server("a", 1, 1), catalog_server("b", 1, 0)];
    servers[0].capabilities["items"] = json!(vec![0; 32_768]);
    servers[1].capabilities["items"] = json!([]);
    let fixed = nodes(&json!({"servers": servers}));
    for extra in [0, 1] {
        servers[1].capabilities["items"] = json!(vec![0; 65_536 - fixed + extra]);
        check_catalog(servers.clone(), extra == 0);
    }
}

#[test]
fn frozen_and_decoded_catalogs_count_the_depth_of_the_domain_envelope() {
    // The server info field is three levels below the root.
    for levels in [61, 62] {
        let mut server = catalog_server("a", 1, 0);
        server.server_info = (0..levels).fold(json!(0), |v, _| json!({"child":v}));
        let valid = McpManifest {
            servers: vec![server.clone()],
        }
        .validate()
        .is_ok();
        assert_eq!(valid, levels == 61);
        assert_eq!(FrozenServer::new(server).is_ok(), valid);
    }
}

#[test]
fn frozen_manifest_size_matches_encoding_at_the_exact_domain_boundary() {
    let servers = vec![catalog_server("a", 1, 1), catalog_server("b", 1, 0)];
    let mut manifest = McpManifest { servers };
    manifest.servers[0].server_info["padding"] = "".into();
    let padding = rsi_agent_session_protocol::MAXIMUM_DOMAIN_STATE_BYTES
        - serde_json::to_vec(&manifest).unwrap().len();
    for extra in [-1isize, 0, 1] {
        manifest.servers[0].server_info["padding"] = "x"
            .repeat(padding.checked_add_signed(extra).unwrap())
            .into();
        check_catalog(manifest.servers.clone(), extra <= 0);
    }
}

#[derive(Debug)]
struct Unused;
#[async_trait::async_trait]
impl CredentialsResolve for Unused {
    async fn resolve(
        &self,
        _: &rsi_credentials_protocol::CredentialRef,
    ) -> rsi_credentials_protocol::Result<rsi_credentials_protocol::ResolvedCredential> {
        unreachable!()
    }
}
#[async_trait::async_trait]
impl Sandbox for Unused {
    async fn confine(
        &self,
        _: rsi_sandbox::ProcessRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
        unreachable!()
    }
    async fn workspace_read(
        &self,
        _: rsi_sandbox::WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
        unreachable!()
    }
}
#[async_trait::async_trait]
impl DuplexProcess for Unused {
    async fn spawn(
        &self,
        _: rsi_process::DuplexProcessSpec,
    ) -> rsi_process::Result<rsi_process::ManagedDuplexProcess> {
        unreachable!()
    }
}
fn held_server() -> ServerConfig {
    ServerConfig {
        resource_templates: false,
        id: "held".into(),
        enabled: true,
        tools: vec![],
        transport: TransportConfig::StreamableHttp {
            oauth: None,
            url: "http://127.0.0.1/".into(),
            credential: None,
        },
    }
}

#[tokio::test]
async fn reordered_catalog_keeps_connections_and_only_changed_or_removed_servers_retire() {
    use futures_util::FutureExt as _;
    let service = McpService::new(Arc::new(Unused), Arc::new(Unused), Arc::new(Unused));
    let publish = |config| assert_eq!(service.configure(config).now_or_never(), Some(Ok(())));
    publish(McpConfig::default());
    let mut config = McpConfig::default();
    config.servers.push(held_server());
    publish(config.clone());
    let original = service.entry("held").unwrap();
    let server = |id: &str| ServerConfig {
        id: id.into(),
        ..held_server()
    };
    config.servers.extend([server("omega"), server("alpha")]);
    publish(config.clone());
    config.servers.reverse();
    publish(config.clone());
    let alpha = service.entry("alpha").unwrap();
    let omega = service.entry("omega").unwrap();
    config.servers[0].enabled = false;
    config.servers[1] = server("beta");
    service.configure(config).await.unwrap();

    let ids: Vec<_> = service
        .status()
        .into_iter()
        .map(|server| server.id)
        .collect();
    assert_eq!(ids, ["alpha", "beta", "held"]);
    assert!(alpha.retired.load(Ordering::Acquire));
    assert!(omega.retired.load(Ordering::Acquire));
    assert!(!service.entry("alpha").unwrap().config.enabled);
    assert!(matches!(service.entry("omega"), Err(McpError::NotFound)));
    assert!(Arc::ptr_eq(&original, &service.entry("held").unwrap()));
    service.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn configuration_wait_is_bounded_but_retirement_keeps_admission_until_settled() {
    let service = McpService::new(Arc::new(Unused), Arc::new(Unused), Arc::new(Unused));
    let entry = Arc::new(Entry::new(
        held_server(),
        false,
        Arc::new(AtomicBool::new(false)),
    ));
    let held = entry.refresh.clone().acquire_owned().await.unwrap();
    service.entries.write().unwrap().push(entry);
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(31),
        service.configure(McpConfig::default()),
    )
    .await;
    assert_eq!(outcome, Ok(Err(McpError::Timeout)));
    assert!(
        service.status().is_empty(),
        "replacement has already applied"
    );
    assert_eq!(
        service.configure(McpConfig::default()).await,
        Err(McpError::Busy)
    );
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(1), service.shutdown())
        .await
        .unwrap()
        .unwrap();
}
