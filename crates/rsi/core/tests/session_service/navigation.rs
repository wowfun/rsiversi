use super::*;
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin};
use rsi_navigation_api::{NavigationFilter, NavigationOperation, NavigationPage, SessionMetadata};
use serde_json::{Value, json};

pub(super) async fn wire(
    running: &RunningRsi,
    origin: CallOrigin,
    operation: NavigationOperation,
    input: Value,
) -> Result<Value, ApiError> {
    let spec = operation.spec();
    let input = ByteBudget::default().encode(&input, spec.maximum_request_bytes)?;
    let ApiOutput::Reply(output) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), origin)?
        .invoke(input)
        .await?
    else {
        panic!("unexpected navigation stream")
    };
    Ok(serde_json::from_slice(output.json.as_bytes()).unwrap())
}
async fn query(running: &RunningRsi, origin: CallOrigin, archived: bool) -> NavigationPage {
    serde_json::from_value(
        wire(
            running,
            origin,
            NavigationOperation::Query,
            json!({"filter":NavigationFilter { archived: Some(archived), ..Default::default() },"after":null}),
        )
        .await
        .unwrap(),
    )
    .unwrap()
}

async fn start_host(fixture: &Fixture, host: StandardComposition) -> rsi_host::RunningHost {
    let host = host
        .build()
        .unwrap()
        .start_file(&fixture.profile)
        .await
        .unwrap();
    crate::product::ready(&host).await;
    host
}

async fn observe_sidebar(running: &RunningRsi) -> rsi_api_protocol::ApiStream {
    let spec = NavigationOperation::Observe.spec();
    let input = ByteBudget::default()
        .encode(&(), spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(stream) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), CallOrigin::Local)
        .unwrap()
        .invoke(input)
        .await
        .unwrap()
    else {
        panic!("navigation observation must be a stream")
    };
    stream
}

