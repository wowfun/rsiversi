#![cfg(unix)]

use async_trait::async_trait;
use rsi::{StandardAddonBuilder, StandardAddonSet, StandardComposition};
use rsi_api_protocol::*;
use rsi_host::{HostPaths, Profile, ProfileEntry};
use rsi_inspector::{InspectorClient, PageRequest, RuntimeRequest};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, UpdateMode};
use rsi_meta_profile::{ProfileGroup, ProfileNode, ProfileStep};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug)]
struct Noop(Arc<std::sync::atomic::AtomicUsize>);
#[async_trait]
impl PluginFactory for Noop {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(PreparedActivation::new(config.clone()))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.defer(
            "secret-effect-label",
            Box::new(|| Box::pin(async { Ok(()) })),
        )
    }
}
#[derive(Debug)]
struct Local {
    dispatch: Arc<dyn ApiDispatch>,
    description: ConnectionDescription,
    operations: Vec<OperationSpec>,
}
#[async_trait]
impl ApiClient for Local {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.operations.clone())
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        ByteBudget::new(4096).unwrap()
    }
    async fn call(&self, operation: &OperationSpec, input: RetainedBytes) -> Result<ApiOutput> {
        self.dispatch
            .admit(&operation.call(), CallOrigin::Local)?
            .invoke(input)
            .await
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One sequential public-seam scenario preserves causality and exact evidence"
)]
async fn actual_host_inspection_is_redacted_paginated_local_and_withdrawn() {
    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(
        root.join("config/settings.json"),
        br#"{"rsi.auxiliary-models":{"generate_titles":false},"rsi.agent":{"default_model":{"deployment":"fixture","model":"fixture-model"}}}"#,
    )
    .unwrap();
    let prepares = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut addon = StandardAddonBuilder::new("fixture.inspector");
    addon
        .register_linked(
            "fixture.inspect",
            "exact-revision",
            UpdateMode::Replayable,
            Arc::new(Noop(prepares.clone())),
        )
        .unwrap();
    addon
        .register_factory(
            rsi::AddonScope::Agent,
            "fixture.agent-inspect",
            "agent-revision",
            UpdateMode::Replayable,
            Arc::new(Noop(prepares.clone())),
        )
        .unwrap();
    write_inspected_preset(&root, "source-a");
    let composition = StandardComposition::new(
        HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap(),
        BTreeMap::from([(
            "RSI_OPENAI_COMPATIBLE_API_KEY".into(),
            rsi_credentials_protocol::SecretValue::new("inspection-fixture").unwrap(),
        )]),
        None,
        rsi::ApplicationCatalogMetadata::default(),
    )
    .with_addons(StandardAddonSet::new([addon.build().unwrap()]).unwrap());
    let host = composition
        .build()
        .unwrap()
        .start(Profile::program([
            ProfileStep::Node(ProfileNode::Plugin(ProfileEntry::new(
                "fixture-provider",
                "rsi.ai.provider.openai-compatible",
                json!({
                    "deployment":"fixture",
                    "endpoint":format!("http://{}", provider.local_addr().unwrap()),
                    "path":"/v1/chat/completions",
                    "allow_image_input":false,
                    "credential":{"owner":"rsi.ai.provider.openai-compatible","slot":"default"},
                    "language_models":{"fixture-model":{
                        "context_window_tokens":128_000, "default_output_reserve_tokens":4096,
                        "max_output_reserve_tokens":16384,
                    }}
                }),
            ))),
            ProfileStep::Node(ProfileNode::Plugin(ProfileEntry::new(
                "visible",
                "fixture.inspect",
                json!({"secret": "do-not-serialize-config"}),
            ))),
            ProfileStep::Node(ProfileNode::Group(
                ProfileGroup::new(
                    "disabled",
                    [ProfileNode::Plugin(ProfileEntry::new(
                        "disabled-child",
                        "fixture.inspect",
                        json!({"secret": "disabled-config"}),
                    ))],
                )
                .enabled(false),
            )),
        ]))
        .await
        .unwrap();
    let dispatch = host.lookup_local::<ApiDispatchContract>().unwrap();
    let local = Arc::new(Local {
        description: (*host
            .lookup_local::<ConnectionDescriptionContract>()
            .unwrap())
        .clone(),
        operations: dispatch.operations().unwrap(),
        dispatch: dispatch.clone(),
    });
    let client = InspectorClient::new(local.clone());
    assert_runtime_pages(&client, &root).await;
    assert_declaration_pages(&client).await;
    let configuration = rsi_configuration_api::ConfigurationClient::new(local.clone());
    let mut offset = 0;
    let mut previous = String::new();
    let mut saw_visible = false;
    let mut saw_disabled = false;
    loop {
        let page = configuration
            .plugins(rsi_configuration_api::PluginStatusRequest {
                offset,
                limit: 3,
                ..Default::default()
            })
            .await
            .unwrap();
        let encoded = serde_json::to_string(&page).unwrap();
        for private in [
            "do-not-serialize-config",
            "disabled-config",
            &root.to_string_lossy(),
        ] {
            assert!(!encoded.contains(private));
        }
        for row in page.plugins {
            assert!(previous < row.instance);
            if row.instance == "visible" {
                assert!(row.enabled);
                assert_eq!(
                    row.observed.as_ref().unwrap().state,
                    rsi_configuration_api::PluginLifecycle::Active
                );
                saw_visible = true;
            }
            if row.instance == "disabled-child" {
                assert!(!row.enabled);
                assert!(row.observed.is_none());
                saw_disabled = true;
            }
            previous = row.instance;
        }
        let Some(next) = page.next_offset else {
            break;
        };
        offset = next;
    }
    assert!(saw_visible && saw_disabled);
    assert_preset_and_resident_views(&configuration, &host, &root, &prepares, &provider).await;
    #[cfg(unix)]
    {
        let native = client.native().await.unwrap();
        assert_eq!(native["health"], "ready");
        assert_eq!(native["staging_bytes"], "0");
    }
    #[cfg(not(unix))]
    assert!(matches!(client.native().await, Err(ApiError::Unavailable)));
    assert_local_access_and_requests(&local).await;
    drop(client);
    assert!(host.shutdown().await.is_clean());
    assert!(matches!(dispatch.operations(), Err(ApiError::ShuttingDown)));
    let client = InspectorClient::new(local);
    assert!(client.runtime(&RuntimeRequest::default()).await.is_err());
}

