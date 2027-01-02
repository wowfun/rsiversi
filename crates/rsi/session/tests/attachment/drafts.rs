use super::*;
use rsi_session_protocol::{DraftClaim, SessionIngress as _};

#[tokio::test]
async fn explicit_release_rejects_construction_and_expires_escaped_draft_handles() {
    use rsi_session_protocol::{DraftRelease, SessionDraftControl as _};
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(true);
    let service = service(directory.path(), preparation.clone());
    let input = request("explicit-release");
    let creating = tokio::spawn({
        let service = service.clone();
        let input = input.clone();
        async move { service.create(input).await }
    });
    preparation.entered.acquire().await.unwrap().forget();
    assert_eq!(service.release_draft(&input.session_id), DraftRelease::Busy);
    preparation.release.as_ref().unwrap().add_permits(1);
    let handle = creating.await.unwrap().unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    assert_eq!(
        service.release_draft(&input.session_id),
        DraftRelease::Released
    );
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
    assert!(handle.header().await.is_err());
    assert_eq!(
        service.release_draft(&input.session_id),
        DraftRelease::NotDraft
    );
    service.stop().await.unwrap();
}

fn device(byte: u8) -> rsi_api_protocol::CallOrigin {
    rsi_api_protocol::CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([byte; 16]),
        CancellationToken::new(),
    ))
}

#[tokio::test(start_paused = true)]
async fn device_slots_cover_creating_and_ready_drafts_and_retries_share_the_first_owner() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(true);
    let service = service(directory.path(), preparation.clone());
    let mut waiters = Vec::new();
    for index in 0..64 {
        let input = request(&format!("device-draft-{index}"));
        let service = service.clone();
        waiters.push(tokio::spawn(async move {
            service.scoped(device(1)).create(input).await
        }));
        preparation.entered.acquire().await.unwrap().forget();
    }
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 64);
    assert!(matches!(
        service
            .scoped(device(1))
            .create(request("over-device"))
            .await,
        Err(SessionError::Capacity)
    ));
    for waiter in waiters {
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
    }
    assert!(matches!(
        service
            .scoped(device(1))
            .create(request("still-full"))
            .await,
        Err(SessionError::Capacity)
    ));
    let first = request("device-draft-0");
    let peer = tokio::spawn({
        let service = service.clone();
        let first = first.clone();
        async move { service.scoped(device(2)).create(first).await }
    });
    let separate = tokio::spawn({
        let service = service.clone();
        let input = request("other-device");
        async move { service.scoped(device(2)).create(input).await }
    });
    preparation.entered.acquire().await.unwrap().forget();
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 65);
    preparation.release.as_ref().unwrap().add_permits(65);
    let shared = peer.await.unwrap().unwrap();
    separate.await.unwrap().unwrap();
    assert_eq!(
        shared.header().await.unwrap(),
        service
            .scoped(device(1))
            .create(first.clone())
            .await
            .unwrap()
            .header()
            .await
            .unwrap()
    );
    assert_eq!(
        shared.header().await.unwrap(),
        service
            .create(first.clone())
            .await
            .unwrap()
            .header()
            .await
            .unwrap()
    );
    assert_eq!(
        preparation.calls.load(Ordering::SeqCst),
        65,
        "caller views share the original preparation"
    );
    let mut conflict = first;
    conflict.agent_preset_id =
        Some(rsi_agent_session_protocol::AgentPresetId::new("other-agent").unwrap());
    assert!(matches!(
        service.scoped(device(2)).create(conflict).await,
        Err(SessionError::DraftConflict { .. })
    ));
    assert!(matches!(
        service
            .scoped(device(1))
            .create(request("ready-full"))
            .await,
        Err(SessionError::Capacity)
    ));
    tokio::time::advance(std::time::Duration::from_mins(61)).await;
    tokio::task::yield_now().await;
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
    assert!(matches!(
        shared.header().await,
        Err(SessionError::NotFound(_))
    ));
    preparation.release.as_ref().unwrap().add_permits(1);
    service
        .scoped(device(1))
        .create(request("after-device-expiry"))
        .await
        .unwrap();
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 66);
    service.stop().await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
}

