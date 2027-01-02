use super::*;
use rsi_agent_session_protocol::{
    AgentControlRecordBody, ApprovalPromptPolicy, CommandArguments, ContributionId,
    DomainRequestId, SessionCommandInvocation, SessionPermission,
};

#[tokio::test]
async fn selected_permission_is_committed_once_and_restored_from_the_session_store() {
    let fixture = fixture("http://127.0.0.1:1");
    let alternate = rsi_agent_session_protocol::AgentPresetId::new("context-only").unwrap();
    let directory = fixture.paths.config().join("agent-presets/context-only");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("agent.profile.toml"),
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"rsi.agent.context.default\"\n").unwrap();
    let running = fixture.boot().await;
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let session_id = SessionId::new("permission-selected").unwrap();
    let handle = create_in_workspace(&running, workspace.id.clone(), session_id.clone()).await;
    let command = ContributionId::new(SessionPermission::COMMAND).unwrap();
    assert!(
        handle
            .commands()
            .await
            .unwrap()
            .commands()
            .iter()
            .any(|entry| entry.id() == &command)
    );
    let selected = SessionPermission {
        preset: "danger-full-access".into(),
        sandbox: rsi_sandbox::SandboxMode::DangerFullAccess,
        approval: ApprovalPromptPolicy::Never,
    };
    let inherited_id = assert_default_inheritance(&running, &handle, workspace.id, &selected).await;
    let request_id = DomainRequestId::new("choose-full-access").unwrap();
    let revision = handle.prepare_application_commands(None).await.unwrap();
    let invocation = SessionCommandInvocation {
        command,
        request_id: request_id.clone(),
        expected_revision: revision,
        arguments: CommandArguments::new(serde_json::json!("danger-full-access")).unwrap(),
    };
    let receipt = handle.execute_command(invocation.clone()).await.unwrap();
    assert_eq!(handle.execute_command(invocation).await.unwrap(), receipt);
    let original = handle.header().await.unwrap().agent_preset_id().clone();
    let (revision, changed) = handle.select_agent_preset(alternate.clone()).await.unwrap();
    assert!(changed);
    assert!(matches!(
        revision,
        rsi_agent_session_protocol::CommandRevision::Durable { .. }
    ));
    assert_eq!(
        handle.select_agent_preset(alternate.clone()).await.unwrap(),
        (revision, false)
    );
    assert!(
        !handle
            .commands()
            .await
            .unwrap()
            .commands()
            .iter()
            .any(|entry| entry.id().as_str() == SessionPermission::COMMAND)
    );
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let restarted = fixture.boot().await;
    let inherited = restarted
        .session_service()
        .unwrap()
        .attach(&inherited_id)
        .await
        .unwrap();
    let inherited_header = inherited.header().await.unwrap();
    assert_eq!(
        inherited_header.settings().sandbox(),
        rsi_sandbox::SandboxMode::DangerFullAccess
    );
    assert_eq!(
        SessionPermission::initial_approval(&inherited_header),
        ApprovalPromptPolicy::Never
    );
    assert_eq!(inherited_header.settings().permission(), Some(&selected));
    drop(inherited);
    let handle = restarted
        .session_service()
        .unwrap()
        .attach(&session_id)
        .await
        .unwrap();
    assert_eq!(handle.header().await.unwrap().agent_preset_id(), &original);
    assert_eq!(handle.preset_view().await.unwrap().preset_id, alternate);
    assert!(handle.select_agent_preset(original).await.unwrap().1);
    assert_eq!(
        handle.command_status(&request_id).await.unwrap().unwrap(),
        receipt
    );
    assert_restored_permission(&handle, &request_id, selected).await;
    assert!(restarted.shutdown().await.is_clean());
}