fn write_inspected_preset(root: &std::path::Path, instance: &str) {
    let preset = root.join("config/agent-presets/inspect");
    std::fs::create_dir_all(&preset).unwrap();
    std::fs::write(
        preset.join("agent.profile.toml"),
        format!(
            r#"format = 1
[[steps]]
kind = "plugin"
id = "context"
plugin = "rsi.agent.context.default"
[[steps]]
kind = "plugin"
id = "{instance}"
plugin = "fixture.agent-inspect"
config = {{ secret = "do-not-serialize-agent-config" }}
"#
        ),
    )
    .unwrap();
}

#[allow(clippy::too_many_lines)] // One generation-change scenario retains the same pin and preparation counter.
async fn assert_preset_and_resident_views(
    client: &rsi_configuration_api::ConfigurationClient,
    host: &rsi_host::RunningHost,
    root: &std::path::Path,
    prepares: &std::sync::atomic::AtomicUsize,
    provider: &tokio::net::TcpListener,
) {
    use rsi_agent_session_protocol::{
        AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId, TurnId,
    };
    use rsi_agent_turn_protocol::{SubmitSession, SubmitTurn};
    use rsi_configuration_api::{PluginAvailability, PluginStatusRequest, PluginStatusTarget};
    use std::sync::atomic::Ordering;
    let count = prepares.load(Ordering::SeqCst);
    let preview = PluginStatusRequest {
        target: PluginStatusTarget::Preset {
            id: AgentPresetId::new("inspect").unwrap(),
        },
        ..Default::default()
    };
    let a = client.plugins(preview.clone()).await.unwrap();
    assert!(a.plugins.iter().any(|row| row.instance == "source-a"));
    assert!(a.plugins.iter().all(|row| row.observed.is_none()));
    assert_eq!(prepares.load(Ordering::SeqCst), count);
    let composition = host
        .lookup_local::<rsi_agent_composition_protocol::AgentCompositionContract>()
        .unwrap();
    let pin = composition
        .pin(&AgentPresetId::new("inspect").unwrap(), None)
        .await
        .unwrap();
    let header = SessionHeader::new_local(
        SessionId::new("inspected-session").unwrap(),
        1,
        root.to_str().unwrap(),
        AgentPresetId::new("inspect").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "system",
            rsi_ai_protocol::ModelRef::new("fixture", "fixture-model").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap();
    let target = header.session_id().clone();
    let turns = host
        .lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
        .unwrap();
    let submitted = turns
        .submit(SubmitTurn {
            session: SubmitSession::Fresh(
                rsi_agent_composition_protocol::PreparedFreshSession::new(header, pin).unwrap(),
            ),
            turn_id: TurnId::new("inspection-turn").unwrap(),
            text: "inspection".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    // Hold the live model request through inspection. A settled Session may be evicted.
    let _request = tokio::time::timeout(std::time::Duration::from_secs(10), provider.accept())
        .await
        .expect("model request")
        .unwrap();
    write_inspected_preset(root, "source-b");
    let count = prepares.load(Ordering::SeqCst);
    let b = client.plugins(preview).await.unwrap();
    assert!(b.plugins.iter().any(|row| row.instance == "source-b"));
    assert_ne!(a.context.source_digest, b.context.source_digest);
    let resident = client
        .plugins(PluginStatusRequest {
            target: PluginStatusTarget::Session {
                target: target.clone(),
            },
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(resident.context.availability, PluginAvailability::Ready);
    assert!(
        resident
            .plugins
            .iter()
            .any(|row| row.instance == "source-a")
    );
    assert!(
        !resident
            .plugins
            .iter()
            .any(|row| row.instance == "source-b")
    );
    for page in [&a, &b, &resident] {
        let bytes = serde_json::to_string(page).unwrap();
        assert!(!bytes.contains("do-not-serialize-agent-config"));
        assert!(!bytes.contains(root.to_str().unwrap()));
    }
    turns
        .cancel(&target, &submitted.turn_id, None)
        .await
        .unwrap();
    turns.wait_idle(&target).await.unwrap();
    let cold = client
        .plugins(PluginStatusRequest {
            target: PluginStatusTarget::Session { target },
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(cold.context.availability, PluginAvailability::NotResident);
    assert!(cold.plugins.is_empty());
    let presets = root.join("config/agent-presets");
    for index in 0..=256 {
        std::fs::create_dir(presets.join(format!("unrelated-{index}"))).unwrap();
    }
    let inspect = |id| PluginStatusRequest {
        target: PluginStatusTarget::Preset {
            id: AgentPresetId::new(id).unwrap(),
        },
        ..Default::default()
    };
    let selected = client.plugins(inspect("inspect")).await.unwrap();
    assert!(
        selected
            .plugins
            .iter()
            .any(|row| row.instance == "source-b")
    );
    let broken = client.plugins(inspect("unrelated-0")).await.unwrap();
    assert_eq!(broken.context.availability, PluginAvailability::Unavailable);
    assert_eq!(
        broken.context.preset_source,
        Some(rsi_configuration_api::PluginPresetSource::User)
    );
    assert!(client.plugins(inspect("absent-preset")).await.is_err());
    let wrong = SessionId::new("absent-session").unwrap();
    assert!(
        client
            .plugins(PluginStatusRequest {
                target: PluginStatusTarget::Session { target: wrong },
                ..Default::default()
            })
            .await
            .is_err()
    );
    assert_eq!(prepares.load(Ordering::SeqCst), count);
}

async fn assert_runtime_pages(client: &InspectorClient, root: &std::path::Path) {
    let mut after = None;
    let mut ids = std::collections::BTreeSet::new();
    let mut saw_effect = false;
    let mut saw_binding = false;
    loop {
        let page = client
            .runtime(&RuntimeRequest {
                after,
                maximum_fibers: 3,
                maximum_items: 2,
            })
            .await
            .unwrap();
        assert!(page["revision"].is_string());
        let rows = page["fibers"].as_array().unwrap();
        assert!(rows.len() <= 3);
        for row in rows {
            assert!(ids.insert(row["id"].as_str().unwrap().to_owned()));
            assert!(row["generation"].is_string());
            saw_effect |= !row["effects"]["items"].as_array().unwrap().is_empty();
            saw_binding |= row["dependencies"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["provider"].is_object());
        }
        let text = page.to_string();
        assert!(
            !text.contains("do-not-serialize-config")
                && !text.contains("secret-effect-label")
                && !text.contains(root.to_str().unwrap())
        );
        after = page["next_after"].as_str().map(str::to_owned);
        if after.is_none() {
            break;
        }
    }
    assert!(saw_effect && saw_binding);
}

async fn assert_declaration_pages(client: &InspectorClient) {
    let mut offset = 0;
    let mut disabled = false;
    let mut revision = None;
    loop {
        let page = client
            .profile(&PageRequest { offset, limit: 2 })
            .await
            .unwrap();
        if let Some(revision) = &revision {
            assert_eq!(revision, &page["revision"]);
        } else {
            revision = Some(page["revision"].clone());
        }
        for row in page["nodes"].as_array().unwrap() {
            disabled |= row["id"] == "disabled" && row["enabled"] == false;
        }
        assert!(!page.to_string().contains("disabled-config"));
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        offset = usize::try_from(next).unwrap();
    }
    assert!(disabled);
    let mut offset = 0;
    let mut active = false;
    loop {
        let page = client
            .profile(&PageRequest { offset, limit: 2 })
            .await
            .unwrap();
        assert!(page["status_revision"].is_string());
        for row in page["observed"].as_array().unwrap() {
            active |= row["id"] == "visible" && row["state"] == "active";
            assert_ne!(row["id"], "disabled-child");
        }
        let Some(next) = page["observed_next_offset"].as_u64() else {
            break;
        };
        offset = usize::try_from(next).unwrap();
    }
    assert!(
        active,
        "enabled configuration must be accompanied by an actual lifecycle observation"
    );
    let mut offset = 0;
    let mut factories = Vec::new();
    loop {
        let page = client
            .factories(&PageRequest { offset, limit: 4 })
            .await
            .unwrap();
        factories.extend(page["factories"].as_array().unwrap().iter().cloned());
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        offset = usize::try_from(next).unwrap();
    }
    assert!(
        factories
            .iter()
            .any(|row| row["identity"].to_string().contains("exact-revision"))
    );
    assert!(
        factories
            .iter()
            .any(|row| row["identity"].to_string().contains("rsi.inspector.api"))
    );
}

async fn assert_local_access_and_requests(local: &Local) {
    assert_eq!(
        local
            .operations
            .iter()
            .filter(|value| value.id.domain() == "inspector")
            .map(|operation| operation.id.name())
            .collect::<std::collections::BTreeSet<_>>(),
        std::collections::BTreeSet::from(["runtime", "profile", "factories", "native",])
    );
    for operation in local
        .operations
        .iter()
        .filter(|value| value.id.domain() == "inspector")
    {
        assert_eq!(operation.access, OperationAccess::Local);
        let remote = CallOrigin::Device(AuthenticatedDevice::new(
            DeviceId::from_bytes([7; 16]),
            tokio_util::sync::CancellationToken::new(),
        ));
        assert!(local.dispatch.admit(&operation.call(), remote).is_err());
        for invalid in [json!({"unknown": true}), json!({"maximum_items": 0})] {
            let bytes = ByteBudget::new(1024)
                .unwrap()
                .encode(&invalid, 1024)
                .unwrap();
            assert!(local.call(operation, bytes).await.is_err());
        }
    }
}