async fn advance_past_expiry_before_next_sweep() {
    use std::time::Duration;
    // Let the sweeper arm its next minute ten seconds before the idle hour.
    tokio::time::advance(Duration::from_hours(1) - Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(11)).await;
}

#[tokio::test(start_paused = true)]
async fn admission_reclaims_expired_drafts_between_periodic_sweeps() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let service = service(directory.path(), preparation.clone());
    let peer = service.scoped(device(2));
    let first = peer.create(request("peer")).await.unwrap();
    let client = service.scoped(device(1));
    for index in 0..64 {
        client
            .create(request(&format!("draft-{index}")))
            .await
            .unwrap();
    }
    advance_past_expiry_before_next_sweep().await;
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 65);

    // Reusing one expired identity leaves the full device alone.
    let replacement = peer.create(request("peer")).await.unwrap();
    assert!(matches!(
        first.header().await,
        Err(SessionError::NotFound(_))
    ));
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 65);
    // The next device admission needs capacity before the next sweep.
    client.create(request("new")).await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 2);
    replacement.header().await.unwrap();
    service.stop().await.unwrap();
}

#[derive(Debug)]
struct Preparation {
    calls: AtomicUsize,
    leases: Arc<AtomicUsize>,
    entered: Semaphore,
    release: Option<Semaphore>,
}

impl Preparation {
    fn new(blocked: bool) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            leases: Arc::new(AtomicUsize::new(0)),
            entered: Semaphore::new(0),
            release: blocked.then(|| Semaphore::new(0)),
        })
    }
}

#[async_trait]
impl AgentComposition for Preparation {
    async fn default_preset_id(&self) -> Result<AgentPresetId, AgentCompositionError> {
        Ok(AgentPresetId::new("tracked").unwrap())
    }
    async fn pin(
        &self,
        preset: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin, AgentCompositionError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.add_permits(1);
        if let Some(release) = &self.release {
            release.acquire().await.unwrap().forget();
        }
        PinTracker(self.leases.clone()).pin(preset, None).await
    }
}

fn service(path: &Path, preparation: Arc<dyn AgentComposition>) -> Arc<LocalSessionService> {
    service_with_store(path, preparation, Arc::new(MemoryStore::new()))
}

fn service_with_store(
    path: &Path,
    preparation: Arc<dyn AgentComposition>,
    store: Arc<MemoryStore>,
) -> Arc<LocalSessionService> {
    Arc::new(LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        store,
        rsi_agent_context::ContextBudget::default(),
        preparation,
        Arc::new(AvailableWorkspace::at(path)),
        Arc::new(TextSettings),
        Arc::new(AvailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    ))
}

#[tokio::test]
async fn shared_blank_restores_its_selected_preset_for_another_authorized_device() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let start = || service_with_store(directory.path(), Preparation::new(false), store.clone());
    let first = start();
    let unregistered = directory.path().join("sdk-directory");
    std::fs::create_dir(&unregistered).unwrap();
    let input = shared_blank(&unregistered, "shared-blank");
    let handle = first
        .create_shared_blank(input.clone(), device(1), DraftClaim::JoinIdentical)
        .await
        .unwrap();
    let draft = handle.draft_snapshot().await.unwrap();
    assert_eq!(draft.header.coordinates(), &input.coordinates);
    let changed = first
        .attach(&input.session_id)
        .await
        .unwrap()
        .select_preset(rsi_session_protocol::SelectDraftPreset {
            preset_id: AgentPresetId::new("selected").unwrap(),
            expected_revision: draft.revision,
        })
        .await
        .unwrap();
    let private = request("private");
    first
        .scoped(device(1))
        .create(private.clone())
        .await
        .unwrap();
    first.stop().await.unwrap();
    let cold = start();
    let reader = cold.scoped(device(2));
    let rows = reader.list_recent(None, 8).await.unwrap().sessions;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].header, *changed.header);
    assert!(rows[0].is_blank());
    let handle = reader.attach(&input.session_id).await.unwrap();
    let restored = handle.draft_snapshot().await.unwrap();
    assert_eq!(restored.header, changed.header);
    assert!(restored.command_inputs.is_empty());
    assert!(matches!(
        reader.attach(&private.session_id).await,
        Err(SessionError::NotFound(_))
    ));
    let revoked = device(3);
    if let rsi_api_protocol::CallOrigin::Device(device) = &revoked {
        device.revoked.cancel();
    }
    assert!(cold.scoped(revoked).list_recent(None, 8).await.is_err());
    cold.stop().await.unwrap();
}

