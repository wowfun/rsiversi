use super::*;
use futures_util::StreamExt as _;
use rsi_api_protocol::{ApiError, AuthenticatedDevice, CallOrigin, DeviceId};
use rsi_execution::{ExecutionLease, ExecutionLocation, ExecutionOperation, ExecutionResolver};
use rsi_session_protocol::{SessionIngress as _, SessionReads};

#[derive(Debug, Default)]
pub(super) struct Access {
    pub(super) granted: tokio::sync::watch::Sender<bool>,
    slots: Option<Arc<Semaphore>>,
}
impl ExecutionResolver for Access {
    fn visibility_changes(
        &self,
        _: &rsi_api_protocol::CallOrigin,
    ) -> futures_util::stream::BoxStream<'static, ()> {
        let mut changes = self.granted.subscribe();
        Box::pin(async_stream::stream! {
            while changes.changed().await.is_ok() { yield (); }
        })
    }
    fn visibility(
        &self,
        origin: &rsi_api_protocol::CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        let operation = self.admit(origin, &ExecutionLocation::Local)?;
        let locations = if matches!(origin, CallOrigin::Local) || *self.granted.borrow() {
            rsi_execution::ExecutionLocations::all()
        } else {
            rsi_execution::ExecutionLocations::only(std::collections::BTreeSet::from([
                ExecutionLocation::Local,
            ]))
            .unwrap()
        };
        Ok(rsi_execution::ExecutionVisibility::new(
            locations, operation,
        ))
    }

    fn admit_for(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<ExecutionOperation> {
        if let CallOrigin::Device(device) = origin
            && (device.revoked.is_cancelled()
                || (*location != ExecutionLocation::Local && !*self.granted.borrow()))
        {
            return Err(ApiError::Unauthorized);
        }
        let permit = self
            .slots
            .as_ref()
            .map(|slots| {
                slots
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| ApiError::Capacity)
            })
            .transpose()?;
        Ok(ExecutionOperation::new(permit))
    }
    fn lease(
        &self,
        _: CallOrigin,
        _: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<ExecutionLease> {
        panic!("metadata never acquires an execution connection")
    }
}
#[tokio::test]
#[allow(clippy::too_many_lines)] // The same retained handle and stream cross offline access and live revocation.
async fn remote_session_reads_are_offline_caller_bound_and_live_streams_recheck_use() {
    let directory = tempfile::tempdir().unwrap();
    let path =
        rsi_workspace_protocol::canonical_native_path(directory.path().canonicalize().unwrap());
    let store = Arc::new(MemoryStore::new());
    let location = ExecutionLocation::Ssh {
        target: rsi_execution::ExecutionTargetId::parse("a".repeat(32)).unwrap(),
    };
    let mut headers = Vec::new();
    for (index, (location, path)) in [
        (ExecutionLocation::Local, path.to_str().unwrap()),
        (location, "/remote/workspace"),
    ]
    .into_iter()
    .enumerate()
    {
        let header = SessionHeader::new(
            SessionId::new(format!("read-{index}")).unwrap(),
            index as u64 + 1,
            rsi_execution::ExecutionCoordinates::new(location, path).unwrap(),
            AgentPresetId::new("removed").unwrap(),
            test_settings(),
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header.clone()),
                facts: vec![
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            reasoning_effort: None,
                            turn_id: TurnId::new("accepted").unwrap(),
                            text: "private remote history".into(),
                            model: None,
                            sandbox: SandboxMode::WorkspaceWrite,
                            require_approval: false,
                        },
                    )
                    .unwrap()
                    .into(),
                ],
            })
            .await
            .unwrap();
        headers.push(header);
    }
    let slots = Arc::new(Semaphore::new(64));
    let access = Arc::new(Access {
        slots: Some(slots.clone()),
        ..Access::default()
    });
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        store.clone(),
        rsi_agent_context::ContextBudget::default(),
        Arc::new(UnavailableComposition),
        Arc::new(UnavailableWorkspace),
        Arc::new(UnavailableSettings),
        Arc::new(UnavailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    )
    .with_execution(access.clone());
    let revoked = CancellationToken::new();
    let origin = CallOrigin::Device(AuthenticatedDevice::new(
        DeviceId::from_bytes([1; 16]),
        revoked.clone(),
    ));
    let scoped = service.scoped(origin.clone());
    let remote = headers[1].session_id();
    {
        assert!(matches!(
            SessionReads::acquire(&service, origin.clone(), remote).await,
            Err(SessionError::Api(ApiError::Unauthorized))
        ));
    }
    assert!(matches!(
        scoped.read_summary(remote).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    for selected in [
        remote.clone(),
        SessionId::new("absent-maintenance").unwrap(),
    ] {
        let request = rsi_agent_store_protocol::PurgeRequest {
            operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("private-preview")
                .unwrap(),
            targets: vec![rsi_agent_store_protocol::PurgeTarget {
                session_id: selected,
                header_sha256: headers[1].fingerprint().to_owned(),
                fact_seq: 1,
                control_seq: 0,
            }],
        };
        assert!(matches!(
            scoped.preview_purge(request).await,
            Err(SessionError::Api(ApiError::Unauthorized))
        ));
    }
    assert!(matches!(
        scoped.attach(remote).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    let visible = scoped.list_recent(None, 1).await.unwrap();
    assert_eq!(visible.sessions[0].header, headers[0]);
    assert_eq!(visible.sessions[0].durable_fact_seq, 1);
    assert_eq!(visible.sessions[0].durable_control_seq, 0);
    assert!(!visible.has_more);
    access.granted.send_replace(true);
    {
        let read = SessionReads::acquire(&service, origin.clone(), remote)
            .await
            .unwrap();
        assert_eq!(read.header(), &headers[1]);
    }
    let handle = scoped.attach(remote).await.unwrap();
    assert_eq!(*handle.header().await.unwrap(), headers[1]);
    let attempted_override = SubmitInput {
        origin: rsi_session_protocol::SubmissionOrigin::User,
        attribution: None,
        reasoning_effort: None,
        delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        message_id: MessageId::new("device-policy").unwrap(),
        content: vec![SessionInput::Text {
            text: "hello".into(),
        }]
        .try_into()
        .unwrap(),
        model: None,
        sandbox: Some(rsi_sandbox::SandboxMode::DangerFullAccess),
    };
    assert!(matches!(
        handle.submit(attempted_override).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert_eq!(handle.history_before(None, 8).await.unwrap().facts.len(), 1);
    store
        .append(AppendBatch {
            session_id: remote.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![
                SessionFact::new(
                    2,
                    2,
                    SessionFactBody::ModelIntent {
                        turn_id: TurnId::new("accepted").unwrap(),
                        effect_id: rsi_agent_session_protocol::EffectId::new("request").unwrap(),
                        purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                        price_quote: None,
                        snapshot: rsi_ai_protocol::PreparedCallSnapshot {
                            call_id: "call".into(),
                            deployment_id: "fixture".into(),
                            provider_family: "fixture".into(),
                            capability: rsi_ai_protocol::AiCapability::Language,
                            model: "model".into(),
                            protocol: "fixture".into(),
                            transport: "local".into(),
                            endpoint_fingerprint: "fixture".into(),
                            config_generation: 1,
                            credential_source: None,
                            retry_policy: rsi_ai_protocol::RetryPolicy::default(),
                            language_settings: None,
                        },
                        evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                            reason: rsi_agent_session_protocol::EvidenceUnavailable::Budget,
                        },
                    },
                )
                .unwrap()
                .into(),
            ],
        })
        .await
        .unwrap();
    let evidence = rsi_session_protocol::EvidenceRead {
        tool_summary: false,
        intent_seq: 2,
        section: rsi_agent_session_protocol::EvidenceSection::System,
        offset: 0,
        maximum_bytes: 128,
    };
    assert!(matches!(
        handle.evidence(evidence.clone()).await.unwrap().content,
        rsi_session_protocol::EvidencePageContent::Unavailable { .. }
    ));
    let mut stream = handle
        .export(rsi_session_protocol::export::ExportOptions::default())
        .await
        .unwrap();
    assert!(stream.next().await.unwrap().is_ok());
    assert_eq!(
        slots.available_permits(),
        64,
        "a paused stream must release its publication permit"
    );
    assert!(scoped.read_summary(headers[0].session_id()).await.is_ok());
    access.granted.send_replace(false);
    assert!(matches!(
        scoped.read_summary(remote).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        handle
            .read_message(&MessageId::new("absent").unwrap(), 1)
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(
        matches!(
            handle.evidence(evidence).await,
            Err(SessionError::Api(ApiError::Unauthorized))
        ),
        "a cached section cannot bypass current Use admission"
    );
    {
        assert!(matches!(
            SessionReads::acquire(&service, origin.clone(), remote).await,
            Err(SessionError::Api(ApiError::Unauthorized))
        ));
    }
    // A client may keep the error without asking for EOF. The slot belongs to
    // the source, so another caller must still be able to use both workers.
    let local = service.attach(headers[0].session_id()).await.unwrap();
    let export = || local.export(rsi_session_protocol::export::ExportOptions::default());
    let first = export().await.unwrap();
    assert!(matches!(export().await, Err(SessionError::Capacity)));
    assert!(matches!(
        stream.next().await.unwrap(),
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    let second = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match export().await {
                Err(SessionError::Capacity) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                result => break result.unwrap(),
            }
        }
    })
    .await
    .expect("a refused stream must retire without a further poll");
    assert!(stream.next().await.is_none());
    drop((first, second));
    assert!(matches!(
        handle.header().await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        handle.history_before(None, 8).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        handle.commands().await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        handle.pending_approvals().await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        handle
            .cancel(
                rsi_agent_turn_protocol::CancelTarget::Turn(TurnId::new("accepted").unwrap()),
                None
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(
        service.read_summary(remote).await.is_ok(),
        "Local trust is independent of Device Use"
    );
    revoked.cancel();
    assert!(matches!(
        scoped
            .workspace_shells(&rsi_workspace_protocol::WorkspaceId::from_bytes([0; 32]))
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    let unknown = rsi_session_protocol::RecentSessionCursor {
        token: "b".repeat(32),
        after: None,
    };
    assert!(matches!(
        scoped.list_recent(Some(&unknown), 1).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        scoped.scheduled_tasks(Some(&unknown)).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        scoped.list_recent(None, 1).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    service.stop().await.unwrap();
}

#[allow(dead_code)]
#[path = "../../../../../fixtures/rsi/execution/metadata.rs"]
mod execution_fixture;

#[derive(Debug)]
struct SingleResolution {
    execution: ExecutionLease,
    calls: AtomicUsize,
}
impl ExecutionResolver for SingleResolution {
    fn visibility(
        &self,
        _: &rsi_api_protocol::CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        panic!("unexpected enumeration in focused resolver fixture")
    }

    fn admit_for(
        &self,
        _: &CallOrigin,
        _: &ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<ExecutionOperation> {
        Ok(ExecutionOperation::new(()))
    }
    fn lease(
        &self,
        _: CallOrigin,
        location: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<ExecutionLease> {
        assert_eq!(location, self.execution.binding().location());
        assert_eq!(
            self.calls.fetch_add(1, Ordering::SeqCst),
            0,
            "input must not re-resolve its execution provider"
        );
        Ok(self.execution.clone())
    }
}

#[tokio::test]
async fn input_canonicalization_and_submission_share_one_exact_target_lease() {
    let location = ExecutionLocation::Ssh {
        target: rsi_execution::ExecutionTargetId::parse("b".repeat(32)).unwrap(),
    };
    let path = "/remote-only/not-a-service-workspace";
    let reads = Arc::new(AtomicUsize::new(0));
    let execution = execution_fixture::lease_with_canonical_path(
        location.clone(),
        Arc::new(execution_fixture::Gate::default()),
        path.into(),
        reads.clone(),
    );
    let resolver = Arc::new(SingleResolution {
        execution: execution.clone(),
        calls: AtomicUsize::new(0),
    });
    let store = Arc::new(MemoryStore::new());
    let header = SessionHeader::new(
        SessionId::new("one-execution").unwrap(),
        1,
        rsi_execution::ExecutionCoordinates::new(location, path).unwrap(),
        AgentPresetId::new("image-preset").unwrap(),
        test_settings(),
    )
    .unwrap();
    store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: vec![
                SessionFact::new(
                    1,
                    1,
                    SessionFactBody::TurnAccepted {
                        reasoning_effort: None,
                        turn_id: TurnId::new("existing").unwrap(),
                        text: "existing".into(),
                        model: None,
                        sandbox: SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap()
                .into(),
            ],
        })
        .await
        .unwrap();
    let composition = AvailableComposition
        .pin(header.agent_preset_id(), None)
        .await
        .unwrap();
    let turns = Arc::new(ConcurrentResumeTurns {
        expected_execution: Some(execution),
        header: header.clone(),
        resume_issuer: ResumeAdmissionIssuer::new(),
        composition,
        entered: AtomicUsize::new(0),
        entered_notify: Notify::new(),
        release: Semaphore::new(1),
    });
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        turns,
        store,
        rsi_agent_context::ContextBudget::default(),
        Arc::new(UnavailableComposition),
        Arc::new(UnavailableWorkspace),
        Arc::new(UnavailableSettings),
        Arc::new(AvailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    )
    .with_execution(resolver.clone());
    let handle = service.attach(header.session_id()).await.unwrap();
    assert!(
        submit_text(handle, "new-input", "inspect target")
            .await
            .is_ok()
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
    service.stop().await.unwrap();
}

#[derive(Debug)]
struct RemoteWorkspace(
    rsi_execution::ExecutionCoordinates,
    std::sync::RwLock<Vec<String>>,
);
#[async_trait]
impl WorkspaceRegistry for RemoteWorkspace {
    async fn find(
        &self,
        _: &rsi_workspace_protocol::WorkspaceKey,
    ) -> rsi_workspace_protocol::Result<Option<rsi_workspace_protocol::WorkspaceRecord>> {
        panic!("coordinate lookup is not used by this fixture")
    }

    async fn display_order(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!("display ordering is not used by this fixture")
    }
    async fn insert_before(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!("display ordering is not used by this fixture")
    }

    async fn check_folders(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
        unreachable!("folder checks are not used by this fixture")
    }
    async fn update(
        &self,
        _id: &rsi_workspace_protocol::WorkspaceId,
        _name: Option<rsi_workspace_protocol::WorkspaceName>,
        _: Option<Vec<String>>,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
        unreachable!("updates are not used by this fixture")
    }
    async fn get(&self, id: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        assert_eq!(id, &workspace_id());
        Ok(WorkspaceRecord {
            extra_paths: self.1.read().unwrap().clone(),
            environment_revision: 1,
            name: None,
            created_at_ms: None,
            renamed_at_ms: None,
            id: id.clone(),
            coordinates: self.0.clone(),
        })
    }
    async fn order_seed(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        unreachable!()
    }
    async fn list(
        &self,
        _: Option<WorkspaceCursor>,
        _: usize,
    ) -> rsi_workspace_protocol::Result<WorkspacePage> {
        unreachable!()
    }
    async fn register_at(
        &self,
        _: &ExecutionLocation,
        _: &Path,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        unreachable!()
    }
    async fn status(&self, _: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceStatus> {
        unreachable!()
    }
    async fn delete_registration(&self, _: &WorkspaceId) -> rsi_workspace_protocol::Result<bool> {
        unreachable!()
    }
}

#[tokio::test]
async fn ssh_draft_requires_current_use_without_resolving_connection_or_local_path() {
    let coordinates = rsi_execution::ExecutionCoordinates::new(
        ExecutionLocation::Ssh {
            target: rsi_execution::ExecutionTargetId::parse("c".repeat(32)).unwrap(),
        },
        "/remote-only/never-read-on-service",
    )
    .unwrap();
    let access = Arc::new(Access::default());
    let store = Arc::new(MemoryStore::new());
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        store.clone(),
        rsi_agent_context::ContextBudget::default(),
        Arc::new(AvailableComposition),
        Arc::new(RemoteWorkspace(
            coordinates.clone(),
            std::sync::RwLock::default(),
        )),
        Arc::new(TextSettings),
        Arc::new(UnavailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    )
    .with_execution(access.clone());
    let scoped = service.scoped(CallOrigin::Device(AuthenticatedDevice::new(
        DeviceId::from_bytes([8; 16]),
        CancellationToken::new(),
    )));
    let request = CreateSession {
        fork: None,
        workspace_id: workspace_id(),
        session_id: SessionId::new("remote-draft").unwrap(),
        agent_preset_id: Some(AgentPresetId::new("image-preset").unwrap()),
    };
    assert!(matches!(
        scoped.create(request.clone()).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    access.granted.send_replace(true);
    let handle = scoped.create(request.clone()).await.unwrap();
    assert_eq!(handle.header().await.unwrap().coordinates(), &coordinates);
    assert!(matches!(
        store.header(&request.session_id).await,
        Err(rsi_agent_store_protocol::StoreError::NotFound(_))
    ));
    access.granted.send_replace(false);
    assert!(matches!(
        scoped.create(request).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(matches!(
        handle.header().await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    service.stop().await.unwrap();
}

async fn protected_fixture(
    policy: Arc<ProtectedView>,
) -> (
    tempfile::TempDir,
    LocalSessionService,
    Arc<Semaphore>,
    Arc<dyn SessionHandle>,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = rsi_workspace_protocol::canonical_native_path(dir.path().canonicalize().unwrap());
    let store = Arc::new(MemoryStore::new());
    let header = SessionHeader::new(
        SessionId::new("admitted-protected").unwrap(),
        1,
        rsi_execution::ExecutionCoordinates::new(ExecutionLocation::Local, path.to_str().unwrap())
            .unwrap(),
        AgentPresetId::new("standard").unwrap(),
        test_settings(),
    )
    .unwrap()
    .with_protection(
        rsi_agent_session_protocol::SessionProtectionScope::new("fixture", "protected").unwrap(),
    )
    .unwrap();
    store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: vec![
                SessionFact::new(
                    1,
                    1,
                    SessionFactBody::TurnAccepted {
                        turn_id: TurnId::new("accepted").unwrap(),
                        text: "history".into(),
                        model: None,
                        reasoning_effort: None,
                        sandbox: SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap()
                .into(),
            ],
        })
        .await
        .unwrap();
    let slots = Arc::new(Semaphore::new(1));
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        store,
        rsi_agent_context::ContextBudget::default(),
        Arc::new(UnavailableComposition),
        Arc::new(UnavailableWorkspace),
        Arc::new(UnavailableSettings),
        Arc::new(UnavailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    )
    .with_protection(policy)
    .with_execution(Arc::new(Access {
        slots: Some(slots.clone()),
        ..Default::default()
    }));
    let handle = service.attach(header.session_id()).await.unwrap();
    (dir, service, slots, handle)
}

#[derive(Debug, Default)]
struct ProtectedView(std::sync::Mutex<Vec<CancellationToken>>);
impl rsi_session_protocol::SessionProtection for ProtectedView {
    fn view(
        &self,
        _: &rsi_agent_session_protocol::SessionProtectionScope,
        _: &rsi_api_protocol::CallOrigin,
    ) -> rsi_session_protocol::Result<CancellationToken> {
        let lease = CancellationToken::new();
        self.0.lock().unwrap().push(lease.clone());
        Ok(lease)
    }
}

#[tokio::test]
async fn a_protected_stream_keeps_its_opening_lease_and_releases_execution_at_handoff() {
    let policy = Arc::new(ProtectedView::default());
    let (_dir, service, slots, handle) = protected_fixture(policy.clone()).await;
    policy.0.lock().unwrap().clear();
    let mut stream = handle
        .export(rsi_session_protocol::export::ExportOptions::default())
        .await
        .unwrap();
    assert_eq!(slots.available_permits(), 1);
    let leases = std::mem::take(&mut *policy.0.lock().unwrap());
    assert_eq!(leases.len(), 1);
    assert!(stream.next().await.unwrap().is_ok());
    leases[0].cancel();
    assert!(matches!(
        stream.next().await,
        Some(Err(SessionError::Api(ApiError::Unauthorized)))
    ));
    assert!(stream.next().await.is_none());
    service.stop().await.unwrap();
}

#[derive(Debug)]
struct UnavailableProtection(ApiError);
impl rsi_session_protocol::SessionProtection for UnavailableProtection {
    fn view(
        &self,
        _: &rsi_agent_session_protocol::SessionProtectionScope,
        _: &CallOrigin,
    ) -> rsi_session_protocol::Result<CancellationToken> {
        Err(SessionError::Api(self.0.clone()))
    }
}
#[tokio::test]
async fn recent_protection_infrastructure_errors_are_unavailable() {
    for error in [
        ApiError::Backend("policy read failed".into()),
        ApiError::Capacity,
        ApiError::Unavailable,
    ] {
        let (_dir, service, _slots, _handle) = protected_fixture(Arc::default()).await;
        let service = service.with_protection(Arc::new(UnavailableProtection(error)));
        assert!(matches!(
            service.list_recent(None, 1).await,
            Err(SessionError::Api(ApiError::Unavailable))
        ));
        service.stop().await.unwrap();
    }
}
#[tokio::test]
async fn protected_target_reference_capture_refuses_before_accessing_a_source() {
    let (_dir, service, _slots, handle) = protected_fixture(Arc::default()).await;
    assert!(matches!(
        handle
            .capture_reference(SessionId::new("missing-source").unwrap())
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    service.stop().await.unwrap();
}

#[tokio::test]
async fn protected_purge_is_refused_before_execution_admission() {
    let (_dir, service, slots, handle) = protected_fixture(Arc::default()).await;
    let header = handle.header().await.unwrap();
    let _occupied = slots.acquire().await.unwrap();
    let request = rsi_agent_store_protocol::PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("protected-purge")
            .unwrap(),
        targets: vec![rsi_agent_store_protocol::PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: 1,
            control_seq: 0,
        }],
    };
    assert!(matches!(
        service.preview_purge(request).await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    service.stop().await.unwrap();
}

#[tokio::test]
async fn session_turn_ingress_enforces_workspace_preset_sandbox_and_revocation_on_real_service() {
    use rsi_api_protocol::IngressPrincipal;
    use rsi_session_protocol::{
        IngressTurnPolicy, IngressTurnSubmission, SessionTurnIngress as _, ValidatedSessionInput,
    };
    use std::collections::BTreeSet;

    #[derive(Debug)]
    struct ConfigurableSettings(SandboxMode);
    impl AgentSettingsSource for ConfigurableSettings {
        fn current(&self) -> rsi_session_protocol::Result<FrozenAgentSettings> {
            FrozenAgentSettings::new(
                "ingress-settings",
                "system",
                ModelRef::new("provider", "model").unwrap(),
                self.0,
                true,
            )
            .map_err(|e| SessionError::Invalid(e.to_string()))
        }
    }

    #[derive(Debug)]
    struct MultiWorkspace {
        records: Vec<WorkspaceRecord>,
    }
    #[async_trait]
    impl WorkspaceRegistry for MultiWorkspace {
        async fn get(&self, id: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
            self.records
                .iter()
                .find(|r| &r.id == id)
                .cloned()
                .ok_or_else(|| rsi_workspace_protocol::WorkspaceError::Unknown(id.clone()))
        }
        async fn find(
            &self,
            key: &rsi_workspace_protocol::WorkspaceKey,
        ) -> rsi_workspace_protocol::Result<Option<WorkspaceRecord>> {
            Ok(self
                .records
                .iter()
                .find(|r| {
                    rsi_workspace_protocol::WorkspaceKey::from_coordinates(&r.coordinates) == *key
                })
                .cloned())
        }
        async fn display_order(
            &self,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
            unreachable!("display ordering is not used by this fixture")
        }
        async fn insert_before(
            &self,
            _: &WorkspaceId,
            _: Option<&WorkspaceId>,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
            unreachable!("display ordering is not used by this fixture")
        }
        async fn check_folders(
            &self,
            _: &rsi_workspace_protocol::WorkspaceId,
            _: Vec<String>,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
            unreachable!("folder checks are not used by this fixture")
        }
        async fn update(
            &self,
            _: &WorkspaceId,
            _: Option<rsi_workspace_protocol::WorkspaceName>,
            _: Option<Vec<String>>,
            _: Vec<String>,
        ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
            unreachable!("updates are not used by this fixture")
        }
        async fn order_seed(
            &self,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
            unreachable!("workspace order membership is not used by this fixture")
        }
        async fn list(
            &self,
            _: Option<WorkspaceCursor>,
            _: usize,
        ) -> rsi_workspace_protocol::Result<WorkspacePage> {
            Ok(WorkspacePage {
                records: self.records.clone(),
                next: None,
            })
        }
        async fn register_at(
            &self,
            location: &rsi_workspace_protocol::ExecutionLocation,
            path: &Path,
            _: Vec<String>,
        ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
            let path_str = path.to_str().unwrap_or("");
            self.records
                .iter()
                .find(|r| r.coordinates.location() == location && r.coordinates.path() == path_str)
                .cloned()
                .ok_or_else(|| {
                    rsi_workspace_protocol::WorkspaceError::Storage("unregistered".into())
                })
        }
        async fn status(
            &self,
            id: &WorkspaceId,
        ) -> rsi_workspace_protocol::Result<WorkspaceStatus> {
            if self.records.iter().any(|r| &r.id == id) {
                Ok(WorkspaceStatus::Ok)
            } else {
                Err(rsi_workspace_protocol::WorkspaceError::Unknown(id.clone()))
            }
        }
        async fn delete_registration(
            &self,
            _: &WorkspaceId,
        ) -> rsi_workspace_protocol::Result<bool> {
            unreachable!("delete_registration is not used by this fixture")
        }
    }

    #[derive(Debug, Default)]
    struct RecordingIngressTurns {
        submitted: Mutex<Vec<SubmitMessage>>,
    }
    #[async_trait]
    impl TurnService for RecordingIngressTurns {
        async fn submit_message(&self, request: SubmitMessage) -> TurnResult<MessageReceipt> {
            let receipt = MessageReceipt {
                session_id: request.session.session_id().clone(),
                message_id: request.message.message_id.clone(),
                accepted_control_seq: 1,
                observed_fact_seq: 0,
                state: MessageState::Pending,
            };
            self.submitted.lock().await.push(request);
            Ok(receipt)
        }
        async fn prepare_resume(&self, _: &SessionId) -> TurnResult<PreparedResumeSession> {
            unreachable!()
        }
        async fn submit(&self, _: SubmitTurn) -> TurnResult<SubmittedTurn> {
            unreachable!()
        }
        async fn submit_image(&self, _: SubmitImage) -> TurnResult<SubmittedTurn> {
            unreachable!()
        }
        async fn cancel(
            &self,
            _: &SessionId,
            _: &TurnId,
            _: Option<rsi_agent_session_protocol::CancelReason>,
        ) -> TurnResult<CancelResult> {
            unreachable!()
        }
        async fn observe(&self, _: &SessionId, _: u64) -> TurnResult<TurnObservation> {
            unreachable!()
        }
        async fn outcome(
            &self,
            _: &SessionId,
            _: &TurnId,
        ) -> TurnResult<Option<rsi_agent_session_protocol::TurnOutcome>> {
            unreachable!()
        }
        async fn session_header(&self, _: &SessionId) -> TurnResult<SessionHeader> {
            unreachable!()
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let allowed_dir = tmp.path().join("allowed");
    let other_dir = tmp.path().join("other");
    std::fs::create_dir(&allowed_dir).unwrap();
    std::fs::create_dir(&other_dir).unwrap();
    let allowed_canon =
        rsi_workspace_protocol::canonical_native_path(allowed_dir.canonicalize().unwrap());
    let other_canon =
        rsi_workspace_protocol::canonical_native_path(other_dir.canonicalize().unwrap());
    let allowed_ws = WorkspaceRecord {
        extra_paths: Vec::new(),
        environment_revision: 1,
        name: None,
        created_at_ms: None,
        renamed_at_ms: None,
        id: WorkspaceId::parse("1".repeat(64)).unwrap(),
        coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
            rsi_workspace_protocol::ExecutionLocation::Local,
            allowed_canon.to_str().unwrap(),
        )
        .unwrap(),
    };
    let other_ws = WorkspaceRecord {
        extra_paths: Vec::new(),
        environment_revision: 1,
        name: None,
        created_at_ms: None,
        renamed_at_ms: None,
        id: WorkspaceId::parse("2".repeat(64)).unwrap(),
        coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
            rsi_workspace_protocol::ExecutionLocation::Local,
            other_canon.to_str().unwrap(),
        )
        .unwrap(),
    };

    let make_service = |sandbox: SandboxMode, turns: Arc<RecordingIngressTurns>| {
        LocalSessionService::new(
            rsi_meta::Execution::native(tokio::runtime::Handle::current()),
            Arc::new(UnavailableCommands),
            Arc::new(UnavailableProjections),
            turns,
            Arc::new(MemoryStore::new()),
            rsi_agent_context::ContextBudget::default(),
            Arc::new(AvailableComposition),
            Arc::new(MultiWorkspace {
                records: vec![allowed_ws.clone(), other_ws.clone()],
            }),
            Arc::new(ConfigurableSettings(sandbox)),
            Arc::new(AvailableLanguage),
            Arc::new(UnavailableImage),
            Arc::new(UnavailableMedia),
            Arc::new(NoApprovalControl),
        )
    };

    let turns = Arc::new(RecordingIngressTurns::default());
    let service = make_service(SandboxMode::WorkspaceWrite, turns.clone());
    let revoked = CancellationToken::new();
    let origin = CallOrigin::Ingress(IngressPrincipal {
        host_id: "default".into(),
        ingress_id: "webhook-pr".into(),
        route_generation: 1,
        revoked: revoked.clone(),
    });
    let policy = IngressTurnPolicy {
        allowed_workspaces: BTreeSet::from([allowed_canon.to_str().unwrap().to_owned()]),
        required_preset: Some(AgentPresetId::new("default").unwrap()),
        max_sandbox: SandboxMode::WorkspaceWrite,
    };
    let make_sub = |ws: &str, sid: &str, mid: &str, preset: Option<&str>| IngressTurnSubmission {
        workspace: ws.into(),
        session_id: SessionId::new(sid).unwrap(),
        message_id: MessageId::new(mid).unwrap(),
        content: ValidatedSessionInput::try_from(vec![SessionInput::Text {
            text: "Review PR".into(),
        }])
        .unwrap(),
        agent_preset_id: preset.map(|p| AgentPresetId::new(p).unwrap()),
        attribution: None,
    };

    // 1. Valid submission into allowed local workspace succeeds with Application origin and no sandbox override.
    let receipt = service
        .submit_ingress_turn(
            origin.clone(),
            &policy,
            make_sub(
                allowed_canon.to_str().unwrap(),
                "sess-ok",
                "msg-1",
                Some("default"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(receipt.session_id.as_str(), "sess-ok");
    assert_eq!(turns.submitted.lock().await.len(), 1);
    assert_eq!(
        turns.submitted.lock().await[0].message.options.sandbox,
        None
    );

    // 2. Disallowed workspace is rejected fail-closed.
    assert!(matches!(
        service
            .submit_ingress_turn(
                origin.clone(),
                &policy,
                make_sub(
                    other_canon.to_str().unwrap(),
                    "sess-bad-ws",
                    "msg-2",
                    Some("default")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));

    // 3. Cross-workspace session hijack (existing session in `other_ws` addressed with `allowed_ws`) is rejected!
    let _other_draft = service
        .create(CreateSession {
            workspace_id: other_ws.id.clone(),
            session_id: SessionId::new("sess-in-other").unwrap(),
            agent_preset_id: Some(AgentPresetId::new("default").unwrap()),
            fork: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        service
            .submit_ingress_turn(
                origin.clone(),
                &policy,
                make_sub(
                    allowed_canon.to_str().unwrap(),
                    "sess-in-other",
                    "msg-3",
                    Some("default")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));

    // 4. Mismatched preset is rejected.
    assert!(matches!(
        service
            .submit_ingress_turn(
                origin.clone(),
                &policy,
                make_sub(
                    allowed_canon.to_str().unwrap(),
                    "sess-preset",
                    "msg-4",
                    Some("other")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));

    // 5. ReadOnly max_sandbox rejects a WorkspaceWrite session.
    let ro_policy = IngressTurnPolicy {
        max_sandbox: SandboxMode::ReadOnly,
        ..policy.clone()
    };
    assert!(matches!(
        service
            .submit_ingress_turn(
                origin.clone(),
                &ro_policy,
                make_sub(
                    allowed_canon.to_str().unwrap(),
                    "sess-ro",
                    "msg-5",
                    Some("default")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));

    // 6. Non-Ingress origin and revoked Ingress origin are both rejected.
    assert!(matches!(
        service
            .submit_ingress_turn(
                CallOrigin::Local,
                &policy,
                make_sub(
                    allowed_canon.to_str().unwrap(),
                    "sess-local",
                    "msg-6",
                    Some("default")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    revoked.cancel();
    assert!(matches!(
        service
            .submit_ingress_turn(
                origin.clone(),
                &policy,
                make_sub(
                    allowed_canon.to_str().unwrap(),
                    "sess-revoked",
                    "msg-7",
                    Some("default")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert_eq!(turns.submitted.lock().await.len(), 1);
    service.stop().await.unwrap();

    // 7. Host configured with DangerFullAccess default settings is unconditionally denied for ingress turns!
    let danger_turns = Arc::new(RecordingIngressTurns::default());
    let danger_service = make_service(SandboxMode::DangerFullAccess, danger_turns.clone());
    let fresh_origin = CallOrigin::Ingress(IngressPrincipal {
        host_id: "default".into(),
        ingress_id: "webhook-pr".into(),
        route_generation: 2,
        revoked: CancellationToken::new(),
    });
    assert!(matches!(
        danger_service
            .submit_ingress_turn(
                fresh_origin,
                &policy,
                make_sub(
                    allowed_canon.to_str().unwrap(),
                    "sess-danger",
                    "msg-8",
                    Some("default")
                ),
            )
            .await,
        Err(SessionError::Api(ApiError::Unauthorized))
    ));
    assert!(danger_turns.submitted.lock().await.is_empty());
    danger_service.stop().await.unwrap();
}

#[tokio::test]
async fn turn_roots_follow_the_initial_registration_only_on_next_turn_and_exact_ssh_host() {
    use rsi_agent_turn_protocol::{TurnClaimIssuer, WorkspaceEnvironment};
    let remote = |name: &str| ExecutionLocation::Ssh {
        target: rsi_execution::ExecutionTargetId::parse(name.repeat(32)).unwrap(),
    };
    let location = remote("a");
    let coordinates =
        rsi_execution::ExecutionCoordinates::new(location.clone(), "/work/main").unwrap();
    let registry = Arc::new(RemoteWorkspace(
        coordinates.clone(),
        std::sync::RwLock::default(),
    ));
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        Arc::new(MemoryStore::new()),
        rsi_agent_context::ContextBudget::default(),
        Arc::new(AvailableComposition),
        registry.clone(),
        Arc::new(TextSettings),
        Arc::new(UnavailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    );
    let header = Arc::new(
        SessionHeader::new(
            SessionId::new("turn-roots").unwrap(),
            1,
            coordinates,
            AgentPresetId::new("image-preset").unwrap(),
            test_settings(),
        )
        .unwrap(),
    );
    // On Unix the candidate also exists locally, but only the target may answer.
    #[cfg(not(windows))]
    let extra = tempfile::tempdir().unwrap();
    #[cfg(not(windows))]
    let path = extra.path().to_str().unwrap();
    // A literal backslash in a POSIX name does not put this sibling under main.
    #[cfg(windows)]
    let path = r"/work/main\peer";
    let reads = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(execution_fixture::Gate::default());
    let execution = execution_fixture::lease_with_canonical_path(
        location,
        gate.clone(),
        path.to_owned(),
        reads.clone(),
    );
    let other =
        execution_fixture::lease(remote("b"), Arc::new(execution_fixture::Gate::default()), 1);
    let issuer = TurnClaimIssuer::new();
    let claim = |id| {
        let claim = issuer.issue(
            "executor".into(),
            id,
            header.session_id().clone(),
            TurnId::new(format!("turn-{id}")).unwrap(),
            header.clone(),
            1,
            id,
            id,
        );
        issuer
            .bind_execution(claim, Some(execution.clone()), Some(workspace_id()))
            .unwrap()
    };
    let mut first = claim(1);
    first.readmit_workspace(&service).await.unwrap();
    *registry.1.write().unwrap() = vec!["/work/main/already-covered".into(), path.to_owned()];
    first.readmit_workspace(&service).await.unwrap();
    assert!(first.execution().unwrap().workspace_roots().is_empty());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let mut next = claim(2);
    next.readmit_workspace(&service).await.unwrap();
    assert_eq!(
        next.execution().unwrap().workspace_roots(),
        &[Path::new(path)]
    );
    assert!(execution.workspace_roots().is_empty());
    assert!(matches!(
        service.readmit(&workspace_id(), &header, &other).await,
        Err(TurnError::ExecutionUnavailable)
    ));
    gate.revoked.store(true, Ordering::SeqCst);
    let mut disconnected = claim(3);
    disconnected.readmit_workspace(&service).await.unwrap();
    assert!(
        disconnected
            .execution()
            .unwrap()
            .workspace_roots()
            .is_empty()
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    service.stop().await.unwrap();
}
