//! Cross-edition (`core` vs `full`) composition manifest, absent-capability,
//! `rsi.node.runtime`, and Linux `Local`-without-`ssh` acceptance tests.

#[path = "support/home.rs"]
mod home;

#[cfg(all(target_os = "linux", not(feature = "full")))]
use rsi::RunningRsi;
use rsi::{
    ApplicationCatalogMetadata, BuildEdition, COMPILED_CAPABILITIES, ENHANCEMENTS,
    PresetVisibility, StandardComposition, product_protocols, shipped_presets,
};
#[cfg(any(target_os = "linux", not(feature = "full")))]
use rsi::{HostProfileDocument, HostProfileId, ProfileSource};
use rsi_host::HostPaths;
use std::collections::{BTreeMap, BTreeSet};

fn minimal_composition(paths: HostPaths) -> StandardComposition {
    StandardComposition::new(
        paths,
        BTreeMap::new(),
        None,
        ApplicationCatalogMetadata::default(),
    )
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn standard_service_declares_providers_before_their_consumers() {
    let (_root, paths) = home::isolated();
    let host = minimal_composition(paths).build_for_preview().unwrap();
    let profile = host.preview(rsi_host::Profile::default()).unwrap();
    let position = |plugin| {
        profile
            .leaves
            .iter()
            .position(|leaf| leaf.plugin_id == plugin)
            .unwrap_or_else(|| panic!("missing {plugin}"))
    };
    for (provider, consumer) in [
        ("rsi.configuration.access", "rsi.profile-leaves"),
        ("rsi.profile-leaves", "rsi.mcp.api"),
        ("rsi.api.connection", "rsi.execution.access"),
        ("rsi.execution.access", "rsi.workspace"),
        ("rsi.workspace", "rsi.session"),
        ("rsi.session", "rsi.history"),
        ("rsi.history", "rsi.history.api"),
    ] {
        assert!(
            position(provider) < position(consumer),
            "{provider} must precede {consumer}"
        );
    }
}

#[test]
fn edition_capabilities_match_the_manifest_and_protocols() {
    let full = cfg!(feature = "full");
    let full_linux = full && cfg!(target_os = "linux");
    assert_eq!(
        BuildEdition::CURRENT,
        if full {
            BuildEdition::Full
        } else {
            BuildEdition::Core
        }
    );
    let expected: &[&str] = if full_linux {
        &[
            "auto-review",
            "browser",
            "deploy-check",
            "extension-agent",
            "lsp",
            "program",
            "session-search",
            "ssh",
        ]
    } else if full {
        &[
            "auto-review",
            "extension-agent",
            "lsp",
            "program",
            "session-search",
        ]
    } else {
        &["auto-review", "program", "session-search"]
    };
    assert_eq!(COMPILED_CAPABILITIES, expected);
    let compiled_from_table: Vec<_> = ENHANCEMENTS
        .iter()
        .filter(|spec| spec.compiled)
        .map(|spec| spec.id)
        .collect();
    assert_eq!(compiled_from_table, expected);
    let protocols: BTreeSet<_> = product_protocols().into_iter().map(|p| p.name).collect();
    assert_eq!(protocols.contains("rsi.extension.agent"), full);
    assert_eq!(protocols.contains("rsi-deploy-check-api"), full_linux);
    assert_eq!(protocols.contains("rsi.ssh.helper"), full_linux);
}

#[tokio::test]
async fn edition_presets_match_the_public_roster_and_tools() {
    let (_root, paths) = home::isolated();
    let composition = minimal_composition(paths);
    let manager = rsi::AgentPresetManager::open_standard(&composition)
        .await
        .unwrap();
    let roster = manager.catalog().roster().await.unwrap();
    let listed_ids: Vec<_> = roster.presets.iter().map(|row| row.id.as_str()).collect();
    let expected_public: Vec<_> = shipped_presets()
        .iter()
        .filter(|spec| spec.visibility != PresetVisibility::Private)
        .map(|spec| spec.id)
        .collect();
    assert_eq!(listed_ids, expected_public);
    assert!(listed_ids.starts_with(&["ptc", "chat", "standard", "minimal"]));
    assert!(
        !listed_ids.contains(&"acp-internal"),
        "private acp-internal preset must never appear in the public roster"
    );

    let standard = manager
        .catalog()
        .compile_shared(&rsi_agent_presets::AgentPresetId::new("standard").unwrap())
        .unwrap();
    let standard_plugins: BTreeSet<&str> = standard
        .leaves()
        .iter()
        .map(|leaf| leaf.plugin().as_str())
        .collect();
    assert!(!standard_plugins.contains("rsi.agent.program.tools"));
    let full_linux = cfg!(all(feature = "full", target_os = "linux"));
    assert_eq!(standard_plugins.contains("rsi.browser.tools"), full_linux);
    assert_eq!(listed_ids.contains(&"deploy-check"), full_linux);
    assert!(!listed_ids.contains(&"creator"));

    assert!(manager.shutdown().await.is_clean());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_runtime_is_inert_when_disabled_and_activates_explicitly_in_both_editions() {
    use std::os::unix::fs::PermissionsExt as _;

    let (root, paths) = home::isolated();
    let canonical_root = root.path();

    // 1. Default standard profile keeps node-runtime disabled: zero probe/process launch.
    let marker = canonical_root.join("probe-ran");
    let fake_node = canonical_root.join("fake-node");
    let expected_arch = rsi_node_runtime::expected_node_arch();
    std::fs::write(
        &fake_node,
        format!(
            "#!/bin/sh\necho ran > '{}'\nprintf '{{\"version\":\"22.18.0\",\"arch\":\"{}\"}}'\n",
            marker.display(),
            expected_arch
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o700)).unwrap();

    let disabled_profile = canonical_root.join("disabled.profile.toml");
    std::fs::write(
        &disabled_profile,
        format!(
            "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nconfig = {{ node = {}, environment = [[\"PATH\", \"/usr/bin:/bin\"]] }}\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nenabled = false\n",
            serde_json::to_string(&fake_node).unwrap()
        ),
    )
    .unwrap();
    let host = minimal_composition(paths.clone())
        .build()
        .unwrap()
        .start_file(&disabled_profile)
        .await
        .unwrap();
    assert!(
        host.lookup_local::<rsi_node_runtime::NodeRuntimeContract>()
            .is_none()
    );
    assert!(
        !marker.exists(),
        "disabled node-runtime leaf must perform zero probing or process launches"
    );
    assert!(host.shutdown().await.is_clean());

    // 2. Enabling node-runtime activates rsi.node.runtime cleanly in both editions.
    let enabled_profile = canonical_root.join("enabled.profile.toml");
    std::fs::write(
        &enabled_profile,
        format!(
            "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nconfig = {{ node = {}, environment = [[\"PATH\", \"/usr/bin:/bin\"]] }}\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nenabled = true\n",
            serde_json::to_string(&fake_node).unwrap()
        ),
    )
    .unwrap();
    let host = minimal_composition(paths.clone())
        .build()
        .unwrap()
        .start_file(&enabled_profile)
        .await
        .unwrap();
    let mut changes = host.subscribe_profile();
    let runtime = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(rt) = host.lookup_local::<rsi_node_runtime::NodeRuntimeContract>() {
                break rt;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("node-runtime must activate explicitly in core edition");
    assert_eq!(runtime.executable(), fake_node.canonicalize().unwrap());
    assert!(marker.exists());
    assert!(host.shutdown().await.is_clean());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn linux_local_execution_works_without_ssh_and_remote_ssh_never_falls_back() {
    use rsi_api_protocol::{ApiError, CallOrigin};
    use rsi_execution::{
        ExecutionAdmissionKind, ExecutionLocation, ExecutionResolverContract, ExecutionTargetId,
    };

    let (root, paths) = home::isolated();
    let profile_path = root.path().join("no-ssh.profile.toml");
    #[cfg(feature = "full")]
    std::fs::write(
        &profile_path,
        "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"rsi.ssh-targets\"\nenabled = false\n",
    )
    .unwrap();
    #[cfg(not(feature = "full"))]
    std::fs::write(&profile_path, "format = 1\n").unwrap();

    let host = minimal_composition(paths.clone())
        .build()
        .unwrap()
        .start_file(&profile_path)
        .await
        .unwrap();
    let mut changes = host.subscribe_profile();
    let resolver = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            if let Some(resolver) = host.lookup_local::<ExecutionResolverContract>() {
                break resolver;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("execution resolver must activate without ssh");

    let visibility = resolver.visibility(&CallOrigin::Local).unwrap();
    let ssh_location = ExecutionLocation::Ssh {
        target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
    };
    assert!(visibility.locations().contains(&ExecutionLocation::Local));
    assert!(!visibility.locations().contains(&ssh_location));
    assert!(
        resolver
            .admit_for(
                &CallOrigin::Local,
                &ExecutionLocation::Local,
                ExecutionAdmissionKind::Operation
            )
            .is_ok()
    );
    assert!(
        resolver
            .lease(CallOrigin::Local, &ExecutionLocation::Local)
            .is_ok()
    );

    assert!(matches!(
        resolver.admit_for(
            &CallOrigin::Local,
            &ssh_location,
            ExecutionAdmissionKind::Operation
        ),
        Err(ApiError::Unavailable)
    ));
    assert!(matches!(
        resolver.lease(CallOrigin::Local, &ssh_location),
        Err(ApiError::Unavailable)
    ));
    assert!(host.shutdown().await.is_clean());
}

#[cfg(not(feature = "full"))]
#[tokio::test]
async fn core_absent_capabilities_fail_with_typed_recoverable_diagnostics() {
    let (root, paths) = home::isolated();
    let composition = minimal_composition(paths.clone());

    let cases = [
        (
            "deploy-check",
            "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"deploy-check\"\nenabled = true\n",
        ),
        (
            "lsp",
            "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"l\"\nplugin = \"rsi.lsp\"\n",
        ),
        (
            "browser",
            "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"b\"\nplugin = \"rsi.browser.session\"\n",
        ),
        (
            "ssh",
            "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"s\"\nplugin = \"rsi.ssh-targets\"\n",
        ),
    ];

    for (expected_capability, source) in cases {
        let path = root
            .path()
            .join(format!("{expected_capability}.profile.toml"));
        std::fs::write(&path, source).unwrap();
        let doc = HostProfileDocument {
            package_lease: None,
            id: HostProfileId::new(format!("test-{expected_capability}")).unwrap(),
            source: ProfileSource::User,
            path: Some(path),
        };
        let error = composition
            .preview_host(&doc)
            .expect_err("absent capability profile must fail preview");
        let text = error.to_string();
        assert!(
            text.contains(expected_capability),
            "expected missing capability `{expected_capability}` in diagnostic: {text}"
        );
        assert!(
            text.contains("core"),
            "expected active `core` edition in diagnostic: {text}"
        );
    }
}

#[cfg(all(target_os = "linux", not(feature = "full")))]
async fn seed_full_sessions(
    paths: &HostPaths,
    workspace: &std::path::Path,
) -> [rsi_agent_session_protocol::SessionId; 3] {
    use rsi_agent_session_protocol::{
        AgentPresetId, FrozenAgentSettings, SessionFact, SessionFactBody, SessionHeader, SessionId,
        SessionProtectionScope, TurnId,
    };
    use rsi_agent_store_protocol::{AppendBatch, SessionStore as _};
    use rsi_agent_store_sqlite::SqliteStore as SqliteSessionStore;
    use rsi_ai_protocol::ModelRef;
    use rsi_execution::{ExecutionCoordinates, ExecutionLocation, ExecutionTargetId};
    use rsi_sandbox::SandboxMode;
    use std::sync::Arc;

    let store_dir = paths.state().join("agent");
    let store = SqliteSessionStore::open(&store_dir).unwrap();
    let now = 1_750_000_000_000_u64;
    let settings = FrozenAgentSettings::new(
        "default",
        "system",
        ModelRef::new("fixture", "fixture-model").unwrap(),
        SandboxMode::WorkspaceWrite,
        false,
    )
    .unwrap();
    let control_id = SessionId::new("std-control-001").unwrap();
    let control_header = SessionHeader::new_local(
        control_id.clone(),
        now - 1,
        workspace.to_str().unwrap(),
        AgentPresetId::new("standard").unwrap(),
        settings.clone(),
    )
    .unwrap();
    let protected_id = SessionId::new("dc-protected-001").unwrap();
    let protected_header = SessionHeader::new_local(
        protected_id.clone(),
        now,
        workspace.to_str().unwrap(),
        AgentPresetId::new("deploy-check").unwrap(),
        settings.clone(),
    )
    .unwrap()
    .with_protection(SessionProtectionScope::new("deploy-check", "source:preview").unwrap())
    .unwrap();
    let ssh_id = SessionId::new("ssh-session-001").unwrap();
    let ssh_target = ExecutionTargetId::parse("b".repeat(32)).unwrap();
    let ssh_coords = ExecutionCoordinates::new(
        ExecutionLocation::Ssh { target: ssh_target },
        "/remote/workspace",
    )
    .unwrap();
    let ssh_header = SessionHeader::new(
        ssh_id.clone(),
        now + 2,
        ssh_coords,
        AgentPresetId::new("standard").unwrap(),
        settings,
    )
    .unwrap();
    for header in [control_header, protected_header, ssh_header] {
        let fact = SessionFact::new(
            1,
            header.created_at_ms(),
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: TurnId::new("turn-1").unwrap(),
                text: "seed".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![Arc::new(fact)],
            })
            .await
            .unwrap();
    }
    [control_id, protected_id, ssh_id]
}

#[cfg(all(target_os = "linux", not(feature = "full")))]
async fn boot_core_with_fixture(paths: HostPaths) -> RunningRsi {
    std::fs::create_dir_all(paths.config()).unwrap();
    std::fs::write(
        paths.config().join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "rsi.agent": {
                "default_model": {"deployment": "fixture", "model": "fixture-model"}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let profile_path = paths
        .config()
        .join("host-profiles/core-test/host.profile.toml");
    std::fs::create_dir_all(profile_path.parent().unwrap()).unwrap();
    let profile_text = r#"format = 1

[[steps]]
kind = "plugin"
id = "fixture-provider"
plugin = "rsi.ai.provider.openai-compatible"

[steps.config]
deployment = "fixture"
endpoint = "http://127.0.0.1:1"
path = "/v1/chat/completions"
allow_image_input = false
credential = { owner = "rsi.ai.provider.openai-compatible", slot = "default" }

[steps.config.language_models.fixture-model]
context_window_tokens = 128000
default_output_reserve_tokens = 4096
max_output_reserve_tokens = 16384
"#;
    std::fs::write(&profile_path, profile_text).unwrap();
    let fixture_profile = HostProfileDocument {
        package_lease: None,
        id: HostProfileId::new("core-test").unwrap(),
        source: ProfileSource::User,
        path: Some(profile_path),
    };
    let composition = StandardComposition::new(
        paths,
        BTreeMap::from([(
            "RSI_OPENAI_COMPATIBLE_API_KEY".into(),
            rsi_credentials_protocol::SecretValue::new("fixture-secret").unwrap(),
        )]),
        None,
        ApplicationCatalogMetadata::default(),
    );
    RunningRsi::boot_host_profile(composition, &fixture_profile)
        .await
        .unwrap()
}

#[cfg(all(target_os = "linux", not(feature = "full")))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core_on_full_persisted_state_denies_protected_deploy_check_and_ssh_and_keeps_schedule() {
    use rsi_agent_session_protocol::{AgentPresetId, SessionId};
    use rsi_session_protocol::CreateSession;

    let (root, paths) = home::isolated();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let [control_id, protected_id, ssh_id] = seed_full_sessions(&paths, &workspace).await;
    let running = boot_core_with_fixture(paths).await;
    assert!(
        running
            .inspect(rsi_meta::InspectionRequest::default())
            .unwrap()
            .profile_status
            .observed()
            .iter()
            .any(|row| row.id().as_str() == "rsi-schedule-controller"
                && matches!(row.state(), rsi_host::ProfileInstanceState::Active)),
        "rsi-schedule-controller must run independently in slim core edition"
    );
    let service = running.session_service().unwrap();

    let control_handle = service.attach(&control_id).await.unwrap();
    let control_err = control_handle
        .submit(input("msg-ctrl-1", "control check"))
        .await
        .expect_err("seed-only standard session lacks a committed executable generation");
    assert!(
        !control_err.to_string().contains("not registered"),
        "fixture deployment must be registered and pass model validation: {control_err}"
    );
    drop(control_handle);

    assert!(
        matches!(
            service.attach(&protected_id).await,
            Err(rsi_session_protocol::SessionError::Api(
                rsi_api_protocol::ApiError::Unauthorized | rsi_api_protocol::ApiError::Unavailable
            ))
        ),
        "protected deploy-check Session must remain denied fail-closed under core edition"
    );

    assert_eq!(
        service.attach(&ssh_id).await.unwrap_err(),
        rsi_session_protocol::SessionError::Api(rsi_api_protocol::ApiError::Unavailable),
        "remote SSH Session must refuse with ApiError::Unavailable (no Local fallback)"
    );

    let ws = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&workspace)
        .await
        .unwrap();
    let creator = service
        .create(CreateSession {
            fork: None,
            workspace_id: ws.id.clone(),
            session_id: SessionId::new("core-creator-001").unwrap(),
            agent_preset_id: Some(AgentPresetId::new("creator").unwrap()),
        })
        .await
        .unwrap();
    assert_eq!(
        creator.header().await.unwrap().agent_preset_id().as_str(),
        "creator"
    );
    drop(creator);
    let created = service
        .create(CreateSession {
            fork: None,
            workspace_id: ws.id,
            session_id: SessionId::new("core-normal-001").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    assert_eq!(
        created.header().await.unwrap().session_id().as_str(),
        "core-normal-001"
    );
    created
        .submit(input("msg-std-ok-1", "ordinary standard session works"))
        .await
        .expect("standard session submit must succeed with registered fixture model");
    drop((created, service));
    assert!(running.shutdown().await.is_clean());
}

#[cfg(all(target_os = "linux", not(feature = "full")))]
fn input(id: &str, text: &str) -> rsi_session_protocol::SubmitInput {
    rsi_session_protocol::SubmitInput {
        origin: rsi_session_protocol::SubmissionOrigin::User,
        attribution: None,
        reasoning_effort: None,
        delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        message_id: rsi_agent_session_protocol::MessageId::new(id).unwrap(),
        content: vec![rsi_session_protocol::SessionInput::Text { text: text.into() }]
            .try_into()
            .unwrap(),
        model: None,
        sandbox: None,
    }
}

#[cfg(all(target_os = "linux", feature = "full"))]
#[tokio::test]
async fn full_with_deploy_check_disabled_previews_session_browser_independently() {
    let (root, paths) = home::isolated();
    let profile_path = root.path().join("browser-only.profile.toml");
    let source = "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"deploy-check\"\nenabled = false\n[[steps]]\nkind = \"patch\"\ntarget = \"session-browser\"\nenabled = true\n";
    std::fs::write(&profile_path, source).unwrap();
    let doc = HostProfileDocument {
        package_lease: None,
        id: HostProfileId::new("browser-only").unwrap(),
        source: ProfileSource::User,
        path: Some(profile_path),
    };
    let preview = minimal_composition(paths).preview_host(&doc).unwrap();
    let enabled_ids: BTreeSet<&str> = preview
        .profile
        .leaves
        .iter()
        .map(|leaf| leaf.instance_id.as_str())
        .collect();
    assert!(enabled_ids.contains("session-browser"));
    assert!(
        !enabled_ids.contains("deploy-check"),
        "deploy-check must remain disabled while session-browser is enabled"
    );
}