fn request(id: &str) -> CreateSession {
    CreateSession {
        fork: None,
        workspace_id: workspace_id(),
        session_id: SessionId::new(id).unwrap(),
        agent_preset_id: None,
    }
}

#[tokio::test]
async fn exclusive_blank_claim_rejects_a_contender_during_preparation_and_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let prepare = Preparation::new(true);
    let first = service_with_store(directory.path(), prepare.clone(), store.clone());
    let input = shared_blank(directory.path(), "plugin-owned");
    let pending = tokio::spawn({
        let service = first.clone();
        let input = input.clone();
        async move {
            service
                .create_shared_blank(input, device(1), DraftClaim::Exclusive)
                .await
        }
    });
    prepare.entered.acquire().await.unwrap().forget();
    assert!(matches!(
        first
            .create_shared_blank(input.clone(), device(2), DraftClaim::Exclusive)
            .await,
        Err(SessionError::Invalid(_))
    ));
    prepare.release.as_ref().unwrap().add_permits(1);
    let original = pending.await.unwrap().unwrap().header().await.unwrap();
    let joined = first
        .create_shared_blank(input.clone(), device(2), DraftClaim::JoinIdentical)
        .await
        .unwrap();
    assert_eq!(joined.header().await.unwrap(), original);
    first.stop().await.unwrap();
    let cold = service_with_store(directory.path(), Preparation::new(false), store);
    assert!(matches!(
        cold.create_shared_blank(input.clone(), device(2), DraftClaim::Exclusive)
            .await,
        Err(SessionError::Invalid(_))
    ));
    assert_eq!(
        cold.scoped(device(2))
            .attach(&input.session_id)
            .await
            .unwrap()
            .header()
            .await
            .unwrap(),
        original
    );
    cold.stop().await.unwrap();
}

#[tokio::test]
async fn full_device_reclaims_only_unused_shared_preparations() {
    let dir = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let service = service(dir.path(), preparation.clone());
    let create = |id: &str| {
        service.create_shared_blank(
            shared_blank(dir.path(), id),
            device(1),
            DraftClaim::JoinIdentical,
        )
    };
    let private = request("private");
    service
        .scoped(device(1))
        .create(private.clone())
        .await
        .unwrap();
    let live = create("live").await.unwrap();
    let retained = create("retained")
        .await
        .unwrap()
        .retain_draft()
        .unwrap()
        .unwrap();
    let changed = create("changed").await.unwrap();
    let selected = service
        .attach(&SessionId::new("changed").unwrap())
        .await
        .unwrap()
        .select_preset(rsi_session_protocol::SelectDraftPreset {
            expected_revision: 0,
            preset_id: AgentPresetId::new("selected").unwrap(),
        })
        .await
        .unwrap();
    drop(changed);
    let mut handles = Vec::new();
    for n in 0..60 {
        handles.push(create(&format!("catalog-{n:02}")).await.unwrap());
    }
    let saved = handles[0].header().await.unwrap();
    assert!(matches!(create("extra").await, Err(SessionError::Capacity)));
    drop(handles);
    for n in 0..12 {
        create(&format!("extra-{n:02}")).await.unwrap();
    }
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 64);
    assert!(retained.is_active());
    assert_eq!(live.draft_snapshot().await.unwrap().revision, 0);
    let reader = service.scoped(device(1));
    reader
        .attach(&private.session_id)
        .await
        .unwrap()
        .draft_snapshot()
        .await
        .unwrap();
    let reopened = reader
        .attach(selected.header.session_id())
        .await
        .unwrap()
        .draft_snapshot()
        .await
        .unwrap();
    assert_eq!(reopened.revision, selected.revision);
    assert_eq!(
        reader
            .attach(saved.session_id())
            .await
            .unwrap()
            .header()
            .await
            .unwrap(),
        saved
    );
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 64);
    service.stop().await.unwrap();
}

