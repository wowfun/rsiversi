use super::{DaemonFixture, composition, fixture, host_profile};
use rsi_ai_protocol::LanguageModels;
use rsi_api_protocol::{
    ApiClient, ApiDispatchContract, ConnectionDescriptionContract, DeviceAdministrationContract,
    DeviceAuthenticationContract,
};
use rsi_credentials_protocol::CredentialRef;
use rsi_session_protocol::SessionService;
use rsi_settings_protocol::SettingsAccess;
use rsi_workspace_protocol::WorkspaceRegistry;
use std::sync::Arc;

fn assert_service_contracts_are_isolated(runtime: &rsi_meta::Runtime) {
    let root = runtime.root();
    assert!(
        root.lookup_local::<rsi_agent_turn_protocol::ResponseFallbackContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_agent_turn_protocol::ModelSupportContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi::AgentPresetDefaultsContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_agent_turn_protocol::ManualCompactorContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_agent_turn_protocol::SessionArchiveContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_workspace_protocol::WorkspaceRegistrationCleanupContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_session_protocol::SessionContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<ConnectionDescriptionContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_session_protocol::SessionReadContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_agent_context::ContextBudgetContract>()
            .is_none()
    );
    assert!(
        root.lookup_local::<rsi_api_http::BrowserOwnerContract>()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_executor_reload_preserves_listener_diagnostics_owner_and_retained_clients() {
    let fixture = fixture("http://127.0.0.1:1");
    let mut daemon = super::DaemonFixture::new(&fixture).await;
    let identity = daemon.running.connection_description().unwrap();
    let source = std::fs::read_to_string(&fixture.profile).unwrap();
    let client = daemon.connection.language_models();
    let paths = super::ServiceHostPaths::from_host_paths(&fixture.paths).unwrap();
    let mut expected = paths.read_metadata().unwrap().unwrap();
    let mut stale = expected.clone();
    stale.launch_key = "b".repeat(64);
    assert_ne!(stale.launch_key, expected.launch_key);
    let replacement = tempfile::NamedTempFile::new_in(paths.owner_directory()).unwrap();
    serde_json::to_writer(&replacement, &stale).unwrap();
    replacement.persist(paths.owner_metadata()).unwrap();
    for maximum_active_turns in [3, 2] {
        let previous = daemon.diagnostics.borrow_and_update().clone();
        std::fs::write(&fixture.profile, format!("{source}\n[[steps]]\nkind = 'patch'\ntarget = 'rsi-agent-executor'\nconfig = {{ executor_id = 'rsi-agent-executor', maximum_active_turns = {maximum_active_turns} }}\n")).unwrap();
        let outcome = daemon.running.reload().await.unwrap();
        assert!(matches!(
            outcome,
            rsi_host::ReloadOutcome::Applied(_) | rsi_host::ReloadOutcome::Unchanged(_)
        ));
        assert!(!daemon.task.is_finished());
        assert_eq!(daemon.running.connection_description().unwrap(), identity);
        expected.service_revision = Some(outcome.status().source_digest().into());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let published = paths.read_metadata().unwrap().unwrap();
                if published.service_revision == expected.service_revision {
                    assert_eq!(published, expected, "reload adopted a stale owner identity");
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("accepted Profile revision was never published");
        let before = previous.snapshot();
        assert_eq!(client.list_models(None, 16).await.unwrap().models.len(), 1);
        assert!(
            daemon
                .diagnostics
                .borrow_and_update()
                .snapshot()
                .accepted_connections
                > 0
        );
        assert!(
            previous.snapshot().accepted_connections > before.accepted_connections,
            "the retained diagnostic must observe new calls on the same listener"
        );
        assert!(
            !daemon.diagnostics.has_changed().unwrap(),
            "executor reload replaced listener diagnostics"
        );
    }
    std::fs::write(
        &fixture.profile,
        "format = 1\n[[steps]]\nkind = 'plugin'\nid = 'invalid'\nplugin = 'unknown.factory'\n",
    )
    .unwrap();
    assert!(daemon.running.reload().await.is_err());
    assert_eq!(client.list_models(None, 16).await.unwrap().models.len(), 1);
    assert!(!daemon.task.is_finished());
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retained_local_and_uds_model_clients_follow_a_changed_provider_profile() {
    let fixture = fixture("http://127.0.0.1:1");
    let daemon = super::DaemonFixture::new(&fixture).await;
    let clients: [Arc<dyn LanguageModels>; 2] = [
        daemon.running.language_models().unwrap(),
        daemon.connection.language_models(),
    ];
    let identity = daemon.running.connection_description().unwrap();
    for client in &clients {
        assert_eq!(
            client.list_models(None, 16).await.unwrap().models,
            vec![rsi_ai_protocol::ModelRef::new("fixture", "fixture-model").unwrap()]
        );
    }
    let source = std::fs::read_to_string(&fixture.profile).unwrap();
    std::fs::write(
        &fixture.profile,
        source.replace(
            "language_models.fixture-model",
            "language_models.replacement-model",
        ),
    )
    .unwrap();
    daemon.running.reload().await.unwrap();
    assert_eq!(daemon.running.connection_description().unwrap(), identity);
    for client in &clients {
        assert_eq!(
            client.list_models(None, 16).await.unwrap().models,
            vec![rsi_ai_protocol::ModelRef::new("fixture", "replacement-model").unwrap()]
        );
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_service_profiles_share_an_application_runtime_with_isolated_lifetimes() {
    let runtime = rsi_meta::Runtime::default();
    let first = fixture("http://127.0.0.1:1");
    let second = fixture("http://127.0.0.1:1");
    let one = rsi::RunningRsi::boot_host_profile_in(
        composition(first.paths.clone()),
        &host_profile(&first),
        &runtime.root(),
    )
    .await
    .unwrap();
    assert_service_contracts_are_isolated(&runtime);
    let two = rsi::RunningRsi::boot_host_profile_in(
        composition(second.paths.clone()),
        &host_profile(&second),
        &runtime.root(),
    )
    .await
    .unwrap();
    let inspection = one.inspect(rsi_meta::InspectionRequest::default()).unwrap();
    let other = two.inspect(rsi_meta::InspectionRequest::default()).unwrap();
    assert!(inspection.runtime.resources.is_none());
    assert!(other.runtime.resources.is_none());
    assert!(inspection.runtime.total_fibers < runtime.snapshot().fibers.len());
    assert!(inspection.runtime.fibers.iter().all(|fiber| {
        other
            .runtime
            .fibers
            .iter()
            .all(|other| fiber.id != other.id)
    }));
    assert!(!inspection.profile.nodes().is_empty());
    assert_ne!(
        one.connection_description().unwrap().endpoint_id,
        two.connection_description().unwrap().endpoint_id
    );
    assert_service_contracts_are_isolated(&runtime);
    let service_instances = || {
        runtime.snapshot().fibers.into_iter().filter(|fiber| {
        fiber.state == rsi_meta::FiberState::Active &&
        matches!(&fiber.factory, rsi_meta::FactoryIdentity::Linked { plugin, .. } if plugin.as_str() == "rsi.session")
    }).count()
    };
    assert_eq!(
        service_instances(),
        2,
        "both real Session plugins belong to the supplied Runtime"
    );
    assert!(one.shutdown().await.is_clean());
    assert!(one.session_service().is_err());
    assert_eq!(service_instances(), 1);
    assert!(
        two.session_service()
            .unwrap()
            .list_recent(None, 16)
            .await
            .unwrap()
            .sessions
            .is_empty()
    );
    two.reload().await.unwrap();
    assert_eq!(
        two.language_models()
            .unwrap()
            .list_models(None, 16)
            .await
            .unwrap()
            .models
            .len(),
        1
    );
    assert!(runtime.shutdown().await.is_clean());
    assert!(two.session_service().is_err());
    assert!(two.shutdown().await.is_clean());
    rsi_service_host::HostOwnerLease::try_acquire(
        rsi_service_host::ServiceHostPaths::from_host_paths(&second.paths).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn rejected_child_profile_leaves_the_parent_graph_and_backend_untouched() {
    let runtime = rsi_meta::Runtime::default();
    let fixture = fixture("http://127.0.0.1:1");
    std::fs::write(
        &fixture.profile,
        "format = 1\n[[steps]]\nkind = 'plugin'\nid = 'bad'\nplugin = 'unregistered.plugin'\n",
    )
    .unwrap();
    let before = runtime.snapshot().fibers.len();
    assert!(
        rsi::RunningRsi::boot_host_profile_in(
            composition(fixture.paths.clone()),
            &host_profile(&fixture),
            &runtime.root(),
        )
        .await
        .is_err()
    );
    assert_eq!(runtime.snapshot().fibers.len(), before);
    let paths = rsi_service_host::ServiceHostPaths::from_host_paths(&fixture.paths).unwrap();
    assert!(!paths.owner_lock().exists());
    assert!(!fixture.paths.state().join("base").exists());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn legacy_base_requires_explicit_recovery_and_preserves_device_state() {
    let fixture = fixture("http://127.0.0.1:1");
    std::fs::create_dir_all(fixture.paths.state()).unwrap();
    let legacy = fixture.paths.state().join("base.sqlite3");
    let sentinel = b"retained legacy domain bytes";
    std::fs::write(&legacy, sentinel).unwrap();
    let candidate = composition(fixture.paths.clone());
    let profile = host_profile(&fixture);
    candidate.preview_host(&profile).unwrap();
    let error = rsi::RunningRsi::boot_host_profile(candidate, &profile)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("--reset-state"), "{error}");
    assert_eq!(std::fs::read(legacy).unwrap(), sentinel);
    assert!(!fixture.paths.state().join("base").exists());
}

#[tokio::test]
async fn owner_precedes_storage_and_runtime_identity_does_not_change_launch_preview() {
    let fixture = fixture("http://127.0.0.1:1");
    let candidate = composition(fixture.paths.clone());
    let profile = host_profile(&fixture);
    let preview = candidate.preview_host(&profile).unwrap();
    let paths = rsi_service_host::ServiceHostPaths::from_host_paths(&fixture.paths).unwrap();
    assert!(!paths.owner_lock().exists());
    let lease = Arc::new(rsi_service_host::HostOwnerLease::try_acquire(paths.clone()).unwrap());
    // Product bootstrap owns the prerequisite lease before starting its child
    // Profile. A raw Host starts independent healthy leaves when degraded.
    let blocked = rsi::RunningRsi::boot_host_profile(candidate.clone(), &profile).await;
    assert!(blocked.is_err());
    assert!(!fixture.paths.state().join("base").exists());
    assert!(!fixture.paths.state().join("agent").exists());
    let candidate = candidate
        .with_service_owner(
            lease.clone(),
            rsi_api_protocol::HostEpoch::generate().unwrap(),
        )
        .unwrap();
    assert_eq!(candidate.preview_host(&profile).unwrap(), preview);
    let host = candidate
        .build()
        .unwrap()
        .start_file(&fixture.profile)
        .await
        .unwrap();
    assert!(
        host.lookup_local::<ConnectionDescriptionContract>()
            .is_some()
    );
    assert!(host.shutdown().await.is_clean());
    drop(host);
    drop(lease);
    rsi_service_host::HostOwnerLease::try_acquire(paths).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // Observe complete product restart, authentication and API ownership together.
async fn standard_api_plugins_share_durable_identity_and_serve_independent_domains() {
    let fixture = fixture("http://127.0.0.1:1");
    let candidate = composition(fixture.paths.clone());
    let host = candidate
        .clone()
        .build()
        .unwrap()
        .start_file(&fixture.profile)
        .await
        .unwrap();
    crate::product::ready(&host).await;
    managed_ready(
        host.subscribe_profile(),
        host.lookup_local::<ApiDispatchContract>().unwrap(),
    )
    .await;
    let description = host
        .lookup_local::<ConnectionDescriptionContract>()
        .unwrap();
    let registered = host
        .lookup_local::<DeviceAdministrationContract>()
        .unwrap()
        .register("standard API fixture")
        .await
        .unwrap();
    let retained_device = host
        .lookup_local::<DeviceAdministrationContract>()
        .unwrap()
        .register("retained identity fixture")
        .await
        .unwrap();
    let authentication = host.lookup_local::<DeviceAuthenticationContract>().unwrap();
    let authority = authentication.authenticate(&registered.token).unwrap();
    let dispatch = host.lookup_local::<ApiDispatchContract>().unwrap();
    let domains = dispatch
        .operations()
        .unwrap()
        .into_iter()
        .map(|spec| spec.id.domain().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        domains,
        [
            "agent-presets",
            "attention",
            "browser-pairing",
            "connection",
            "configuration",
            "devices",
            "directory",
            "directory-picker",
            "enhancements",
            "workspace-default",
            "external-conversation",
            "files",
            "history",
            "inspector",
            "mcp-configuration",
            "media",
            "models",
            "navigation",
            #[cfg(unix)]
            "native-addons",
            "output",
            "permission",
            "plugin-host",
            "profile-leaves",
            "provider-credentials",
            "providers",
            "retrieval",
            "retrieval-credential",
            "schedule",
            "session",
            "session-surfaces",
            "settings",
            #[cfg(all(target_os = "linux", feature = "full"))]
            "ssh-targets",
            "ui",
            "workspace",
            "workspace-plugins",
            "workspace_review"
        ]
        .map(str::to_owned)
        .into()
    );
    assert!(
        dispatch
            .operations()
            .unwrap()
            .iter()
            .filter(|spec| matches!(spec.id.domain(), "devices" | "inspector" | "native-addons"))
            .all(|spec| spec.access == rsi_api_protocol::OperationAccess::Local)
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bind = listener.local_addr().unwrap();
    let origin = format!("http://{bind}");
    let execution = rsi_meta::Execution::native(tokio::runtime::Handle::current());
    let server = rsi_api_http::HttpServer::from_listener(
        execution.clone(),
        listener,
        rsi_api_http::HttpConfig {
            bind,
            public_origin: origin.clone(),
            tls: None,
            allow_loopback_http: true,
        },
        rsi_api_http::HttpServices {
            dispatch: dispatch.clone(),
            authentication,
            endpoint: description.endpoint_id.clone(),
            epoch: description.host_epoch.clone(),
        },
    )
    .await
    .unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(server.serve(stop.clone()));
    let api = Arc::new(
        rsi_api_http_client::HttpClient::connect(
            execution,
            rsi_api_http_client::HttpClientConfig {
                origin,
                endpoint_id: description.endpoint_id.clone(),
                credential: CredentialRef::new("fixture", "device").unwrap(),
                tls_ca: None,
                allow_loopback_http: true,
            },
            registered.token.clone(),
        )
        .await
        .unwrap(),
    );
    assert_eq!(api.description(), description.as_ref());
    let external = rsi_acp_api::Client::new(api.clone());
    assert!(
        rsi_acp_protocol::service::ExternalConversations::endpoints(&external)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        rsi_acp_protocol::service::ExternalConversations::residents(&external)
            .await
            .unwrap()
            .is_empty()
    );
    let workspace = rsi_workspace_api::WorkspaceClient::new(api.clone());
    let registered_workspace = workspace.get_or_create(&fixture.workspace).await.unwrap();
    assert_eq!(
        workspace.get(&registered_workspace.id).await.unwrap(),
        registered_workspace
    );
    let settings = rsi_settings_api::SettingsClient::new(api.clone());
    let snapshot = settings.read("rsi.agent").await.unwrap();
    assert_eq!(snapshot.value["default_model"]["model"], "fixture-model");
    let models = rsi_ai_models_api::ModelsClient::new(api.clone());
    assert_eq!(models.list_models(None, 256).await.unwrap().models.len(), 1);
    rsi_media_api::MediaClient::new(api.clone());
    rsi_spill_api::OutputClient::new(api.clone());
    let sessions = rsi_session_api::SessionClient::new(api.clone());
    assert!(
        sessions
            .list_recent(None, 8)
            .await
            .unwrap()
            .sessions
            .is_empty()
    );
    std::fs::write(fixture.workspace.join("sample"), b"a\0\xffz").unwrap();
    let files = rsi_session_files::SessionFilesClient::new(api.clone());
    let (session_id, file) =
        super::files::browse(&sessions, &files, registered_workspace.id, "http").await;
    dropped_ui_binding_releases_profile(&host, &session_id).await;
    let mut ui_stream = remote_ui(api.clone(), &session_id).await;
    host.lookup_local::<DeviceAdministrationContract>()
        .unwrap()
        .revoke(&registered.record.id)
        .await
        .unwrap();
    assert_eq!(
        rsi_session_files::SessionFiles::read(&files, session_id, file, 0, 4)
            .await
            .unwrap_err(),
        rsi_session_files::SessionFilesError::Api(rsi_api_protocol::ApiError::Unauthorized)
    );
    let end = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut delivered = 0;
        loop {
            match ui_stream.next().await {
                Ok(Some(_)) => {
                    delivered += 1;
                    assert!(
                        delivered <= 16,
                        "revocation must stop bounded queued deliveries"
                    );
                }
                end => break end,
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(end, Err(rsi_api_protocol::ApiError::Unauthorized)),
        "unexpected UI stream end: {end:?}"
    );
    drop(ui_stream);
    api.close().await;
    stop.cancel();
    task.await.unwrap().unwrap();
    assert!(host.shutdown().await.is_clean());
    assert!(authority.revoked.is_cancelled());
    assert!(matches!(
        dispatch.operations(),
        Err(rsi_api_protocol::ApiError::ShuttingDown)
    ));
    let restarted = candidate
        .build()
        .unwrap()
        .start_file(&fixture.profile)
        .await
        .unwrap();
    crate::product::ready(&restarted).await;
    managed_ready(
        restarted.subscribe_profile(),
        restarted.lookup_local::<ApiDispatchContract>().unwrap(),
    )
    .await;
    assert_eq!(
        domains,
        restarted
            .lookup_local::<ApiDispatchContract>()
            .unwrap()
            .operations()
            .unwrap()
            .into_iter()
            .map(|spec| spec.id.domain().to_owned())
            .collect()
    );
    let next = restarted
        .lookup_local::<ConnectionDescriptionContract>()
        .unwrap();
    assert_eq!(next.endpoint_id, description.endpoint_id);
    assert_ne!(next.host_epoch, description.host_epoch);
    assert!(
        restarted
            .lookup_local::<DeviceAuthenticationContract>()
            .unwrap()
            .authenticate(&registered.token)
            .is_err()
    );
    assert_eq!(
        restarted
            .lookup_local::<DeviceAuthenticationContract>()
            .unwrap()
            .authenticate(&retained_device.token)
            .unwrap()
            .id,
        retained_device.record.id
    );
    assert!(restarted.shutdown().await.is_clean());
}

async fn dropped_ui_binding_releases_profile(
    host: &rsi_host::RunningHost,
    session: &rsi_agent_session_protocol::SessionId,
) {
    let baseline = host
        .inspect(rsi_meta::InspectionRequest::default())
        .unwrap()
        .total_fibers;
    let binder = host
        .lookup_local::<rsi_ui_api::UiTargetBinderContract>()
        .unwrap();
    let scope = rsi_ui_api::ExportScope {
        kind: "session".into(),
        key: session.to_string(),
    };
    let (_, kind) = binder
        .catalog(rsi_api_protocol::CallOrigin::Local, scope.clone())
        .await
        .unwrap();
    assert_eq!(kind, rsi_ui::TargetKind::Surface);
    assert_eq!(
        host.inspect(rsi_meta::InspectionRequest::default())
            .unwrap()
            .total_fibers,
        baseline
    );
    let missing = rsi_ui_api::ExportScope {
        kind: "session".into(),
        key: "missing-session".into(),
    };
    assert!(matches!(
        binder
            .catalog(rsi_api_protocol::CallOrigin::Local, missing)
            .await,
        Err(rsi_api_protocol::ApiError::Unavailable)
    ));
    for index in 0..27 {
        let binding = binder
            .bind(
                rsi_api_protocol::CallOrigin::Local,
                scope.clone(),
                "rsi.session.inspection",
                ["session", "goal", "jobs"][index % 3],
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            host.inspect(rsi_meta::InspectionRequest::default())
                .unwrap()
                .total_fibers
                > baseline
        );
        if index < 24 {
            // Also covers a delivered oneshot value dropped before its waiter accepts it.
            drop(binding);
        } else {
            // Poll close once for each feed, abandoning the waiter if shutdown is pending.
            if let Some(result) = futures_util::FutureExt::now_or_never(binding.close()) {
                result.unwrap();
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while host
                .inspect(rsi_meta::InspectionRequest::default())
                .unwrap()
                .total_fibers
                != baseline
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropped UI binding retained an orphan Profile");
    }
}

async fn remote_ui(
    api: Arc<dyn ApiClient>,
    session: &rsi_agent_session_protocol::SessionId,
) -> rsi_ui_api::UiObservation {
    use rsi_ui_api::{CatalogRequest, ExportScope, Observe, Selection, UiClient};
    let client = UiClient::new(api);
    let scope = ExportScope {
        kind: "session".into(),
        key: session.to_string(),
    };
    let page = client
        .catalog(&CatalogRequest {
            scope: scope.clone(),
            after: None,
            maximum: 64,
        })
        .await
        .unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|entry| entry.surface.as_str())
            .collect::<Vec<_>>(),
        ["goal", "jobs", "session"]
    );
    assert!(
        page.entries
            .iter()
            .all(|entry| entry.bundle == "rsi.session.inspection")
    );
    assert!(page.next.is_none());
    let request = Observe {
        application: "http-ui-fixture".into(),
        selections: vec![Selection {
            scope,
            bundle: page.entries[2].bundle.clone(),
            surface: page.entries[2].surface.clone(),
        }],
    };
    let mut stream = client.observe(&request).await.unwrap();
    let item = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let view = item.snapshot.model.standard_view.unwrap();
    assert_eq!(view.title, "Session details");
    assert!(
        matches!(view.elements.as_slice(), [rsi_ui::UiElement::Field { label, value }] if label == "Session" && value == session.as_str())
    );
    assert!(item.ticket.is_some());
    stream
}

async fn managed_ready(
    mut changes: tokio::sync::watch::Receiver<rsi_host::ProfileStatus>,
    dispatch: Arc<dyn rsi_api_protocol::ApiDispatch>,
) {
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            {
                let status = changes.borrow_and_update();
                assert!(
                    status
                        .target()
                        .iter()
                        .any(|target| target.id().as_str() == "rsi.managed-providers"),
                    "managed owner absent: {status:?}"
                );
                match status
                    .observed()
                    .iter()
                    .find(|instance| instance.id().as_str() == "rsi.managed-providers")
                    .map(rsi_host::ProfileInstanceStatus::state)
                {
                    Some(rsi_host::ProfileInstanceState::Active) => return Ok(()),
                    Some(
                        rsi_host::ProfileInstanceState::Failed
                        | rsi_host::ProfileInstanceState::Disposed
                        | rsi_host::ProfileInstanceState::Unloading,
                    ) => return Err("managed owner failed or unloaded"),
                    None
                    | Some(
                        rsi_host::ProfileInstanceState::Pending(_)
                        | rsi_host::ProfileInstanceState::Loading,
                    ) => {}
                }
            }
            if changes.changed().await.is_err() {
                return Err("Profile subscription closed");
            }
        }
    })
    .await;
    assert!(
        matches!(result, Ok(Ok(()))),
        "managed readiness {result:?}; ProfileStatus={:?}; domains={:?}",
        *changes.borrow(),
        dispatch
            .operations()
            .unwrap()
            .iter()
            .map(|spec| spec.id.domain())
            .collect::<std::collections::BTreeSet<_>>()
    );
}

#[derive(Debug, Default)]
struct SourceGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl rsi_meta::PluginFactory for SourceGate {
    fn prepare(
        &self,
        config: &rsi_meta::ConfigValue,
    ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
        Ok(rsi_meta::PreparedActivation::new(config.clone())
            .requiring_local::<ApiDispatchContract>())
    }
    async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
        assert!(
            plan.context()
                .lookup_local::<rsi_host::ProfileControlContract>()
                .is_none()
        );
        assert!(
            !plan
                .local::<ApiDispatchContract>()?
                .operations()
                .unwrap()
                .iter()
                .any(|spec| spec.id.domain() == "providers")
        );
        self.entered.notify_one();
        self.release.notified().await;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn managed_owner_waits_for_parent_profile_publication() {
    let fixture = fixture("http://127.0.0.1:1");
    let gate = Arc::new(SourceGate::default());
    let mut addon = rsi::StandardAddonBuilder::new("fixture.source-gate");
    addon
        .register_factory(
            rsi::AddonScope::Service,
            "fixture.source-gate",
            "1",
            rsi_meta::UpdateMode::Replayable,
            gate.clone(),
        )
        .unwrap();
    let source = std::fs::read_to_string(&fixture.profile).unwrap();
    std::fs::write(&fixture.profile, format!("{source}\n[[steps]]\nkind = 'plugin'\nid = 'source-gate'\nplugin = 'fixture.source-gate'\n")).unwrap();
    let host = composition(fixture.paths.clone())
        .with_addons(rsi::StandardAddonSet::new([addon.build().unwrap()]).unwrap())
        .build()
        .unwrap();
    let runtime = rsi_meta::Runtime::default();
    let context = host.isolate_local_context(runtime.root()).unwrap();
    let bootstrap = host
        .prepare_in(
            &runtime,
            rsi_host::ProfileProgram::from_file(&fixture.profile),
        )
        .await
        .unwrap();
    let control = bootstrap.control();
    let changes = control.subscribe();
    let starting = tokio::spawn({
        let context = context.clone();
        async move {
            context
                .apply(
                    rsi_meta::ResolvedFactory::linked(
                        "fixture.profile",
                        "1",
                        rsi_meta::UpdateMode::RestartRequired,
                        bootstrap.factory(),
                    ),
                    serde_json::Value::Null,
                )
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), gate.entered.notified())
        .await
        .unwrap();
    let snapshot = runtime.snapshot();
    let managed = snapshot.fibers.iter().find(|fiber| matches!(&fiber.factory, rsi_meta::FactoryIdentity::Linked { plugin, .. } if plugin.as_str() == "rsi.managed-providers")).expect("managed source prefix created before the gated source leaf");
    assert!(
        matches!(&managed.state, rsi_meta::FiberState::Pending(report) if report.reasons.iter().any(|reason| matches!(reason, rsi_meta::PendingReason::MissingLocal { contract, .. } if contract.as_str() == "rsi.meta.profile.control"))),
        "{managed:?}"
    );
    assert!(!starting.is_finished());
    assert!(
        context
            .lookup_local::<rsi_host::ProfileControlContract>()
            .is_none()
    );
    let dispatch = context.lookup_local::<ApiDispatchContract>().unwrap();
    assert!(
        !dispatch
            .operations()
            .unwrap()
            .iter()
            .any(|spec| spec.id.domain() == "providers")
    );
    gate.release.notify_one();
    let parent = starting.await.unwrap().unwrap();
    assert_eq!(parent.snapshot().state, rsi_meta::FiberState::Active);
    managed_ready(changes, dispatch.clone()).await;
    assert!(
        context
            .lookup_local::<rsi_host::ProfileControlContract>()
            .is_some()
    );
    let operation = rsi_configuration_api::ProvidersOperation::Read.spec();
    let input = rsi_api_protocol::ByteBudget::default()
        .encode(&serde_json::json!({}), operation.maximum_request_bytes)
        .unwrap();
    let reply = dispatch
        .admit(&operation.call(), rsi_api_protocol::CallOrigin::Local)
        .unwrap()
        .invoke(input)
        .await
        .unwrap();
    assert!(matches!(reply, rsi_api_protocol::ApiOutput::Reply(_)));
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_profile_patch_configures_the_shared_context_budget() {
    let fixture = fixture("http://127.0.0.1:1");
    let source = std::fs::read_to_string(&fixture.profile).unwrap();
    std::fs::write(&fixture.profile, format!("{source}\n[[steps]]\nkind = 'patch'\ntarget = 'rsi-context-budget'\nconfig = {{ maximum_bytes = 1048576 }}\n")).unwrap();
    let host = composition(fixture.paths.clone())
        .build()
        .unwrap()
        .start_file(&fixture.profile)
        .await
        .unwrap();
    crate::product::ready(&host).await;
    assert!(
        host.profile_status()
            .observed()
            .iter()
            .any(|instance| instance.id().as_str() == "rsi-context-budget"
                && matches!(instance.state(), rsi_host::ProfileInstanceState::Active))
    );
    let patched = std::fs::read_to_string(&fixture.profile).unwrap();
    std::fs::write(&fixture.profile, patched.replace("1048576", "2097152")).unwrap();
    assert!(matches!(
        host.reload().await.unwrap(),
        rsi_host::ReloadOutcome::RestartRequired(_)
    ));
    assert!(host.shutdown().await.is_clean());
    drop(host);
    std::fs::write(&fixture.profile, patched.replace("1048576", "0")).unwrap();
    let rejected = composition(fixture.paths.clone())
        .build()
        .unwrap()
        .start_file(&fixture.profile)
        .await
        .unwrap();
    assert_eq!(
        rejected.profile_status().health(),
        rsi_host::ProfileHealth::Degraded
    );
    assert!(rejected.profile_status().diagnostic().is_some());
    assert!(
        !rejected
            .profile_status()
            .observed()
            .iter()
            .any(|instance| instance.id().as_str() == "rsi-context-budget"
                && matches!(instance.state(), rsi_host::ProfileInstanceState::Active))
    );
    assert!(rejected.shutdown().await.is_clean());
}

#[tokio::test]
async fn tagged_read_requests_match_the_registered_route() {
    use rsi_api_protocol::{ApiError, ByteBudget, CallOrigin};
    use serde_json::json;
    #[cfg(all(target_os = "linux", feature = "full"))]
    use std::io::Write as _;

    let fixture = fixture("http://127.0.0.1:1");
    #[cfg(all(target_os = "linux", feature = "full"))]
    std::fs::OpenOptions::new()
        .append(true)
        .open(&fixture.profile)
        .unwrap()
        .write_all(b"\n[[steps]]\nkind='patch'\ntarget='deploy-check'\nenabled=true\n")
        .unwrap();
    let daemon = DaemonFixture::new(&fixture).await;
    let api = daemon.running.api_dispatch().unwrap();
    for (operations, name, body) in [
        (
            rsi_history_api::operations(),
            "query",
            json!({
                "operation":"progress","scope":{"kind":"accessible_host"},"after":null
            }),
        ),
        (
            rsi_workspace_review_api::operations(),
            "list",
            json!({
                "operation":"latest","scope":{"workspace":"a".repeat(64),"conversation":{"kind":"native","id":"route-test"}}
            }),
        ),
        #[cfg(all(target_os = "linux", feature = "full"))]
        (
            rsi_deploy_check_api::operations(),
            "diagnostics",
            json!({"operation":"status"}),
        ),
    ] {
        let spec = operations
            .into_iter()
            .find(|op| op.id.name() == name)
            .unwrap();
        let input = ByteBudget::default()
            .encode(&body, spec.maximum_request_bytes)
            .unwrap();
        let reply = api
            .admit(&spec.call(), CallOrigin::Local)
            .unwrap()
            .invoke(input)
            .await;
        assert!(
            matches!(reply, Err(ApiError::Invalid(reason)) if reason.contains("operation mismatch")),
            "{name}"
        );
    }
    drop(api);
    daemon.shutdown().await;
}
