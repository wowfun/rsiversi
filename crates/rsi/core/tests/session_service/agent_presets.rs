use super::*;
use rsi_agent_session_protocol::AgentPresetId;
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin, OperationSpec};
use rsi_configuration_api::agent_presets::{
    AgentPresetDelete, AgentPresetDocument, AgentPresetDocumentError, AgentPresetDraft,
    AgentPresetEditError, AgentPresetFormat, AgentPresetPut, AgentPresetsClient,
    AgentPresetsOperation,
};
use serde_json::json;

async fn invoke(
    running: &RunningRsi,
    origin: CallOrigin,
    spec: OperationSpec,
    input: serde_json::Value,
) -> Result<ApiOutput, ApiError> {
    running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), origin)?
        .invoke(ByteBudget::default().encode(&input, spec.maximum_request_bytes)?)
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preset_catalog_reads_observe_source_edits_and_distinguish_missing_from_broken() {
    let fixture = fixture("http://127.0.0.1:1");
    let daemon = DaemonFixture::new(&fixture).await;
    let client = AgentPresetsClient::new(daemon.connection.api_client());
    let id = AgentPresetId::new("read-test").unwrap();
    assert!(client.resolve(Some(&id)).await.unwrap().is_none());
    assert!(matches!(
        client.document(&id).await.unwrap(),
        Err(AgentPresetDocumentError::NotFound)
    ));
    let directory = fixture.paths.config().join("agent-presets/read-test");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("agent.profile.toml");
    std::fs::write(&path, "invalid TOML").unwrap();
    let row = client
        .list()
        .await
        .unwrap()
        .presets
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert!(row.broken.is_some());
    assert!(
        client
            .resolve(Some(&id))
            .await
            .unwrap()
            .unwrap()
            .broken
            .is_some()
    );
    assert_eq!(
        client.document(&id).await.unwrap().unwrap().content,
        "invalid TOML"
    );
    // Repair the same winning entry without restarting or refreshing a shadow catalog.
    let content = include_str!("../../presets/standard/agent.profile.toml");
    std::fs::write(&path, content).unwrap();
    std::fs::write(
        directory.join("preset.toml"),
        "name = '读取测试'\ndescription = 'Native preset source'\n",
    )
    .unwrap();
    let row = client
        .list()
        .await
        .unwrap()
        .presets
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert!(row.broken.is_none());
    assert_eq!(row.name.as_deref(), Some("读取测试"));
    let document = client.document(&id).await.unwrap().unwrap();
    assert!(matches!(document.format, AgentPresetFormat::Toml));
    assert_eq!(document.content, content);
    assert_eq!(document.name, row.name);
    assert_eq!(document.description, row.description);
    std::fs::write(&path, format!("{content}\n# exact source edit\n")).unwrap();
    assert_eq!(
        client.document(&id).await.unwrap().unwrap().content,
        format!("{content}\n# exact source edit\n")
    );
    let root = directory.parent().unwrap();
    for i in 0..=rsi_agent_presets::MAX_ROSTER_ROWS {
        std::fs::write(root.join(format!(".unrelated-{i}")), []).unwrap();
    }
    assert!(matches!(client.list().await, Err(ApiError::Capacity)));
    let found = client.resolve(Some(&id)).await.unwrap().unwrap();
    assert_eq!(found.id, id);
    assert!(found.broken.is_none());
    assert_eq!(
        client.resolve(None).await.unwrap().unwrap().id.as_str(),
        "ptc"
    );
    let absent = AgentPresetId::new("absent").unwrap();
    assert!(client.resolve(Some(&absent)).await.unwrap().is_none());
    assert!(matches!(
        client.document(&absent).await.unwrap(),
        Err(AgentPresetDocumentError::NotFound)
    ));
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preset_operations_require_the_actual_callers_configuration_grant() {
    let fixture = fixture("http://127.0.0.1:1");
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let device = running
        .device_administration()
        .unwrap()
        .register("ungranted")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    for (revision, granted) in [(None, false), (Some("0"), true), (Some("1"), false)] {
        if let Some(revision) = revision {
            invoke(
                &running,
                CallOrigin::Local,
                rsi_configuration_api::ConfigurationOperation::SetGrant.spec(),
                json!({"device":device.record.id,"expected_revision":revision,"granted":granted}),
            )
            .await
            .unwrap();
        }
        for (operation, input) in [
            (AgentPresetsOperation::List, json!({})),
            (AgentPresetsOperation::Resolve, json!({"id":"standard"})),
            (AgentPresetsOperation::Document, json!({"id":"standard"})),
            (AgentPresetsOperation::Form, json!({"content":"format = 1"})),
            (
                AgentPresetsOperation::Put,
                json!({"action":"copy","source":"standard","id":"per-device"}),
            ),
        ] {
            let result = invoke(&running, origin.clone(), operation.spec(), input).await;
            if granted {
                assert!(matches!(result, Ok(ApiOutput::Reply(_))), "{result:?}");
            } else {
                assert!(matches!(result, Err(ApiError::Unauthorized)), "{result:?}");
            }
        }
        let expected = if granted {
            let result = invoke(
                &running,
                origin.clone(),
                AgentPresetsOperation::Document.spec(),
                json!({"id":"per-device"}),
            )
            .await
            .unwrap();
            let ApiOutput::Reply(message) = result else {
                panic!("finite document reply")
            };
            let document: AgentPresetDocument =
                serde_json::from_slice(message.json.as_bytes()).unwrap();
            document.revision.unwrap()
        } else {
            "forged".into()
        };
        let deletion = invoke(
            &running,
            origin.clone(),
            AgentPresetsOperation::Delete.spec(),
            json!({"id":"per-device", "expected":expected}),
        )
        .await;
        if granted {
            assert!(matches!(deletion, Ok(ApiOutput::Reply(_))), "{deletion:?}");
        } else {
            assert!(
                matches!(deletion, Err(ApiError::Unauthorized)),
                "{deletion:?}"
            );
        }
        assert!(
            !fixture
                .paths
                .config()
                .join("agent-presets/per-device")
                .exists()
        );
    }
    let spec = AgentPresetsOperation::Document.spec();
    for input in [
        json!({"id":"../standard"}),
        json!({"id":"standard", "path":"elsewhere"}),
    ] {
        let result = invoke(&running, CallOrigin::Local, spec.clone(), input).await;
        assert!(matches!(result, Err(ApiError::Invalid(_))), "{result:?}");
    }
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authoring_copies_preflights_and_fences_both_native_writes() {
    let fixture = fixture("http://127.0.0.1:1");
    let daemon = DaemonFixture::new(&fixture).await;
    let client = AgentPresetsClient::new(daemon.connection.api_client());
    let standard = AgentPresetId::new("standard").unwrap();
    let id = AgentPresetId::new("personal").unwrap();
    let asset = client.document(&standard).await.unwrap().unwrap();
    assert!(asset.revision.is_none() && asset.controls.is_empty());
    assert!(matches!(
        client
            .delete(&AgentPresetDelete {
                id: standard.clone(),
                expected: "forged".into()
            })
            .await
            .unwrap(),
        Err(AgentPresetEditError::ReadOnly)
    ));
    let copy = AgentPresetPut::Copy {
        source: standard,
        id: id.clone(),
        name: Some("Personnelle".into()),
    };
    client.put(&copy).await.unwrap().unwrap();
    assert!(matches!(
        client.put(&copy).await.unwrap(),
        Err(AgentPresetEditError::Exists)
    ));
    let original = client.document(&id).await.unwrap().unwrap();
    assert_eq!(original.content, asset.content);
    assert!(
        original
            .controls
            .iter()
            .any(|control| control.id == "todo" && control.enabled)
    );
    let revision = original.revision.unwrap();
    let draft = AgentPresetDraft {
        content: original.content.clone(),
        changes: std::collections::BTreeMap::from([("todo".into(), false)]),
    };
    let preview = client.form(&draft).await.unwrap().unwrap().content.unwrap();
    assert_ne!(preview, original.content);
    let invalid = AgentPresetPut::Edit {
        id: id.clone(),
        expected: revision.clone(),
        draft: AgentPresetDraft {
            content: "[invalid-secret-example".into(),
            changes: BTreeMap::new(),
        },
    };
    let Err(AgentPresetEditError::Invalid { reason }) = client.put(&invalid).await.unwrap() else {
        panic!("invalid proposal should be rejected");
    };
    assert!(!reason.contains("invalid-secret-example"));
    assert_eq!(
        client.document(&id).await.unwrap().unwrap().content,
        original.content
    );
    let edit = AgentPresetPut::Edit {
        id: id.clone(),
        expected: revision.clone(),
        draft,
    };
    client.put(&edit).await.unwrap().unwrap();
    assert!(matches!(
        client.put(&edit).await.unwrap(),
        Err(AgentPresetEditError::Conflict)
    ));
    let mut remove = AgentPresetDelete {
        id: id.clone(),
        expected: revision,
    };
    assert!(matches!(
        client.delete(&remove).await.unwrap(),
        Err(AgentPresetEditError::Conflict)
    ));
    let saved = client.document(&id).await.unwrap().unwrap();
    assert_eq!(saved.content, preview);
    assert_eq!(saved.name.as_deref(), Some("Personnelle"));
    assert!(
        saved
            .controls
            .iter()
            .any(|control| control.id == "todo" && !control.enabled)
    );
    remove.expected = saved.revision.unwrap();
    client.delete(&remove).await.unwrap().unwrap();
    assert!(client.resolve(Some(&id)).await.unwrap().is_none());
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mode_visibility_is_sparse_and_cannot_replace_the_saved_choice() {
    use rsi_configuration_api::agent_presets::{ModeVisibility, SetLegacy};
    let fixture = fixture("http://127.0.0.1:1");
    let path = fixture.paths.config().join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    settings["rsi.agent-presets"] = json!({"default":"chat"});
    std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
    let daemon = DaemonFixture::new(&fixture).await;
    let client = AgentPresetsClient::new(daemon.connection.api_client());
    let list = client.list().await.unwrap();
    assert_eq!(list.default.as_str(), "chat");
    assert!(!list.legacy_enabled);
    assert!(!list.presets.iter().any(|row| row.id.as_str() == "creator"));
    for (id, expected) in [
        ("ptc", ModeVisibility::Offered),
        ("chat", ModeVisibility::Offered),
        ("standard", ModeVisibility::Legacy),
        ("minimal", ModeVisibility::Hidden),
    ] {
        assert_eq!(
            list.presets
                .iter()
                .find(|row| row.id.as_str() == id)
                .unwrap()
                .visibility,
            expected
        );
    }
    let edit = SetLegacy {
        version: list.version,
        enabled: true,
    };
    let version = client.set_legacy(&edit).await.unwrap().unwrap();
    assert!(matches!(
        client.set_legacy(&edit).await.unwrap(),
        Err(AgentPresetEditError::Conflict)
    ));
    let list = client.list().await.unwrap();
    assert!(list.legacy_enabled);
    assert_eq!(list.default.as_str(), "chat");
    assert_eq!(list.version, version);
    client
        .set_legacy(&SetLegacy {
            version,
            enabled: false,
        })
        .await
        .unwrap()
        .unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["rsi.agent-presets"], json!({"default":"chat"}));
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_resume_commits_the_creator_alias_and_keeps_it_after_user_source_returns() {
    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let dir = fixture.paths.config().join("agent-presets/creator");
    let id = SessionId::new("creator-alias").unwrap();
    for (i, present) in [true, false, true, false].into_iter().enumerate() {
        if present {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("agent.profile.toml"),
                concat!(
                    include_str!("../../presets/standard/agent.profile.toml"),
                    "\n",
                    include_str!("../../presets/ptc/agent.profile.toml")
                ),
            )
            .unwrap();
        } else {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let running = fixture.boot().await;
        let service = running.session_service().unwrap();
        let session = if i == 0 {
            service
                .create(CreateSession {
                    fork: None,
                    workspace_id: running
                        .workspace_registry()
                        .unwrap()
                        .get_or_create(&fixture.workspace)
                        .await
                        .unwrap()
                        .id,
                    session_id: id.clone(),
                    agent_preset_id: Some(AgentPresetId::new("creator").unwrap()),
                })
                .await
                .unwrap()
        } else {
            service.attach(&id).await.unwrap()
        };
        assert_eq!(
            session.header().await.unwrap().agent_preset_id().as_str(),
            "creator"
        );
        run_message_to_terminal(&session, &format!("alias-{i}")).await;
        {
            let requests = requests.lock().unwrap();
            let tools = requests[i]["tools"].as_array().unwrap();
            assert_eq!(
                tools
                    .iter()
                    .any(|tool| tool["function"]["name"] == "run_code"),
                i == 0
            );
        }
        drop(session);
        drop(service);
        assert!(running.shutdown().await.is_clean());
    }
    provider.abort();
}