#[tokio::test]
async fn concurrent_creates_keep_one_preparation_after_the_first_waiter_is_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(true);
    let service = service(directory.path(), preparation.clone());
    let request = request("concurrent-draft");
    let first = tokio::spawn({
        let service = service.clone();
        let request = request.clone();
        async move { service.create(request).await }
    });
    preparation.entered.acquire().await.unwrap().forget();
    let mut peers = Vec::new();
    for _ in 0..32 {
        peers.push(tokio::spawn({
            let service = service.clone();
            let request = request.clone();
            async move { service.create(request).await }
        }));
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    preparation.release.as_ref().unwrap().add_permits(33);
    let expected = service.create(request.clone()).await.unwrap();
    for peer in peers {
        assert!(Arc::ptr_eq(&expected, &peer.await.unwrap().unwrap()));
    }
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 1);
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    assert_eq!(
        service
            .attach(&request.session_id)
            .await
            .unwrap()
            .header()
            .await
            .unwrap(),
        expected.header().await.unwrap()
    );
    service.stop().await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
    assert!(expected.header().await.is_err());
}

#[tokio::test(start_paused = true)]
async fn capacity_precedes_preparation_and_idle_sweep_releases_pins_held_by_local_handles() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let service = service(directory.path(), preparation.clone());
    let mut first = None;
    for index in 0..1024 {
        let handle = service
            .create(request(&format!("draft-{index}")))
            .await
            .unwrap();
        if index == 0 {
            first = Some(handle);
        }
    }
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1024);
    assert!(matches!(
        service.create(request("overflow")).await,
        Err(SessionError::Capacity)
    ));
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 1024);
    let first = first.unwrap();
    tokio::time::advance(std::time::Duration::from_mins(59)).await;
    first.header().await.unwrap();
    tokio::time::advance(std::time::Duration::from_mins(2)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        preparation.leases.load(Ordering::SeqCst),
        1,
        "only the active draft renews"
    );
    let after = service.create(request("after-expiry")).await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 2);
    tokio::time::advance(std::time::Duration::from_mins(61)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        preparation.leases.load(Ordering::SeqCst),
        0,
        "escaped handles cannot retain expired pins"
    );
    assert!(matches!(
        first.header().await,
        Err(SessionError::NotFound(_))
    ));
    assert!(matches!(
        after.header().await,
        Err(SessionError::NotFound(_))
    ));
    service.create(request("draft-0")).await.unwrap();
    assert!(
        matches!(first.header().await, Err(SessionError::NotFound(_))),
        "a new lease cannot revive an old handle"
    );
    service.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn lifecycle_pressure_reclaims_expired_drafts_before_registering_a_blank() {
    use rsi_session_protocol::{DraftRelease, SessionDraftControl as _};
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let store = Arc::new(MemoryStore::new());
    let service = service_with_store(directory.path(), preparation.clone(), store.clone());
    // The handle still owns a lifecycle gate after giving up its draft slot.
    let old = service.create(request("old")).await.unwrap();
    assert_eq!(
        service.release_draft(old.header().await.unwrap().session_id()),
        DraftRelease::Released
    );
    for index in 0..1023 {
        service
            .create(request(&format!("draft-{index}")))
            .await
            .unwrap();
    }
    let input = shared_blank(directory.path(), "replacement");
    let create = || service.create_shared_blank(input.clone(), device(1), DraftClaim::Exclusive);
    assert!(matches!(create().await, Err(SessionError::Capacity)));
    assert!(
        matches!(
            store.attachment_header(&input.session_id).await,
            Err(rsi_agent_store_protocol::StoreError::NotFound(_))
        ),
        "capacity rejection must leave no shared blank"
    );
    advance_past_expiry_before_next_sweep().await;
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1023);

    let replacement = create().await.unwrap();
    assert_eq!(
        replacement.header().await.unwrap().session_id(),
        &input.session_id
    );
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    assert!(old.header().await.is_err());
    service.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_active_operation_owns_its_pin_until_completion_then_gets_a_fresh_idle_lease() {
    use futures_util::StreamExt as _;
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let approvals = Arc::new(TreeApprovals::default());
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        Arc::new(MemoryStore::new()),
        rsi_agent_context::ContextBudget::default(),
        preparation.clone(),
        Arc::new(AvailableWorkspace::at(directory.path())),
        Arc::new(TextSettings),
        Arc::new(AvailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        approvals.clone(),
    );
    let handle = service.create(request("active-draft")).await.unwrap();
    let retained = handle.retain_draft().unwrap().unwrap();
    let gate = approvals.pending.lock().await;
    let mut pending = Box::pin(handle.pending_approvals());
    assert!(futures_util::poll!(&mut pending).is_pending());
    assert_eq!(approvals.reads.load(Ordering::SeqCst), 1);
    drop(retained);
    tokio::time::advance(std::time::Duration::from_mins(61)).await;
    tokio::task::yield_now().await;
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    drop(gate);
    pending.await.unwrap();
    tokio::time::advance(std::time::Duration::from_mins(59)).await;
    let mut observer = handle.observe_draft().await.unwrap();
    assert_eq!(observer.next().await.unwrap().unwrap(), Some(0));
    tokio::time::advance(std::time::Duration::from_mins(2)).await;
    assert!(matches!(
        handle.header().await,
        Err(SessionError::NotFound(_))
    ));
    service.stop().await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn failed_preparation_releases_its_reserved_slot_for_the_next_attempt() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(directory.path(), Arc::new(FailingComposition));
    for index in 0..1025 {
        assert!(matches!(
            service
                .create(request(&format!("failed-{index}")))
                .await,
            Err(SessionError::Invalid(message)) if message.contains("missing-preset") && message.contains("unavailable")
        ));
    }
    service.stop().await.unwrap();
}

