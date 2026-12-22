//! Cross-edition (`core` vs `full`) composition manifest, absent-capability,
//! `rsi.node.runtime`, and Linux `Local`-without-`ssh` acceptance tests.

#[cfg(all(target_os = "linux", not(feature = "full")))]
use rsi::RunningRsi;
use rsi::{
    ApplicationCatalogMetadata, BuildEdition, COMPILED_CAPABILITIES, ENHANCEMENTS,
    HostProfileDocument, HostProfileId, PresetVisibility, ProfileSource, StandardComposition,
    product_protocols, shipped_presets,
};
use rsi_host::HostPaths;
use std::collections::{BTreeMap, BTreeSet};

fn temp_paths(root: &tempfile::TempDir) -> HostPaths {
    let base = root.path();
    HostPaths::new(
        base.join("config"),
        base.join("data"),
        base.join("state"),
        base.join("cache"),
        base.join("tmp"),
    )
    .unwrap()
}

fn minimal_composition(paths: HostPaths) -> StandardComposition {
    StandardComposition::new(
        paths,
        BTreeMap::new(),
        None,
        ApplicationCatalogMetadata::default(),
    )
}

#[tokio::test]
async fn edition_manifest_presets_protocols_and_capabilities_are_authoritative() {
    let root = tempfile::tempdir().unwrap();
    let paths = temp_paths(&root);
    let composition = minimal_composition(paths.clone());

    #[cfg(not(feature = "full"))]
    {
        assert_eq!(BuildEdition::CURRENT, BuildEdition::Core);
        assert!(COMPILED_CAPABILITIES.is_empty());
        assert!(ENHANCEMENTS.iter().all(|spec| !spec.compiled));
    }
    #[cfg(feature = "full")]
    {
        assert_eq!(BuildEdition::CURRENT, BuildEdition::Full);
        #[cfg(target_os = "linux")]
        assert_eq!(
            COMPILED_CAPABILITIES,
            &[
                "browser",
                "deploy-check",
                "extension-agent",
                "lsp",
                "program",
                "ssh"
            ]
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(
            COMPILED_CAPABILITIES,
            &["extension-agent", "lsp", "program"]
        );
        let compiled_from_table: Vec<&str> = ENHANCEMENTS
            .iter()
            .filter(|spec| spec.compiled)
            .map(|spec| spec.id)
            .collect();
        assert_eq!(compiled_from_table.as_slice(), COMPILED_CAPABILITIES);
    }

    let manager = rsi::AgentPresetManager::open_standard(&composition)
        .await
        .unwrap();
    let roster = manager.catalog().roster().await.unwrap();
    let listed_ids: BTreeSet<String> = roster
        .presets
        .iter()
        .map(|row| row.id.as_str().to_owned())
        .collect();
    let expected_public: BTreeSet<String> = shipped_presets()
        .into_iter()
        .filter(|spec| spec.visibility == PresetVisibility::Public)
        .map(|spec| spec.id.to_owned())
        .collect();
    assert_eq!(listed_ids, expected_public);
    assert!(
        !listed_ids.contains("acp-internal"),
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
    #[cfg(not(feature = "full"))]
    {
        assert!(!standard_plugins.contains("rsi.browser.tools"));
        assert!(!standard_plugins.contains("rsi.agent.program.tools"));
    }
    #[cfg(feature = "full")]
    {
        assert!(standard_plugins.contains("rsi.browser.tools"));
        assert!(!listed_ids.is_empty());
        assert!(listed_ids.contains("workflow"));
        #[cfg(target_os = "linux")]
        assert!(listed_ids.contains("deploy-check"));
    }

    let protocols: BTreeSet<String> = product_protocols().into_iter().map(|p| p.name).collect();
    #[cfg(not(feature = "full"))]
    {
        assert!(!protocols.contains("rsi.extension.agent"));
        assert!(!protocols.contains("rsi-deploy-check-api"));
        assert!(!protocols.contains("rsi.ssh.helper"));
    }
    #[cfg(feature = "full")]
    {
        assert!(protocols.contains("rsi.extension.agent"));
        #[cfg(target_os = "linux")]
        {
            assert!(protocols.contains("rsi-deploy-check-api"));
            assert!(protocols.contains("rsi.ssh.helper"));
        }
    }
    assert!(manager.shutdown().await.is_clean());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_runtime_is_inert_when_disabled_and_activates_explicitly_in_core_without_workflow() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let canonical_root = root.path().canonicalize().unwrap();
    let paths = HostPaths::new(
        canonical_root.join("config"),
        canonical_root.join("data"),
        canonical_root.join("state"),
        canonical_root.join("cache"),
        canonical_root.join("tmp"),
    )
    .unwrap();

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

    // 2. Enabling node-runtime activates rsi.node.runtime cleanly even in slim core (no workflow).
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

    let root = tempfile::tempdir().unwrap();
    let paths = temp_paths(&root);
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
    let root = tempfile::tempdir().unwrap();
    let paths = temp_paths(&root);
    let composition = minimal_composition(paths.clone());

    let cases = [
        (
            "deploy-check",
            "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"deploy-check\"\nenabled = true\n",
        ),
        (
            "program",
            "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"p\"\nplugin = \"rsi.agent.program.runtime\"\n",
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
            contents: source.as_bytes().to_vec(),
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
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core_on_full_persisted_state_denies_protected_deploy_check_refuses_workflow_and_ssh_and_keeps_schedule()
 {
    use rsi_agent_session_protocol::{
        AgentPresetId, FrozenAgentSettings, SessionFact, SessionFactBody, SessionHeader, SessionId,
        SessionProtectionScope, TurnId,
    };
    use rsi_agent_store_protocol::{AppendBatch, SessionStore as _};
    use rsi_agent_store_sqlite::SqliteStore as SqliteSessionStore;
    use rsi_ai_protocol::ModelRef;
    use rsi_execution::{ExecutionCoordinates, ExecutionLocation, ExecutionTargetId};
    use rsi_sandbox::SandboxMode;
    use rsi_session_protocol::CreateSession;
    use std::sync::Arc;

    let root = tempfile::tempdir().unwrap();
    let paths = temp_paths(&root);
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    // Seed durable Agent Store as if authored by a `full` build.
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
    let seed_fact = |timestamp: u64| {
        Arc::new(
            SessionFact::new(
                1,
                timestamp,
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id: TurnId::new("turn-1").unwrap(),
                    text: "seed".into(),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap(),
        )
    };

    // 0. Standard-preset persisted control Session (proves the fixture model deployment
    // is genuinely registered and accepted on submit).
    let control_id = SessionId::new("std-control-001").unwrap();
    let control_header = SessionHeader::new_local(
        control_id.clone(),
        now.saturating_sub(1),
        workspace.to_str().unwrap(),
        AgentPresetId::new("standard").unwrap(),
        settings.clone(),
    )
    .unwrap();
    store
        .append(AppendBatch {
            session_id: control_id.clone(),
            expected_seq: 0,
            header: Some(control_header),
            facts: vec![seed_fact(now.saturating_sub(1))],
        })
        .await
        .unwrap();

    // 1. Protected deploy-check Session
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
    store
        .append(AppendBatch {
            session_id: protected_id.clone(),
            expected_seq: 0,
            header: Some(protected_header),
            facts: vec![seed_fact(now)],
        })
        .await
        .unwrap();

    // 2. Workflow-preset Session
    let workflow_id = SessionId::new("wf-session-001").unwrap();
    let workflow_header = SessionHeader::new_local(
        workflow_id.clone(),
        now + 1,
        workspace.to_str().unwrap(),
        AgentPresetId::new("workflow").unwrap(),
        settings.clone(),
    )
    .unwrap();
    store
        .append(AppendBatch {
            session_id: workflow_id.clone(),
            expected_seq: 0,
            header: Some(workflow_header),
            facts: vec![seed_fact(now + 1)],
        })
        .await
        .unwrap();

    // 3. Remote SSH Session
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
    store
        .append(AppendBatch {
            session_id: ssh_id.clone(),
            expected_seq: 0,
            header: Some(ssh_header),
            facts: vec![seed_fact(now + 2)],
        })
        .await
        .unwrap();
    drop(store);

    // Seed minimal default model & active fixture provider so `standard` submit succeeds.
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
        contents: profile_text.as_bytes().to_vec(),
        source: ProfileSource::User,
        path: Some(profile_path),
    };
    let composition = StandardComposition::new(
        paths.clone(),
        BTreeMap::from([(
            "RSI_OPENAI_COMPATIBLE_API_KEY".into(),
            rsi_credentials_protocol::SecretValue::new("fixture-secret").unwrap(),
        )]),
        None,
        ApplicationCatalogMetadata::default(),
    );
    let running = RunningRsi::boot_host_profile(composition, &fixture_profile)
        .await
        .unwrap();
    // Verify rsi-schedule controller is active in slim `core` independently of deploy-check.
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

    // Control case 1: persisted `standard` session with `fixture/fixture-model` passes model
    // deployment validation (reaching missing generation rather than an unregistered deployment),
    // proving the workflow session below fails specifically for `WorkflowUnavailable(Absent)`.
    let control_handle = service.attach(&control_id).await.unwrap();
    let control_err = control_handle
        .submit(rsi_session_protocol::SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: rsi_agent_session_protocol::MessageId::new("msg-ctrl-1").unwrap(),
            content: vec![rsi_session_protocol::SessionInput::Text {
                text: "control check".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        })
        .await
        .expect_err("seed-only standard session lacks a committed executable generation");
    assert!(
        !control_err.to_string().contains("not registered"),
        "fixture deployment must be registered and pass model validation: {control_err}"
    );
    drop(control_handle);

    // Protected deploy-check Session MUST be denied fail-closed (no policy plugin in `core`).
    assert!(
        matches!(
            service.attach(&protected_id).await,
            Err(rsi_session_protocol::SessionError::Api(
                rsi_api_protocol::ApiError::Unauthorized | rsi_api_protocol::ApiError::Unavailable
            ))
        ),
        "protected deploy-check Session must remain denied fail-closed under core edition"
    );

    // Workflow-preset Session: reading cold history stays readable without panic,
    // while submitting fails specifically with `WorkflowUnavailable(Absent)`.
    let workflow_handle = service.attach(&workflow_id).await.unwrap();
    assert_eq!(
        workflow_handle
            .header()
            .await
            .unwrap()
            .agent_preset_id()
            .as_str(),
        "workflow"
    );
    let submit_err = workflow_handle
        .submit(rsi_session_protocol::SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: rsi_agent_session_protocol::MessageId::new("msg-wf-1").unwrap(),
            content: vec![rsi_session_protocol::SessionInput::Text {
                text: "resume workflow".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        })
        .await
        .expect_err("submitting to a workflow-preset Session must fail cleanly under core edition");
    assert_eq!(
        submit_err,
        rsi_session_protocol::SessionError::WorkflowUnavailable(
            rsi_session_protocol::WorkflowRuntimeKind::Absent
        ),
        "expected WorkflowUnavailable(Absent), not unrelated model/deployment error"
    );
    drop(workflow_handle);

    // Remote SSH Session MUST NOT fall back to Local (explicit ApiError::Unavailable).
    assert_eq!(
        service.attach(&ssh_id).await.unwrap_err(),
        rsi_session_protocol::SessionError::Api(rsi_api_protocol::ApiError::Unavailable),
        "remote SSH Session must refuse with ApiError::Unavailable (no Local fallback)"
    );

    // Ordinary standard Session works cleanly and creating a new workflow Session fails with WorkflowUnavailable(Absent).
    let ws = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&workspace)
        .await
        .unwrap();
    assert_eq!(
        service
            .create(CreateSession {
                fork: None,
                workspace_id: ws.id.clone(),
                session_id: SessionId::new("core-wf-new-001").unwrap(),
                agent_preset_id: Some(AgentPresetId::new("workflow").unwrap()),
            })
            .await
            .unwrap_err(),
        rsi_session_protocol::SessionError::WorkflowUnavailable(
            rsi_session_protocol::WorkflowRuntimeKind::Absent
        ),
        "creating a workflow Session must return WorkflowUnavailable(Absent) under core edition"
    );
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
    // Control case 2: newly created `standard` session accepts submission with `fixture/fixture-model`.
    created
        .submit(rsi_session_protocol::SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: rsi_agent_session_protocol::MessageId::new("msg-std-ok-1").unwrap(),
            content: vec![rsi_session_protocol::SessionInput::Text {
                text: "ordinary standard session works".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        })
        .await
        .expect("standard session submit must succeed with registered fixture model");
    drop((created, service));
    assert!(running.shutdown().await.is_clean());
}

#[cfg(all(target_os = "linux", feature = "full"))]
#[tokio::test]
async fn full_with_deploy_check_disabled_previews_session_browser_independently() {
    let root = tempfile::tempdir().unwrap();
    let paths = temp_paths(&root);
    let profile_path = root.path().join("browser-only.profile.toml");
    let source = "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"deploy-check\"\nenabled = false\n[[steps]]\nkind = \"patch\"\ntarget = \"session-browser\"\nenabled = true\n";
    std::fs::write(&profile_path, source).unwrap();
    let doc = HostProfileDocument {
        package_lease: None,
        id: HostProfileId::new("browser-only").unwrap(),
        contents: source.as_bytes().to_vec(),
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