async fn sidebar_page(stream: &mut rsi_api_protocol::ApiStream) -> NavigationPage {
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .expect("directory change reached the connected peer")
        .unwrap()
        .unwrap();
    serde_json::from_slice::<rsi_navigation_api::NavigationObserveFrame>(message.json.as_bytes())
        .unwrap()
        .page
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_turn_publishes_a_blank_without_waiting_for_a_metadata_edit() {
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let session = SessionId::new("live-conversation").unwrap();
    let handle = running
        .session_service()
        .unwrap()
        .create(CreateSession {
            fork: None,
            workspace_id: workspace.id,
            session_id: session.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let mut peer = observe_sidebar(&running).await;
    assert!(sidebar_page(&mut peer).await.entries.is_empty());
    handle
        .submit(SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextStep,
            message_id: MessageId::new("pending").unwrap(),
            content: vec![SessionInput::Text {
                text: "next step".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let pending = sidebar_page(&mut peer).await;
    assert!(pending.entries[0].blank);
    run_message_to_terminal(&handle, "publish").await;
    let ready = sidebar_page(&mut peer).await;
    assert_eq!(ready.metadata_revision, pending.metadata_revision);
    let row = &ready.entries[0];
    assert_eq!(row.session, session);
    assert!(!row.blank);
    assert!(row.metadata.title.is_some());
    drop(peer);
    assert_eq!(
        wire(
            &running,
            CallOrigin::Local,
            NavigationOperation::Rename,
            json!({"session":session, "expected_title":row.metadata.title, "title":"Offline edit"}),
        )
        .await
        .unwrap(),
        "applied"
    );
    let mut reconnected = observe_sidebar(&running).await;
    let current = sidebar_page(&mut reconnected).await;
    assert_eq!(
        current.entries[0].metadata.title.as_deref(),
        Some("Offline edit")
    );
    drop(reconnected);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_new_reuses_queued_input_after_restart_and_stops_reusing_after_a_turn() {
    use rsi_session_protocol::{
        BlankSession, DraftClaim, OpenWorkspaceConversation, SessionIngressContract,
    };
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let first = SessionId::new("queued-workspace-member").unwrap();
    let message = MessageId::new("retained-context").unwrap();
    let profile = host_profile(&fixture);
    let workspace;
    let receipt;
    {
        let host = RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile)
            .await
            .unwrap();
        let registration = host
            .workspace_registry()
            .unwrap()
            .get_or_create(&fixture.workspace)
            .await
            .unwrap();
        workspace = registration.id;
        let service = host.session_service().unwrap();
        let opened = service
            .open_workspace(OpenWorkspaceConversation {
                workspace_id: workspace.clone(),
                fresh: first.clone(),
                agent_preset_id: None,
            })
            .await
            .unwrap();
        assert_eq!(
            service.read_summary(&first).await.unwrap().durable_fact_seq,
            0
        );
        receipt = opened
            .submit(SubmitInput {
                origin: rsi_session_protocol::SubmissionOrigin::User,
                attribution: None,
                reasoning_effort: None,
                delivery: rsi_agent_session_protocol::MessageDelivery::NextStep,
                message_id: message.clone(),
                content: vec![SessionInput::Text {
                    text: "keep until the first turn".into(),
                }]
                .try_into()
                .unwrap(),
                model: None,
                sandbox: None,
            })
            .await
            .unwrap();
        assert_eq!(
            service.read_summary(&first).await.unwrap().durable_fact_seq,
            0
        );
        assert!(host.shutdown().await.is_clean());
    }
    let host = start_host(&fixture, composition(fixture.paths.clone())).await;
    let ingress = host.lookup_local::<SessionIngressContract>().unwrap();
    let service = ingress.scoped(CallOrigin::Local);
    let header = service.read_summary(&first).await.unwrap().header;
    ingress
        .create_shared_blank(
            BlankSession {
                workspace: None,
                coordinates: header.coordinates().clone(),
                session_id: SessionId::new("separate-plugin-agent").unwrap(),
                agent_preset_id: None,
            },
            CallOrigin::Local,
            DraftClaim::Exclusive,
        )
        .await
        .unwrap();
    let open = |fresh: &str, agent_preset_id| {
        service.open_workspace(OpenWorkspaceConversation {
            workspace_id: workspace.clone(),
            fresh: SessionId::new(fresh).unwrap(),
            agent_preset_id,
        })
    };
    let reused = open("unused-fresh", None).await.unwrap();
    assert_eq!(reused.header().await.unwrap().session_id(), &first);
    assert_eq!(reused.message_status(&message).await.unwrap(), receipt);
    let matching = open("explicit-unused", Some(header.agent_preset_id().clone()))
        .await
        .unwrap();
    assert_eq!(matching.header().await.unwrap().session_id(), &first);
    run_message_to_terminal(&reused, "start-turn").await;
    let next = open("started-needs-fresh", None).await.unwrap();
    assert_eq!(
        next.header().await.unwrap().session_id().as_str(),
        "started-needs-fresh"
    );
    assert!(host.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn detached_agent_and_fork_survive_restart_without_registering_their_directory() {
    use rsi_agent_session_protocol::{ForkPoint, ForkTurnSelection, TurnOutcome};
    use rsi_session_protocol::{BlankSession, DraftClaim, ForkDraft, SessionIngressContract};
    use rsi_workspace_protocol::{WorkspaceIngressContract, WorkspaceKey};

    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let source = SessionId::new("unregistered-agent").unwrap();
    let fork = SessionId::new("unregistered-fork").unwrap();
    {
        let host = start_host(&fixture, composition(fixture.paths.clone())).await;
        let workspaces = host.lookup_local::<WorkspaceIngressContract>().unwrap();
        let coordinates = workspaces
            .local_coordinates(CallOrigin::Local, &fixture.workspace)
            .await
            .unwrap();
        let ingress = host.lookup_local::<SessionIngressContract>().unwrap();
        let agent = ingress
            .create_shared_blank(
                BlankSession {
                    workspace: None,
                    session_id: source.clone(),
                    coordinates: coordinates.clone(),
                    agent_preset_id: None,
                },
                CallOrigin::Local,
                DraftClaim::Exclusive,
            )
            .await
            .unwrap();
        run_message_to_terminal(&agent, "detached-agent-turn").await;
        let history = agent.history_before(None, 128).await.unwrap();
        let turn = history
            .facts
            .iter()
            .find_map(|fact| match fact.body() {
                SessionFactBody::TurnTerminal {
                    turn_id,
                    outcome: TurnOutcome::Completed,
                    ..
                } => Some(turn_id),
                _ => None,
            })
            .unwrap();
        let child = ingress
            .fork_from(
                fork.clone(),
                ForkDraft {
                    source_session_id: source.clone(),
                    point: ForkPoint::through(turn),
                    turns: ForkTurnSelection::All,
                },
                CallOrigin::Local,
            )
            .await
            .unwrap();
        run_message_to_terminal(&child, "detached-fork-turn").await;
        assert_eq!(child.header().await.unwrap().coordinates(), &coordinates);
        assert!(
            workspaces
                .scoped(CallOrigin::Local)
                .find(&WorkspaceKey::from_coordinates(&coordinates))
                .await
                .unwrap()
                .is_none()
        );
        assert!(host.shutdown().await.is_clean());
    }
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let service = running.session_service().unwrap();
    for id in [&source, &fork] {
        assert_eq!(
            service
                .attach(id)
                .await
                .unwrap()
                .header()
                .await
                .unwrap()
                .session_id(),
            id
        );
    }
    running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let rows = query(&running, CallOrigin::Local, false).await.entries;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|entry| entry.workspace.is_none()));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

async fn assert_fork_pages(
    running: &RunningRsi,
    fork: &Arc<dyn rsi_session_protocol::SessionHandle>,
) {
    use rsi_session_api::Operation;

    let header = fork.header().await.unwrap();
    let target = json!(header.session_id());
    for operation in [Operation::History, Operation::ConversationHistory] {
        let page = |limit, include, coords| {
            session_wire(
                running,
                CallOrigin::Local,
                operation,
                &target,
                json!({"limit":limit,"before":null,"include_inherited":include,"include_coordinates":coords}),
            )
        };
        let recent = page(1, true, false).await.unwrap();
        assert_eq!(recent["target"], target);
        assert!(recent.get("has_inherited").is_none());
        assert!(recent.get("coordinates").is_none());
        let all = page(128, true, true).await.unwrap();
        assert_eq!(all["has_inherited"], true);
        assert_eq!(all["coordinates"], json!(header.coordinates()));
        let base = page(128, false, false).await.unwrap();
        assert!(base.get("has_inherited").is_none());
        assert!(base.get("coordinates").is_none());
        assert_eq!(base["body"], all["body"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn archive_blocks_model_requests_from_other_handles_until_restored() {
    use rsi_agent_session_protocol::{ForkPoint, ForkTurnSelection, TurnOutcome};

    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let service = running.session_service().unwrap();
    let session = SessionId::new("archive-model").unwrap();
    let create = CreateSession {
        session_id: session.clone(),
        workspace_id: workspace.id,
        agent_preset_id: None,
        fork: None,
    };
    let original = service.create(create.clone()).await.unwrap();
    run_message_to_terminal(&original, "before-archive").await;
    let second = service.attach(&session).await.unwrap();
    let before = original.history_before(None, 128).await.unwrap();
    let first = before
        .facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::TurnTerminal {
                turn_id,
                outcome: TurnOutcome::Completed,
                ..
            } => Some(turn_id),
            _ => None,
        })
        .unwrap();
    let fork = service
        .create(CreateSession {
            session_id: SessionId::new("independent-conversation").unwrap(),
            fork: Some(rsi_session_protocol::ForkDraft {
                source_session_id: session.clone(),
                point: ForkPoint::through(first),
                turns: ForkTurnSelection::All,
            }),
            ..create
        })
        .await
        .unwrap();
    let change = |archived: bool, revision: &'static str| {
        wire(
            &running,
            CallOrigin::Local,
            NavigationOperation::Replace,
            json!({"session":session,"expected_revision":revision,"metadata":SessionMetadata { archived, ..Default::default() }}),
        )
    };
    change(true, "1").await.unwrap();
    let admitted = requests.lock().unwrap().len();
    assert!(admitted > 0);
    run_message_to_terminal(&second, "from-open-window").await;
    assert_eq!(requests.lock().unwrap().len(), admitted);
    let after = second.history_before(None, 128).await.unwrap();
    let added = after
        .facts
        .iter()
        .filter(|fact| fact.seq() > before.facts.last().unwrap().seq());
    assert!(added.clone().any(|fact| matches!(
        fact.body(),
        SessionFactBody::TurnTerminal {
            outcome: TurnOutcome::Blocked,
            ..
        }
    )));
    assert!(
        !added
            .clone()
            .any(|fact| matches!(fact.body(), SessionFactBody::ModelIntent { .. }))
    );
    run_message_to_terminal(&fork, "send-in-independent-fork").await;
    assert_fork_pages(&running, &fork).await;
    assert_eq!(requests.lock().unwrap().len(), admitted + 1);
    let members = query(&running, CallOrigin::Local, false).await;
    assert!(
        members
            .entries
            .iter()
            .any(|entry| entry.session.as_str() == "independent-conversation"
                && entry.workspace.is_some())
    );
    change(false, "3").await.unwrap();
    run_message_to_terminal(&second, "after-restore").await;
    assert_eq!(requests.lock().unwrap().len(), admitted + 2);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(
    clippy::too_many_lines,
    reason = "One observable lifecycle with shared setup and assertions"
)]
async fn navigation_metadata_is_durable_without_rewriting_history_or_requiring_configuration_grants()
 {
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let session = SessionId::new("navigation-durable").unwrap();
    let handle = running
        .session_service()
        .unwrap()
        .create(CreateSession {
            fork: None,
            workspace_id: workspace.id.clone(),
            session_id: session.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let metadata = SessionMetadata {
        pinned: false,
        title: Some("调试工作区".into()),
        archived: true,
    };
    assert!(matches!(
        wire(
            &running,
            CallOrigin::Local,
            NavigationOperation::Replace,
            json!({"session":session,"expected_revision":"0","metadata":metadata})
        )
        .await,
        Err(ApiError::Invalid(_))
    ));
    assert!(
        query(&running, CallOrigin::Local, false)
            .await
            .entries
            .is_empty()
    );
    run_message_to_terminal(&handle, "navigation-first-message").await;
    let service = running.session_service().unwrap();
    let activity = service.activity().await.unwrap();
    let header = service.read_summary(&session).await.unwrap().header;
    assert_eq!(&header, handle.header().await.unwrap().as_ref());
    assert_eq!(
        service.activity().await.unwrap(),
        activity,
        "Header reads cannot fabricate activity"
    );
    let before = handle.inspect().await.unwrap();
    let device = running
        .device_administration()
        .unwrap()
        .register("navigation-only")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    let page = query(&running, origin.clone(), false).await;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].workspace, Some(workspace.id.clone()));
    assert_eq!(page.metadata_revision, "1");
    assert!(!page.can_archive);
    for action in ["archive", "stop_and_archive", "restore"] {
        assert!(matches!(
            wire(
                &running,
                origin.clone(),
                NavigationOperation::Archive,
                json!({"session":session,"action":action})
            )
            .await,
            Err(ApiError::Unauthorized)
        ));
    }
    for stop_activity in [false, true] {
        assert!(matches!(wire(&running, origin.clone(), NavigationOperation::Replace,
            json!({"session":session, "expected_revision":"1","metadata":metadata,"stop_activity":stop_activity})).await, Err(ApiError::Unauthorized)));
    }
    let owner = running
        .device_administration()
        .unwrap()
        .rotate_managed("local-web", "Host owner")
        .await
        .unwrap();
    let managed = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&owner.token)
            .unwrap(),
    );
    assert!(query(&running, managed.clone(), false).await.can_archive);
    let receipt = wire(
        &running,
        managed,
        NavigationOperation::Replace,
        json!({"session":session,"expected_revision":"1","metadata":metadata}),
    )
    .await
    .unwrap();
    assert_eq!(receipt["revision"], "2");
    assert!(
        query(&running, origin.clone(), false)
            .await
            .entries
            .is_empty()
    );
    assert_eq!(
        query(&running, origin.clone(), true).await.entries[0].metadata,
        metadata
    );
    assert!(matches!(
        wire(
            &running,
            origin.clone(),
            NavigationOperation::Replace,
            json!({"session":session,"expected_revision":"2","metadata":SessionMetadata::default()})
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    assert_eq!(handle.header().await.unwrap().as_ref(), &header);
    assert_eq!(handle.inspect().await.unwrap(), before);
    assert!(matches!(
        wire(
            &running,
            origin,
            NavigationOperation::Replace,
            json!({"session":session,"expected_revision":"1","metadata":metadata})
        )
        .await,
        Err(ApiError::Invalid(_))
    ));
    running
        .workspace_registry()
        .unwrap()
        .delete_registration(&workspace.id)
        .await
        .unwrap();
    let detached = query(&running, CallOrigin::Local, true).await;
    assert!(detached.entries[0].workspace.is_none());
    assert_eq!(detached.metadata_revision, "3");
    drop(handle);
    drop(service);
    assert!(running.shutdown().await.is_clean());
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let restored = query(&running, CallOrigin::Local, true).await;
    assert_eq!(restored.metadata_revision, detached.metadata_revision);
    assert_eq!(restored.entries[0].metadata, metadata);
    assert!(restored.entries[0].workspace.is_none());
    let handle = running
        .session_service()
        .unwrap()
        .attach(&session)
        .await
        .unwrap();
    assert_eq!(handle.header().await.unwrap().as_ref(), &header);
    wire(
        &running,
        CallOrigin::Local,
        NavigationOperation::Replace,
        json!({"session":session,"expected_revision":restored.metadata_revision,"metadata":SessionMetadata::default()}),
    )
    .await
    .unwrap();
    assert_eq!(
        query(&running, CallOrigin::Local, false)
            .await
            .entries
            .len(),
        1
    );
    let unblock = fixture.block_base_write("rsi.navigation");
    let request = json!({"session":session,"expected_revision":"4","metadata":metadata});
    assert!(matches!(
        wire(
            &running,
            CallOrigin::Local,
            NavigationOperation::Replace,
            request.clone()
        )
        .await,
        Err(ApiError::Unavailable)
    ));
    assert_eq!(
        query(&running, CallOrigin::Local, false)
            .await
            .metadata_revision,
        "4"
    );
    unblock();
    let receipt = wire(
        &running,
        CallOrigin::Local,
        NavigationOperation::Replace,
        request,
    )
    .await
    .unwrap();
    assert_eq!(receipt["revision"], "5");
    assert_eq!(
        query(&running, CallOrigin::Local, true).await.entries[0].metadata,
        metadata
    );
    // A second window renames the archived row before the first window clicks Undo.
    let renamed = SessionMetadata {
        title: Some("Renamed elsewhere".into()),
        ..metadata.clone()
    };
    wire(
        &running,
        CallOrigin::Local,
        NavigationOperation::Replace,
        json!({
            "session":session,"expected_revision":receipt["revision"],"metadata":renamed
        }),
    )
    .await
    .unwrap();
    for _ in 0..2 {
        let restored = wire(
            &running,
            CallOrigin::Local,
            NavigationOperation::Archive,
            json!({"session":session,"action":"restore"}),
        )
        .await
        .unwrap();
        assert_eq!(restored["metadata"]["title"], "Renamed elsewhere");
        assert_eq!(restored["metadata"]["archived"], false);
        assert_eq!(restored["revision"], "7");
    }
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reopening_retries_workspace_enrollment_after_first_input_was_accepted() {
    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let registration = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let service = running.session_service().unwrap();
    let session = SessionId::new("partial-enrollment").unwrap();
    let handle = service
        .create(CreateSession {
            session_id: session.clone(),
            workspace_id: registration.id.clone(),
            agent_preset_id: None,
            fork: None,
        })
        .await
        .unwrap();
    let unblock = fixture.block_base_write("rsi.navigation");
    let message_id = MessageId::new("original-input").unwrap();
    let outcome = handle
        .submit(SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: message_id.clone(),
            content: vec![SessionInput::Text {
                text: "one input".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        })
        .await;
    assert!(
        matches!(outcome, Err(SessionError::MessageOutcomeUnknown {session: ref id, message: ref key})
        if id == session.as_str() && key == message_id.as_str())
    );
    let receipt = handle.message_status(&message_id).await.unwrap();
    wait_message_terminal(&handle, &receipt).await;
    assert!(
        query(&running, CallOrigin::Local, false).await.entries[0]
            .workspace
            .is_none()
    );
    unblock();
    let reopened = service.attach(&session).await.unwrap();
    assert_eq!(
        reopened
            .message_status(&message_id)
            .await
            .unwrap()
            .message_id,
        message_id
    );
    assert_eq!(
        query(&running, CallOrigin::Local, false).await.entries[0]
            .workspace
            .as_ref(),
        Some(&registration.id)
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    drop((reopened, handle, service));
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_service_ownership_outlives_runtime_teardown_until_the_caller_releases_it() {
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let profile = host_profile(&fixture);
    let running = RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile)
        .await
        .unwrap();
    let service = running.session_service().unwrap();
    assert!(running.shutdown().await.is_clean());
    // Runtime retirement cannot destroy a capability owned by its caller.
    assert!(
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile)
            .await
            .is_err()
    );
    drop(service);
    let restarted = RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile)
        .await
        .unwrap();
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn consolidated_base_store_and_deferred_blanks_preserve_storage_budgets_and_restart_semantics()
 {
    use rsi_api_protocol::{
        ApiDispatchContract, ApiOutput, ByteBudget, DeviceAdministrationContract,
        DeviceAuthenticationContract,
    };
    use rsi_session_protocol::{BlankSession, DraftClaim, SessionIngressContract};
    use rsi_workspace_protocol::{WorkspaceRecord, WorkspaceRegistryContract};
    use std::os::unix::fs::MetadataExt as _;

    async fn initialize_default_workspace(host: &rsi_host::RunningHost) -> serde_json::Value {
        let spec = rsi_workspace_default_api::operation();
        let dispatch = host.lookup_local::<ApiDispatchContract>().unwrap();
        let mut activation = host.subscribe_profile();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            activation.wait_for(|profile| {
                profile.observed().iter().any(|instance| {
                    instance.id().as_str() == "rsi.workspace-default"
                        && matches!(instance.state(), rsi_host::ProfileInstanceState::Active)
                })
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let payload = ByteBudget::default()
            .encode(&serde_json::json!({}), spec.maximum_request_bytes)
            .unwrap();
        let ApiOutput::Reply(reply) = dispatch
            .admit(&spec.call(), CallOrigin::Local)
            .unwrap()
            .invoke(payload)
            .await
            .unwrap()
        else {
            panic!("expected finite reply from default workspace operation");
        };
        serde_json::from_slice(reply.json.as_bytes()).unwrap()
    }

    fn dir_bytes(root: &std::path::Path) -> (u64, u64) {
        fn walk(path: &std::path::Path, logical: &mut u64, allocated: &mut u64) {
            let Ok(entries) = std::fs::read_dir(path) else {
                return;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if meta.is_dir() {
                    walk(&p, logical, allocated);
                } else if meta.is_file() {
                    *logical += meta.len();
                    *allocated += meta.blocks() * 512;
                }
            }
        }
        let (mut logical, mut allocated) = (0, 0);
        walk(root, &mut logical, &mut allocated);
        (logical, allocated)
    }

    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let docs_dir = fixture.temporary.path().join("documents");
    std::fs::create_dir_all(&docs_dir).unwrap();
    let make_composition = || {
        composition(fixture.paths.clone())
            .with_documents_directory(Some(docs_dir.clone()))
            .unwrap()
    };

    let blank1 = SessionId::new("550e8400-e29b-41d4-a716-446655440011").unwrap();
    let blank2 = SessionId::new("550e8400-e29b-41d4-a716-446655440022").unwrap();
    let (default_ws_id, peer_id, peer_secret) = {
        let host = start_host(&fixture, make_composition()).await;
        let workspaces = host.lookup_local::<WorkspaceRegistryContract>().unwrap();
        let default_record: WorkspaceRecord =
            serde_json::from_value(initialize_default_workspace(&host).await).unwrap();
        let default_ws_id = default_record.id.clone();

        let registration = workspaces.get_or_create(&fixture.workspace).await.unwrap();
        let devices = host.lookup_local::<DeviceAdministrationContract>().unwrap();
        let peer = devices.register("peer-device").await.unwrap();

        let store_json = fixture.paths.state().join("base/store.json");
        let store = std::fs::read_to_string(&store_json).unwrap();
        assert!(
            !store.contains("rsi.workspace-default"),
            "first use must not write a separate receipt"
        );
        assert_eq!(
            initialize_default_workspace(&host).await,
            serde_json::to_value(&default_record).unwrap()
        );
        let base_json_files: Vec<_> = std::fs::read_dir(fixture.paths.state().join("base"))
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .collect();
        assert_eq!(
            base_json_files.len(),
            1,
            "expected only store.json in state/base"
        );
        assert!(
            !fixture
                .paths
                .state()
                .join("agent/sessions.sqlite3")
                .exists(),
            "sessions.sqlite3 must not exist before durable history"
        );

        let before_draft = dir_bytes(fixture.paths.state());
        let ingress = host.lookup_local::<SessionIngressContract>().unwrap();
        let service = ingress.scoped(CallOrigin::Local);
        let private_draft = service
            .create(CreateSession {
                session_id: SessionId::new("550e8400-e29b-41d4-a716-446655440000").unwrap(),
                workspace_id: registration.id.clone(),
                agent_preset_id: None,
                fork: None,
            })
            .await
            .unwrap();
        assert_eq!(
            dir_bytes(fixture.paths.state()),
            before_draft,
            "private draft must add 0 B to state/"
        );

        let first_blank = ingress
            .create_shared_blank(
                BlankSession {
                    workspace: Some(registration.id.clone()),
                    coordinates: registration.coordinates.clone(),
                    session_id: blank1.clone(),
                    agent_preset_id: None,
                },
                CallOrigin::Local,
                DraftClaim::Exclusive,
            )
            .await
            .unwrap();
        assert!(
            !fixture
                .paths
                .state()
                .join("agent/sessions.sqlite3")
                .exists(),
            "first shared blank must not create sessions.sqlite3"
        );
        let after_first_state = dir_bytes(fixture.paths.state());
        let after_first_store_len = std::fs::metadata(&store_json).unwrap().len();

        let second_blank = ingress
            .create_shared_blank(
                BlankSession {
                    workspace: Some(registration.id.clone()),
                    coordinates: registration.coordinates.clone(),
                    session_id: blank2.clone(),
                    agent_preset_id: None,
                },
                CallOrigin::Local,
                DraftClaim::Exclusive,
            )
            .await
            .unwrap();
        assert!(
            !fixture
                .paths
                .state()
                .join("agent/sessions.sqlite3")
                .exists(),
            "second shared blank must not create sessions.sqlite3"
        );
        let after_second_state = dir_bytes(fixture.paths.state());
        let after_second_store_len = std::fs::metadata(&store_json).unwrap().len();
        let allocated_delta = after_second_state.1.saturating_sub(after_first_state.1);
        assert!(
            allocated_delta <= 110,
            "second shared blank allocated delta {allocated_delta} B exceeded 110 B"
        );
        // Logical delta covers both the compact blank stub and its navigation enrollment row.
        assert!(
            after_second_store_len.saturating_sub(after_first_store_len) <= 400,
            "unexpected store.json logical growth for second blank: {} B",
            after_second_store_len.saturating_sub(after_first_store_len)
        );

        assert!(
            workspaces
                .delete_registration(&default_ws_id)
                .await
                .unwrap()
        );
        assert!(devices.revoke(&peer.record.id).await.unwrap());
        drop((
            first_blank,
            second_blank,
            private_draft,
            service,
            ingress,
            workspaces,
            devices,
        ));
        assert!(host.shutdown().await.is_clean());
        (default_ws_id, peer.record.id, peer.token)
    };

    // Restart Host: deleted default workspace must not resurrect, revoked device must not recover,
    // sessions.sqlite3 remains absent, and both shared blanks can be reselected and promoted independently.
    let restarted = start_host(&fixture, make_composition()).await;
    assert!(
        !fixture
            .paths
            .state()
            .join("agent/sessions.sqlite3")
            .exists(),
        "restarted Host with only shared blanks must not create sessions.sqlite3"
    );

    let workspaces = restarted
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert_eq!(
        initialize_default_workspace(&restarted).await,
        serde_json::Value::Null,
        "deleted default workspace must not resurrect on initialize after restart"
    );
    let surviving_workspaces = workspaces.list(None, 64).await.unwrap().records;
    assert!(
        surviving_workspaces.iter().all(|ws| ws.id != default_ws_id
            && ws.coordinates.path()
                != docs_dir
                    .join("RSIversi/default-workspace")
                    .to_string_lossy()),
        "deleted default workspace resurrected after restart"
    );

    let devices = restarted
        .lookup_local::<DeviceAdministrationContract>()
        .unwrap();
    assert!(
        !devices.contains(&peer_id).unwrap(),
        "revoked device reappeared in device list after restart"
    );
    let auth = restarted
        .lookup_local::<DeviceAuthenticationContract>()
        .unwrap();
    assert!(
        auth.authenticate(&peer_secret).is_err(),
        "revoked device secret authenticated after restart"
    );

    let ingress = restarted.lookup_local::<SessionIngressContract>().unwrap();
    let service = ingress.scoped(CallOrigin::Local);
    let reselected1 = service.attach(&blank1).await.unwrap();
    let reselected2 = service.attach(&blank2).await.unwrap();
    assert_eq!(reselected1.header().await.unwrap().session_id(), &blank1);
    assert_eq!(reselected2.header().await.unwrap().session_id(), &blank2);
    assert!(
        !fixture
            .paths
            .state()
            .join("agent/sessions.sqlite3")
            .exists()
    );

    // Promote blank1 on its first turn; blank2 remains attachable and promotes independently.
    run_message_to_terminal(&reselected1, "promote-blank-1").await;
    assert!(
        fixture
            .paths
            .state()
            .join("agent/sessions.sqlite3")
            .exists()
    );
    run_message_to_terminal(&reselected2, "promote-blank-2").await;

    drop((
        reselected1,
        reselected2,
        service,
        ingress,
        auth,
        devices,
        workspaces,
    ));
    assert!(restarted.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_title_uses_the_first_human_text_once_across_restart() {
    let (endpoint, requests, server) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let path = fixture.paths.config().join("settings.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    settings
        .as_object_mut()
        .unwrap()
        .remove("rsi.auxiliary-models");
    std::fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "once-only").await;
    let session = handle.header().await.unwrap().session_id().clone();
    run_message_with_text_to_terminal(&handle, "first", "Read this file").await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if query(&running, CallOrigin::Local, false)
                .await
                .entries
                .iter()
                .any(|row| row.session == session && row.metadata.title.as_deref() == Some("hello"))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the title must be published to navigation");
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let running = fixture.boot().await;
    let handle = running
        .session_service()
        .unwrap()
        .attach(&session)
        .await
        .unwrap();
    run_message_with_text_to_terminal(&handle, "second", "Next task").await;
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let captured = requests.lock().unwrap();
    assert_eq!(
        captured.len(),
        3,
        "two primary requests and a single auxiliary request"
    );
    let mut auxiliary = captured
        .iter()
        .filter(|request| request.get("tools").is_none());
    let title = auxiliary.next().expect("one tool-free title request");
    assert!(auxiliary.next().is_none());
    assert_eq!(title["max_tokens"], 4096);
    let messages = title["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
    let subject = messages[1]["content"][0]["text"].as_str().unwrap();
    let (_, quoted) = subject.split_once('\n').unwrap();
    assert_eq!(
        serde_json::from_str::<String>(quoted).unwrap(),
        "Read this file"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn navigation_rejects_version_three_before_modifying_base_storage() {
    let (endpoint, server) = provider().await;
    let fixture = fixture(&endpoint);
    let running = fixture.boot().await;
    let handle = create_standard_session(&running, &fixture, "previous-format").await;
    run_message_to_terminal(&handle, "first").await;
    drop(handle);
    assert!(running.shutdown().await.is_clean());
    let path = fixture.base_document("rsi.navigation");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let version = &mut stored["units"]["rsi.navigation"]["version"];
    assert_eq!(*version, json!(4));
    *version = json!(3);
    let previous = serde_json::to_vec(&stored).unwrap();
    std::fs::write(&path, &previous).unwrap();
    let outcome =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await;
    let Err(error) = outcome else {
        panic!("prior navigation version was accepted")
    };
    assert!(!error.to_string().contains("timed out"), "{error}");
    assert_eq!(std::fs::read(path).unwrap(), previous);
    server.abort();
}