#[tokio::test]
async fn retirement_cancels_owned_preparation_and_rejects_later_admission() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(true);
    let service = service(directory.path(), preparation.clone());
    let request = request("retiring-draft");
    let waiter = tokio::spawn({
        let service = service.clone();
        let request = request.clone();
        async move { service.create(request).await }
    });
    preparation.entered.acquire().await.unwrap().forget();
    service.stop().await.unwrap();
    assert!(matches!(
        waiter.await.unwrap(),
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        service.create(request).await,
        Err(SessionError::ShuttingDown)
    ));
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn hung_preparation_expires_its_waiters_and_releases_device_capacity() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(true);
    let service = service(directory.path(), preparation.clone());
    let mut waiters = Vec::new();
    for index in 0..64 {
        let service = service.clone();
        let input = request(&format!("hung-{index}"));
        waiters.push(tokio::spawn(async move {
            service.scoped(device(1)).create(input).await
        }));
        preparation.entered.acquire().await.unwrap().forget();
    }
    assert!(matches!(
        service.scoped(device(1)).create(request("full")).await,
        Err(SessionError::Capacity)
    ));
    tokio::time::advance(std::time::Duration::from_mins(61)).await;
    for waiter in waiters {
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("creation must expire")
            .unwrap();
        assert!(matches!(result, Err(SessionError::Backend(error)) if error.contains("deadline")));
    }
    preparation.release.as_ref().unwrap().add_permits(1);
    service
        .scoped(device(1))
        .create(request("hung-0"))
        .await
        .unwrap();
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 65);
    service.stop().await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
}