#[tokio::test]
async fn workspace_mutations_follow_the_selected_permission_before_and_after_publication() {
    use rsi_agent_session_protocol::CommandRevision;
    use rsi_api_protocol::{ApiError, CallOrigin};
    use rsi_session_files::{FilesMutationError, FilesOperation};
    use serde_json::json;

    let fixture = fixture("http://127.0.0.1:1");
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "permission-for-files").await;
    let header = handle.header().await.unwrap();
    for durable in [false, true] {
        if durable {
            handle.prepare_application_commands(None).await.unwrap();
        }
        for mode in ["read-only", "workspace-write"] {
            let revision = handle.commands().await.unwrap().revision();
            assert_eq!(matches!(revision, CommandRevision::Durable { .. }), durable);
            let id = format!("set-{durable}-{mode}");
            handle
                .execute_command(SessionCommandInvocation {
                    command: ContributionId::new(SessionPermission::COMMAND).unwrap(),
                    request_id: DomainRequestId::new(&id).unwrap(),
                    expected_revision: revision,
                    arguments: CommandArguments::new(json!(mode)).unwrap(),
                })
                .await
                .unwrap();
            assert_eq!(handle.header().await.unwrap(), header);
            let result = wire_at(
                &running,
                CallOrigin::Local,
                FilesOperation::Create.spec(),
                json!({"target":header.session_id(),"input":{
                    "path":id,"kind":"file","content_base64":null,"create_parents":false
                }}),
            )
            .await;
            if mode == "read-only" {
                let Err(ApiError::Domain(body)) = result else {
                    panic!("expected read-only refusal, got {result:?}");
                };
                assert_eq!(
                    serde_json::from_slice::<FilesMutationError>(body.as_bytes()).unwrap(),
                    FilesMutationError::ReadOnly
                );
                assert!(!fixture.workspace.join(id).exists());
            } else {
                assert_eq!(result.unwrap()["body"]["path"], id);
                assert!(fixture.workspace.join(id).is_file());
            }
        }
    }
    drop(handle);
    assert!(running.shutdown().await.is_clean());
}

async fn assert_default_inheritance(
    running: &RunningRsi,
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    workspace_id: rsi_workspace_protocol::WorkspaceId,
    selected: &SessionPermission,
) -> SessionId {
    let settings = running.settings_access().unwrap();
    let before = settings.read("rsi.agent").await.unwrap();
    let applied = settings
        .set_fields(
            "rsi.agent",
            &before.version(),
            None,
            [("permission_default".into(), serde_json::json!(selected))]
                .into_iter()
                .collect(),
        )
        .await
        .unwrap();
    let inherited_id = SessionId::new("permission-inherited").unwrap();
    let inherited = create_in_workspace(running, workspace_id, inherited_id.clone()).await;
    assert_eq!(
        inherited.header().await.unwrap().settings().permission(),
        Some(selected)
    );
    assert!(
        handle
            .header()
            .await
            .unwrap()
            .settings()
            .permission()
            .is_none()
    );
    settings
        .replace("rsi.agent", &applied.version(), before.value.into_value())
        .await
        .unwrap();
    assert_eq!(
        inherited.header().await.unwrap().settings().permission(),
        Some(selected)
    );
    inherited.prepare_application_commands(None).await.unwrap();
    inherited_id
}

async fn assert_restored_permission(
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    request_id: &DomainRequestId,
    selected: SessionPermission,
) {
    let mut projections = handle.observe_projections().await.unwrap();
    let snapshot = projections.next().await.unwrap().unwrap();
    let view = snapshot
        .snapshot()
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == SessionPermission::VIEW)
        .unwrap();
    assert_eq!(view.view().unwrap().value(), &serde_json::json!(selected));
    drop(projections);
    let mut updates = handle.observe(ObservationCursor::default()).await.unwrap();
    let saved = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(update) = updates.next().await {
            if let SessionObservation::Control { record, .. } = update.unwrap()
                && let AgentControlRecordBody::DomainStateCommitted { commit } = record.body()
                && commit.request_id() == Some(request_id)
            {
                return SessionPermission::from_snapshot(commit.updates()[0].snapshot()).unwrap();
            }
        }
        None
    })
    .await
    .unwrap();
    assert_eq!(saved, Some(selected));
}

async fn policy(handle: &Arc<dyn rsi_session_protocol::SessionHandle>) -> serde_json::Value {
    let mut updates = handle.observe_projections().await.unwrap();
    let view = updates.next().await.unwrap().unwrap();
    permission_view(&view).clone()
}

fn permission_view(view: &rsi_session_protocol::ProjectionSnapshot) -> &serde_json::Value {
    view.snapshot()
        .entries()
        .iter()
        .find(|entry| entry.producer().as_str() == SessionPermission::VIEW)
        .unwrap()
        .view()
        .unwrap()
        .value()
}