async fn assert_fresh_evidence_avoids_fact_reads(handle: &dyn SessionHandle, store: &MemoryStore) {
    store.take_fact_read_cursors();
    for _ in 0..5 {
        assert!(matches!(
            handle
                .evidence(rsi_session_protocol::EvidenceRead {
                    tool_summary: false,
                    intent_seq: 1,
                    section: rsi_agent_session_protocol::EvidenceSection::System,
                    offset: 0,
                    maximum_bytes: 1024,
                })
                .await,
            Err(SessionError::NotFound(_))
        ));
    }
    assert!(
        store.take_fact_read_cursors().is_empty(),
        "Fresh evidence reads must not enter the cold loader"
    );
}

#[tokio::test]
async fn fresh_reads_reconcile_competing_publications_without_submitting() {
    for conflicting in [false, true] {
        for first_read in ["header", "history", "export", "attach"] {
            let directory = tempfile::tempdir().unwrap();
            let store = Arc::new(MemoryStore::new());
            let preparation = Preparation::new(false);
            let service = LocalSessionService::new(
                rsi_meta::Execution::native(tokio::runtime::Handle::current()),
                Arc::new(UnavailableCommands),
                Arc::new(UnavailableProjections),
                Arc::new(UnavailableTurns::default()),
                store.clone(),
                rsi_agent_context::ContextBudget::default(),
                preparation.clone(),
                Arc::new(AvailableWorkspace::at(directory.path())),
                Arc::new(TextSettings),
                Arc::new(AvailableLanguage),
                Arc::new(UnavailableImage),
                Arc::new(UnavailableMedia),
                Arc::new(NoApprovalControl),
            );
            let handle = service
                .create(request("published-elsewhere"))
                .await
                .unwrap();
            let draft = handle.header().await.unwrap();
            assert!(
                handle
                    .history_before(None, 128)
                    .await
                    .unwrap()
                    .facts
                    .is_empty()
            );
            assert_fresh_evidence_avoids_fact_reads(handle.as_ref(), store.as_ref()).await;
            let durable = publish_competing(store.as_ref(), &draft, conflicting).await;
            match first_read {
                "header" => {
                    let result = handle.header().await;
                    if conflicting {
                        assert!(matches!(result, Err(SessionError::NotFound(_))));
                    } else {
                        assert_eq!(*result.unwrap(), durable);
                    }
                }
                "history" => {
                    let result = handle.history_before(None, 128).await;
                    if conflicting {
                        assert!(matches!(result, Err(SessionError::NotFound(_))));
                    } else {
                        assert_eq!(result.unwrap().facts.len(), 1);
                    }
                }
                "export" => {
                    use futures_util::StreamExt;
                    use rsi_session_protocol::export::{ExportEvent, ExportOptions};
                    let result = handle.export(ExportOptions::default()).await;
                    if conflicting {
                        assert!(matches!(result, Err(SessionError::NotFound(_))));
                    } else {
                        assert!(matches!(
                            result.unwrap().next().await.unwrap().unwrap(),
                            ExportEvent::Start { session_id, through_seq, .. }
                                if &session_id == draft.session_id() && through_seq == "1"
                        ));
                    }
                }
                "attach" => {
                    assert_eq!(
                        *service
                            .attach(draft.session_id())
                            .await
                            .unwrap()
                            .header()
                            .await
                            .unwrap(),
                        durable
                    );
                }
                _ => unreachable!(),
            }
            assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
            if conflicting {
                assert!(matches!(
                    handle.header().await,
                    Err(SessionError::NotFound(_))
                ));
                assert!(matches!(
                    handle.history_before(None, 128).await,
                    Err(SessionError::NotFound(_))
                ));
            }
            let reads = store.activity_read_counts().2;
            let attached = service.attach(draft.session_id()).await.unwrap();
            let attached_header = attached.header().await.unwrap();
            assert_eq!(*attached_header, durable);
            assert_eq!(Arc::ptr_eq(&attached_header, &draft), !conflicting);
            if !conflicting {
                assert_eq!(store.activity_read_counts().2, reads);
            }
            assert_eq!(
                attached
                    .history_before(None, 128)
                    .await
                    .unwrap()
                    .facts
                    .len(),
                1
            );
            service.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn stop_during_fresh_publication_keeps_the_active_lease_until_io_finishes() {
    let preparation = Preparation::new(false);
    let gate = Arc::new(Semaphore::new(0));
    let workspace = Arc::new(RejectingWorkspace {
        gate: Some(gate.clone()),
        ..Default::default()
    });
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns::default()),
        Arc::new(MemoryStore::new()),
        rsi_agent_context::ContextBudget::default(),
        preparation.clone(),
        workspace.clone(),
        Arc::new(TextSettings),
        Arc::new(AvailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    );
    let handle = service.create(request("stop-active")).await.unwrap();
    let work = tokio::spawn(submit_text(handle.clone(), "blocked", "input"));
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while workspace.registrations.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    service.stop().await.unwrap();
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    assert!(matches!(
        handle.header().await,
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        submit_text(handle.clone(), "new", "rejected").await,
        Err(SessionError::ShuttingDown)
    ));
    gate.add_permits(1);
    assert!(matches!(work.await.unwrap(), Err(SessionError::Backend(_))));
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
    assert!(handle.header().await.is_err());
}

async fn publish_competing(
    store: &dyn SessionStore,
    draft: &SessionHeader,
    conflicting: bool,
) -> SessionHeader {
    let durable = SessionHeader::new_local(
        draft.session_id().clone(),
        draft.created_at_ms() + u64::from(conflicting),
        draft.canonical_cwd(),
        draft.agent_preset_id().clone(),
        draft.settings().clone(),
    )
    .unwrap();
    store
        .append(AppendBatch {
            session_id: durable.session_id().clone(),
            expected_seq: 0,
            header: Some(durable.clone()),
            facts: vec![
                SessionFact::new(
                    1,
                    1,
                    SessionFactBody::TurnAccepted {
                        reasoning_effort: None,
                        turn_id: TurnId::new("competing").unwrap(),
                        text: "durable truth".into(),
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
    durable
}

#[tokio::test(start_paused = true)]
async fn workspace_read_lease_holds_actual_draft_only_until_finite_read_ends() {
    use rsi_session_protocol::SessionReads as _;
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let service = service(directory.path(), preparation.clone());
    let input = request("read-draft");
    let handle = service.create(input).await.unwrap();
    let header = handle.header().await.unwrap();
    let target = header.session_id().clone();
    let read = service
        .acquire(rsi_api_protocol::CallOrigin::Local, &target)
        .await
        .unwrap();
    assert_eq!(read.header(), header.as_ref());
    tokio::time::advance(std::time::Duration::from_mins(61)).await;
    tokio::task::yield_now().await;
    assert!(
        service
            .acquire(rsi_api_protocol::CallOrigin::Local, &target)
            .await
            .is_ok()
    );
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    drop(read);
    tokio::time::advance(std::time::Duration::from_mins(61)).await;
    tokio::task::yield_now().await;
    assert!(matches!(
        service
            .acquire(rsi_api_protocol::CallOrigin::Local, &target)
            .await,
        Err(SessionError::NotFound(_))
    ));
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 0);
    service.stop().await.unwrap();
}

#[tokio::test]
async fn idle_read_fence_allows_immediate_draft_release_without_waiting_for_expiry() {
    use rsi_session_protocol::{DraftRelease, SessionDraftControl as _, SessionReads as _};
    let directory = tempfile::tempdir().unwrap();
    let service = service(directory.path(), Preparation::new(false));
    let handle = service.create(request("idle-fence")).await.unwrap();
    let header = handle.header().await.unwrap();
    let target = header.session_id().clone();
    let read = service
        .acquire(rsi_api_protocol::CallOrigin::Local, &target)
        .await
        .unwrap();
    let fence = read.fence().clone();
    assert_eq!(service.release_draft(&target), DraftRelease::Busy);
    drop(read);
    assert!(!fence.is_retiring());
    assert_eq!(service.release_draft(&target), DraftRelease::Released);
    assert!(
        service
            .acquire(rsi_api_protocol::CallOrigin::Local, &target)
            .await
            .is_err()
    );
    drop(fence);
    service.stop().await.unwrap();
}

#[tokio::test]
async fn workspace_read_binding_rejects_missing_session_and_service_retirement_cancels_lease() {
    use rsi_session_protocol::SessionReads as _;
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let service = service(directory.path(), preparation);
    let handle = service.create(request("bound-read")).await.unwrap();
    let header = handle.header().await.unwrap();
    let missing = SessionId::new("missing-read").unwrap();
    assert!(matches!(
        service
            .acquire(rsi_api_protocol::CallOrigin::Local, &missing)
            .await,
        Err(SessionError::NotFound(_))
    ));
    let target = header.session_id();
    let read = service
        .acquire(rsi_api_protocol::CallOrigin::Local, target)
        .await
        .unwrap();
    assert!(!read.is_retiring());
    service.stop().await.unwrap();
    assert!(read.is_retiring());
    assert!(matches!(
        service
            .acquire(rsi_api_protocol::CallOrigin::Local, target)
            .await,
        Err(SessionError::ShuttingDown)
    ));
    drop(read);
}

#[tokio::test]
async fn shared_draft_state_does_not_share_the_first_callers_authority() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(false);
    let service = service(directory.path(), preparation.clone());
    let input = request("caller-bound-draft");
    let origin = device(1);
    let rsi_api_protocol::CallOrigin::Device(first_device) = &origin else {
        unreachable!()
    };
    let revoked = first_device.revoked.clone();
    let first = service.scoped(origin).create(input.clone()).await.unwrap();
    let second = service
        .scoped(device(2))
        .create(input.clone())
        .await
        .unwrap();
    let header = first.header().await.unwrap();
    revoked.cancel();
    assert!(matches!(
        first.header().await,
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
    ));
    assert_eq!(second.header().await.unwrap(), header);
    assert_eq!(
        service
            .scoped(device(2))
            .attach(&input.session_id)
            .await
            .unwrap()
            .header()
            .await
            .unwrap(),
        header
    );
    assert_eq!(
        service.create(input).await.unwrap().header().await.unwrap(),
        header
    );
    assert_eq!(preparation.calls.load(Ordering::SeqCst), 1);
    assert_eq!(preparation.leases.load(Ordering::SeqCst), 1);
    service.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn enumerating_device_drafts_is_private_and_does_not_renew_the_idle_lease() {
    let directory = tempfile::tempdir().unwrap();
    let preparation = Preparation::new(true);
    let service = service(directory.path(), preparation.clone());
    let origin = device(1);
    let rsi_api_protocol::CallOrigin::Device(owner) = origin.clone() else {
        unreachable!()
    };
    let rsi_api_protocol::CallOrigin::Device(other) = device(2) else {
        unreachable!()
    };
    let source = request("blank");
    let workspace = source.workspace_id.clone();
    let creating = tokio::spawn({
        let service = service.clone();
        async move { service.scoped(origin).create(source).await }
    });
    preparation.entered.acquire().await.unwrap().forget();
    assert!(
        service
            .device_drafts(&owner, None)
            .await
            .unwrap()
            .is_empty()
    );
    preparation.release.as_ref().unwrap().add_permits(1);
    let handle = creating.await.unwrap().unwrap();
    tokio::time::advance(std::time::Duration::from_mins(30)).await;
    let drafts = service
        .device_drafts(&owner, Some(&workspace))
        .await
        .unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].session_id.as_str(), "blank");
    assert_eq!(drafts[0].workspace_id.as_ref(), Some(&workspace));
    assert_eq!(drafts[0].inherited_turns, 0);
    assert!(
        service
            .device_drafts(&owner, Some(&WorkspaceId::from_bytes([17; 32])))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .device_drafts(&other, None)
            .await
            .unwrap()
            .is_empty()
    );
    tokio::time::advance(std::time::Duration::from_mins(31)).await;
    assert!(
        service
            .device_drafts(&owner, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(handle.header().await.is_err());
    service.stop().await.unwrap();
}