pub(super) async fn edit(
    handle: &Arc<dyn rsi_session_protocol::SessionHandle>,
    command: &str,
    id: &str,
    args: serde_json::Value,
) -> SessionCommandInvocation {
    SessionCommandInvocation {
        command: ContributionId::new(command).unwrap(),
        request_id: DomainRequestId::new(id).unwrap(),
        expected_revision: handle.commands().await.unwrap().revision(),
        arguments: CommandArguments::new(args).unwrap(),
    }
}

#[tokio::test]
async fn owner_rules_survive_restart_without_changing_the_default_or_granting_paired_devices_authority()
 {
    use rsi_api_protocol::{ApiError, CallOrigin};
    use serde_json::json;
    let fixture = fixture("http://127.0.0.1:1");
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "remember-owner").await;
    handle.prepare_application_commands(None).await.unwrap();
    let id = handle.header().await.unwrap().session_id().clone();
    let scope = json!({"tool_name":"read_file","request_sha256":"a".repeat(64),
        "coordinates":handle.header().await.unwrap().coordinates(),"sandbox":"read-only"});
    let rule = json!({"scope":scope,"allow":true});
    let save = json!({"action":"save","rule":rule});
    let command = edit(
        &handle,
        SessionPermission::REMEMBER,
        "save-read",
        save.clone(),
    )
    .await;
    let device = running
        .device_administration()
        .unwrap()
        .register("paired reviewer")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    let answer = json!({"id":"missing","decision":"deny","request_sha256":"a".repeat(64),
        "request_id":"device-review","control_seq":1});
    for (operation, input) in [
        (rsi_session_api::Operation::ExecuteCommand, json!(command)),
        (
            rsi_session_api::Operation::AnswerAndRemember,
            answer.clone(),
        ),
    ] {
        let result = wire_at(
            &running,
            origin.clone(),
            operation.spec(),
            json!({"target":id,"input":input}),
        )
        .await;
        assert!(matches!(result, Err(ApiError::Unauthorized)), "{result:?}");
    }
    assert_eq!(
        handle
            .answer_and_remember(serde_json::from_value(answer).unwrap())
            .await
            .unwrap(),
        rsi_session_protocol::RememberApprovalResult::Unavailable,
    );
    assert!(policy(&handle).await.get("rules").is_none());
    let receipt = handle.execute_command(command.clone()).await.unwrap();

    let mut malformed = save;
    malformed["rule"]["scope"]["request_sha256"] = json!("*");
    let invalid = edit(
        &handle,
        SessionPermission::REMEMBER,
        "invalid-scope",
        malformed,
    )
    .await;
    assert!(handle.execute_command(invalid).await.is_err());
    assert_eq!(policy(&handle).await["rules"], json!([rule]));
    drop(handle);
    assert!(running.shutdown().await.is_clean());

    let running = fixture.boot().await;
    let handle = running
        .session_service()
        .unwrap()
        .attach(&id)
        .await
        .unwrap();
    assert_eq!(
        handle.command_status(&command.request_id).await.unwrap(),
        Some(receipt)
    );
    let current = policy(&handle).await;
    assert_eq!(current["rules"], json!([rule]));
    let other = create_standard_session(&running, &fixture, "remember-other").await;
    let fresh = policy(&other).await;
    assert!(fresh.get("rules").is_none());
    let forget = edit(
        &handle,
        SessionPermission::REMEMBER,
        "forget-read",
        json!({"action":"forget","scope":scope}),
    )
    .await;
    handle.execute_command(forget).await.unwrap();
    assert!(policy(&handle).await.get("rules").is_none());

    assert_eq!(policy(&handle).await, fresh);
    drop((handle, other));
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test]
async fn interrupted_rule_command_has_the_same_restart_boundary_as_its_receipt() {
    use serde_json::json;
    let fixture = fixture("http://127.0.0.1:1");
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "remember-crash").await;
    handle.prepare_application_commands(None).await.unwrap();
    let id = handle.header().await.unwrap().session_id().clone();
    let command=edit(&handle,SessionPermission::REMEMBER,"interrupt-save",json!({
        "action":"save","rule":{"scope":{"tool_name":"read_file","request_sha256":"a".repeat(64),
            "coordinates":handle.header().await.unwrap().coordinates(),"sandbox":"read-only"},"allow":true}
    })).await;
    let mut pending = handle.execute_command(command.clone());
    assert!(futures_util::poll!(&mut pending).is_pending());
    drop(pending);
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let running = fixture.boot().await;
    let handle = running
        .session_service()
        .unwrap()
        .attach(&id)
        .await
        .unwrap();
    let committed = handle
        .command_status(&command.request_id)
        .await
        .unwrap()
        .is_some();
    let view = policy(&handle).await;
    assert_eq!(view.get("rules").is_some(), committed);
    handle.execute_command(command).await.unwrap();
    assert_eq!(policy(&handle).await["rules"].as_array().unwrap().len(), 1);
    drop(handle);
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test]
async fn auto_selection_requires_owner_setting_and_resident_disable_narrows() {
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "live-auto").await;
    handle.prepare_application_commands(None).await.unwrap();
    let disabled = handle.permission_catalog().await.unwrap();
    assert!(!disabled.modes.iter().any(SessionPermission::is_auto));
    assert!(disabled.reviewer.is_none());
    let select = edit(
        &handle,
        SessionPermission::COMMAND,
        "enable-auto",
        serde_json::json!("auto"),
    )
    .await;
    let refused = handle.execute_command(select.clone()).await.unwrap_err();
    assert!(
        refused.to_string().contains("AUTO_PRESET_UNAVAILABLE"),
        "{refused}"
    );
    let settings = running.settings_access().unwrap();
    let namespace = "rsi.auto-review";
    let initial = settings.read(namespace).await.unwrap();
    let enabled = settings
        .set_fields(
            namespace,
            &initial.version(),
            None,
            [("enabled".to_owned(), serde_json::Value::Bool(true))]
                .into_iter()
                .collect(),
        )
        .await
        .unwrap();
    let cold = create_standard_session(&running, &fixture, "idle-auto").await;
    cold.prepare_application_commands(None).await.unwrap();
    cold.execute_command(
        edit(
            &cold,
            SessionPermission::COMMAND,
            "cold-auto",
            serde_json::json!("auto"),
        )
        .await,
    )
    .await
    .unwrap();
    drop(cold);
    let draft = handle.permission_catalog().await.unwrap();
    assert!(draft.modes.iter().any(SessionPermission::is_auto));
    assert_eq!(
        draft.reviewer,
        Some(rsi_ai_protocol::ModelRef::new("fixture", "fixture-model").unwrap())
    );
    handle.execute_command(select).await.unwrap();
    assert_eq!(policy(&handle).await["preset"], "auto");
    run_message_with_text_to_terminal(&handle, "establish-auto", "Reply with one word").await;
    let saved = handle.permission_catalog().await.unwrap();
    assert_eq!(saved.modes, draft.modes);
    assert_eq!(saved.reviewer, draft.reviewer);
    let mut views = handle.observe_projections().await.unwrap();
    settings.clear(namespace, &enabled.version()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(snapshot) = views.next().await {
            let snapshot = snapshot.unwrap();
            let value = permission_view(&snapshot);
            match value["preset"].as_str().unwrap() {
                "auto" => {}
                "workspace-write" => {
                    assert_eq!(value["sandbox"], "workspace-write");
                    return;
                }
                other => panic!("unexpected mode after disable {other}"),
            }
        }
        panic!("no projection after disable");
    })
    .await
    .unwrap();
    drop(views);
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    assert_disabled_after_restart(&fixture).await;
    provider.abort();
}

async fn assert_disabled_after_restart(fixture: &Fixture) {
    let running = fixture.boot().await;
    let handle = running
        .session_service()
        .unwrap()
        .attach(&SessionId::new("live-auto").unwrap())
        .await
        .unwrap();
    assert_eq!(policy(&handle).await["preset"], "workspace-write");
    let cold = running
        .session_service()
        .unwrap()
        .attach(&SessionId::new("idle-auto").unwrap())
        .await
        .unwrap();
    let result = cold
        .submit(SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: MessageId::new("cold-disabled").unwrap(),
            content: vec![SessionInput::Text {
                text: "no execution".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap_err();
    assert!(
        result.to_string().contains("AUTO_PRESET_UNAVAILABLE"),
        "{result}"
    );
    cold.execute_command(
        edit(
            &cold,
            SessionPermission::COMMAND,
            "leave-auto",
            serde_json::json!("workspace-write"),
        )
        .await,
    )
    .await
    .unwrap();
    assert_eq!(policy(&cold).await["preset"], "workspace-write");
    drop((handle, cold));
    assert!(running.shutdown().await.is_clean());
}
