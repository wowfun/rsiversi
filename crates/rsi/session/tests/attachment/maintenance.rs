use super::*;
use futures_util::StreamExt as _;
use rsi_agent_session_protocol::{AgentControlRecord, AgentControlRecordBody, TurnOutcome};
use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend, PurgeRequest, PurgeTarget};
use rsi_session_protocol::SessionIngress as _;
use rsi_session_protocol::SessionReads;

async fn publish_observed_source(
    service: &LocalSessionService,
    source_id: &SessionId,
) -> Arc<dyn rsi_session_protocol::SessionHandle> {
    let source = service
        .create(CreateSession {
            fork: None,
            workspace_id: workspace_id(),
            session_id: source_id.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let mut observer = source
        .observe(rsi_agent_turn_protocol::ObservationCursor {
            control_seq: 0,
            fact_seq: 0,
        })
        .await
        .unwrap();
    submit_text(source.clone(), "source-input", "retained source")
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), observer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    source
}

async fn running_service(
    directory: &std::path::Path,
) -> (
    LocalSessionService,
    Arc<rsi_agent_kernel::AgentKernel>,
    Arc<rsi_agent_store_sqlite::SqliteStore>,
) {
    let store =
        Arc::new(rsi_agent_store_sqlite::SqliteStore::open(directory.join("store")).unwrap());
    let composition = Arc::new(AvailableComposition);
    let kernel = Arc::new(
        rsi_agent_kernel::AgentKernel::recover(store.clone(), composition.clone())
            .await
            .unwrap(),
    );
    let service = LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        kernel.clone(),
        kernel.clone(),
        kernel.clone(),
        store.clone(),
        rsi_agent_context::ContextBudget::default(),
        composition,
        Arc::new(AvailableWorkspace::at(directory)),
        Arc::new(TextSettings),
        Arc::new(AvailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    );
    (service, kernel, store)
}

#[tokio::test]
async fn tree_delete_timeout_leaves_the_held_turn_cancelled_and_allows_retry() {
    use rsi_agent_turn_protocol::TurnExecution;
    let directory = tempfile::tempdir().unwrap();
    let (service, kernel, store) = running_service(directory.path()).await;
    let workers = kernel.start_workers();
    let id = SessionId::new("held-turn").unwrap();
    let source = publish_observed_source(&service, &id).await;
    let executor = kernel.register("delayed-executor".into()).unwrap();
    let claim = kernel
        .claim("delayed-executor", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let stop = kernel.cancellation(&claim).unwrap();
    let op = || rsi_agent_store_protocol::MaintenanceOperationId::new("retire-held").unwrap();
    let delete = tokio::spawn({
        let service = service.clone();
        let id = id.clone();
        async move { service.delete_tree(&id, op()).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), stop.cancelled())
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_millis(3001)).await;
    assert!(matches!(delete.await.unwrap(), Err(SessionError::Capacity)));
    tokio::time::resume();
    assert!(service.purge_status("retire-held").await.unwrap().is_none());
    assert!(matches!(
        source.header().await,
        Err(SessionError::ShuttingDown)
    ));
    let reopened = service.attach(&id).await.unwrap();
    assert_eq!(reopened.header().await.unwrap().session_id(), &id);
    assert!(stop.is_cancelled());
    kernel
        .finish_turn(&claim, &TurnOutcome::Cancelled)
        .await
        .unwrap();
    let facts = store
        .read_facts(
            &id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(matches!(
        facts.facts.last().unwrap().body(),
        SessionFactBody::TurnTerminal {
            outcome: TurnOutcome::Cancelled,
            ..
        }
    ));
    let receipt = service.delete_tree(&id, op()).await.unwrap();
    assert!(receipt.store.complete);
    assert!(store.header(&id).await.is_err());
    drop(executor);
    service.stop().await.unwrap();
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn fork_draft_blocks_source_purge_then_hands_retention_to_its_durable_header() {
    use rsi_agent_store_protocol::PurgeBlocker;
    use rsi_agent_turn_protocol::TurnExecution;
    use rsi_session_protocol::SessionDraftControl;
    let directory = tempfile::tempdir().unwrap();
    let (service, kernel, store) = running_service(directory.path()).await;
    let workers = kernel.start_workers();
    let source_id = SessionId::new("fork-retention-source").unwrap();
    let source = publish_observed_source(&service, &source_id).await;
    let executor = kernel.register("fork-retention".into()).unwrap();
    let claim = kernel
        .claim("fork-retention", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let header = source.header().await.unwrap();
    let cut = store.read_watermarks(&source_id).await.unwrap();
    let purge = PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("fork-retention-purge")
            .unwrap(),
        targets: vec![PurgeTarget {
            session_id: source_id.clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: cut.durable_fact_seq,
            control_seq: cut.durable_control_seq,
        }],
    };
    let request = |name| CreateSession {
        workspace_id: workspace_id(),
        session_id: SessionId::new(name).unwrap(),
        agent_preset_id: None,
        fork: Some(rsi_session_protocol::ForkDraft {
            source_session_id: source_id.clone(),
            point: rsi_agent_session_protocol::ForkPoint::through(claim.turn_id()),
            turns: rsi_agent_session_protocol::ForkTurnSelection::All,
        }),
    };
    let released_id = SessionId::new("released-draft").unwrap();
    service.create(request("released-draft")).await.unwrap();
    assert!(
        service
            .preview_purge(purge.clone())
            .await
            .unwrap()
            .blockers
            .contains(&PurgeBlocker::Busy {
                session_id: source_id.clone()
            })
    );
    assert!(service.purge(purge.clone()).await.unwrap().is_err());
    assert_eq!(
        service.release_draft(&released_id),
        rsi_session_protocol::DraftRelease::Released
    );
    assert!(
        service
            .preview_purge(purge.clone())
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    let draft = service.create(request("published-fork")).await.unwrap();
    submit_text(draft, "child-input", "publish history reference")
        .await
        .unwrap();
    let preview = service.preview_purge(purge).await.unwrap();
    assert!(preview.blockers.is_empty(), "{preview:?}");
    drop(executor);
    service.stop().await.unwrap();
    kernel.shutdown(workers).await.unwrap();
}
#[derive(Debug)]
struct RemovedExecution;
impl rsi_execution::ExecutionResolver for RemovedExecution {
    fn admit_for(
        &self,
        _: &rsi_api_protocol::CallOrigin,
        _: &rsi_execution::ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionOperation> {
        Err(rsi_api_protocol::ApiError::Unavailable)
    }
    fn lease(
        &self,
        _: rsi_api_protocol::CallOrigin,
        _: &rsi_execution::ExecutionLocation,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionLease> {
        Err(rsi_api_protocol::ApiError::Unavailable)
    }
    fn visibility(
        &self,
        _: &rsi_api_protocol::CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        Err(rsi_api_protocol::ApiError::Unavailable)
    }
}
#[tokio::test]
async fn purge_cancels_soft_reads_but_waits_for_actual_ownership_and_fences_old_handles() {
    purge_scenario(0).await;
}
#[tokio::test]
async fn tree_delete_timeout_releases_fence_and_retry_retires_once() {
    purge_scenario(6).await;
}
#[tokio::test]
async fn purge_drain_timeout_is_a_known_refusal_before_the_response_deadline() {
    purge_scenario(1).await;
}
#[tokio::test]
async fn uncertain_purge_without_commit_reconciles_absence_and_allows_retry() {
    purge_scenario(2).await;
}
#[tokio::test]
async fn uncertain_purge_with_commit_reconciles_retirement_and_resumes() {
    purge_scenario(3).await;
}
#[tokio::test]
async fn purge_timeout_retry_observes_inflight_work_without_readmitting_it() {
    purge_scenario(4).await;
}
#[tokio::test]
async fn spill_cleanup_failure_keeps_the_store_receipt_and_retries_after_cache_restart() {
    purge_scenario(5).await;
}
#[derive(Debug)]
struct FailCleanupOnce {
    inner: Arc<rsi_spill_local::LocalSpillStore>,
    fail: std::sync::atomic::AtomicBool,
    fences: AtomicUsize,
}
#[async_trait]
impl rsi_spill::SpillReader for FailCleanupOnce {
    async fn read(
        &self,
        locator: &rsi_spill::SpillLocator,
        offset: u64,
        limit: usize,
    ) -> rsi_spill::Result<rsi_spill::SpillPage> {
        rsi_spill::SpillReader::read(self.inner.as_ref(), locator, offset, limit).await
    }
}
#[async_trait]
impl rsi_spill::SpillStore for FailCleanupOnce {
    fn scope(&self, scope: rsi_spill::SpillScope) -> Arc<dyn rsi_spill::CaptureSink> {
        self.inner.scope(scope)
    }
    fn generation_scope(&self) -> rsi_spill::SpillScope {
        self.inner.generation_scope()
    }
    fn fence(&self, scope: &rsi_spill::SpillScope) {
        self.fences.fetch_add(1, Ordering::SeqCst);
        self.inner.fence(scope);
    }
    async fn cleanup(&self, scope: &rsi_spill::SpillScope) -> rsi_spill::Result<()> {
        if self.fail.swap(false, Ordering::SeqCst) {
            return Err(rsi_spill::SpillError::Unavailable(
                "injected cleanup failure".into(),
            ));
        }
        self.inner.cleanup(scope).await
    }
    async fn is_clean(&self, scope: &rsi_spill::SpillScope) -> rsi_spill::Result<bool> {
        self.inner.is_clean(scope).await
    }
}
#[expect(
    clippy::too_many_lines,
    reason = "One retirement scenario covers read drain, durable commit and old-handle fencing."
)]
async fn purge_scenario(scenario: u8) {
    use rsi_spill::{SpillReader as _, SpillStore as _};
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        rsi_agent_store_sqlite::SqliteStore::open(directory.path().join("store")).unwrap(),
    );
    let header = SessionHeader::new_local(
        SessionId::new("purge-service").unwrap(),
        1,
        directory.path().canonicalize().unwrap().to_string_lossy(),
        AgentPresetId::new("image-preset").unwrap(),
        test_settings(),
    )
    .unwrap();
    let turn = TurnId::new("completed").unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header.clone()),
                facts: vec![
                    Arc::new(
                        SessionFact::new(
                            1,
                            1,
                            SessionFactBody::TurnAccepted {
                                turn_id: turn.clone(),
                                text: "fixture".into(),
                                model: None,
                                reasoning_effort: None,
                                sandbox: SandboxMode::WorkspaceWrite,
                                require_approval: false,
                            },
                        )
                        .unwrap(),
                    ),
                    Arc::new(
                        SessionFact::new(
                            2,
                            2,
                            SessionFactBody::TurnTerminal {
                                turn_id: turn.clone(),
                                outcome: TurnOutcome::Completed,
                                result: None,
                            },
                        )
                        .unwrap(),
                    ),
                ],
                controls: vec![
                    AgentControlRecord::new(
                        1,
                        2,
                        AgentControlRecordBody::TurnBoundaryRecorded {
                            turn_id: turn,
                            terminal_fact_seq: 2,
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let composition = Arc::new(AvailableComposition);
    let kernel = Arc::new(
        rsi_agent_kernel::AgentKernel::recover(store.clone(), composition.clone())
            .await
            .unwrap(),
    );
    let service = Arc::new(LocalSessionService::new(
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
        Arc::new(UnavailableCommands),
        Arc::new(UnavailableProjections),
        Arc::new(UnavailableTurns {
            retirement: Some(kernel.clone()),
            ..Default::default()
        }),
        store.clone(),
        rsi_agent_context::ContextBudget::default(),
        composition,
        Arc::new(AvailableWorkspace::at(directory.path())),
        Arc::new(TextSettings),
        Arc::new(UnavailableLanguage),
        Arc::new(UnavailableImage),
        Arc::new(UnavailableMedia),
        Arc::new(NoApprovalControl),
    ));
    let spill = if scenario == 5 {
        let mut config = rsi_spill_local::SpillLocalConfig::new(directory.path().join("spill"));
        config.minimum_free_bytes = 0;
        let inner = rsi_spill_local::LocalSpillStore::open(config.clone())
            .await
            .unwrap();
        let scope = rsi_spill::SpillScope::new("session", header.session_id().as_str());
        let reference = inner
            .save_text(scope.clone(), "complete text")
            .await
            .unwrap();
        let pending = inner.scope(scope.clone()).capture().unwrap();
        assert!(pending.write(b"not yet complete").await);
        let flaky = Arc::new(FailCleanupOnce {
            inner,
            fail: std::sync::atomic::AtomicBool::new(true),
            fences: AtomicUsize::new(0),
        });
        let selected: Arc<std::sync::Mutex<Arc<dyn rsi_spill::SpillStore>>> =
            Arc::new(std::sync::Mutex::new(flaky.clone()));
        Some((config, scope, reference, pending, flaky, selected))
    } else {
        None
    };
    let service = if let Some((_, _, _, _, _, selected)) = &spill {
        let selected = selected.clone();
        Arc::new(
            service
                .as_ref()
                .clone()
                .with_spill(move || Some(selected.lock().unwrap().clone())),
        )
    } else {
        service
    };
    let device = service.scoped(rsi_api_protocol::CallOrigin::Device(
        rsi_api_protocol::AuthenticatedDevice::new(
            rsi_api_protocol::DeviceId::from_bytes([7; 16]),
            tokio_util::sync::CancellationToken::new(),
        ),
    ));
    assert!(matches!(
        device.preview_cas_gc(1).await,
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
    ));
    assert!(matches!(
        device.cas_gc_status("private-operation").await,
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
    ));
    let handle = service.attach(header.session_id()).await.unwrap();
    let original_header = handle.header().await.unwrap();
    let unavailable = service
        .as_ref()
        .clone()
        .with_execution(Arc::new(RemovedExecution));
    assert!(matches!(
        unavailable.attach(header.session_id()).await,
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    ));
    if scenario == 6 {
        let op = || rsi_agent_store_protocol::MaintenanceOperationId::new("delete-tree").unwrap();
        let id = header.session_id();
        let read = service
            .acquire(rsi_api_protocol::CallOrigin::Local, id)
            .await
            .unwrap();
        assert!(device.delete_tree(id, op()).await.is_err());
        assert!(!read.is_retiring());
        let task = tokio::spawn({
            let service = service.clone();
            let id = id.clone();
            async move { service.delete_tree(&id, op()).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), read.fence().retired())
            .await
            .unwrap();
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_millis(3001)).await;
        assert!(matches!(task.await.unwrap(), Err(SessionError::Capacity)));
        tokio::time::resume();
        assert!(service.purge_status("delete-tree").await.unwrap().is_none());
        assert!(service.attach(id).await.is_ok());
        drop(read);
        let receipt = service.delete_tree(id, op()).await.unwrap();
        assert!(receipt.store.complete);
        assert!(store.header(id).await.is_err());
        assert_eq!(service.delete_tree(id, op()).await.unwrap(), receipt);
        service.stop().await.unwrap();
        return;
    }
    let mut exporting = handle
        .export(rsi_session_protocol::export::ExportOptions::default())
        .await
        .unwrap();
    assert!(exporting.next().await.unwrap().is_ok());
    let read = service
        .acquire(rsi_api_protocol::CallOrigin::Local, header.session_id())
        .await
        .unwrap();
    let request = PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("service-purge")
            .unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: 2,
            control_seq: 1,
        }],
    };
    assert!(
        service
            .preview_purge(request.clone())
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    // A later busy target must not be attributed to the first selected Session.
    let first = SessionHeader::new_local(
        SessionId::new("purge-first").unwrap(),
        1,
        directory.path().canonicalize().unwrap().to_string_lossy(),
        AgentPresetId::new("image-preset").unwrap(),
        test_settings(),
    )
    .unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: first.session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(first.clone()),
                facts: store
                    .read_facts(
                        header.session_id(),
                        0,
                        2,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                    )
                    .await
                    .unwrap()
                    .facts
                    .into_iter()
                    .map(Arc::new)
                    .collect(),
                controls: store
                    .read_controls(
                        header.session_id(),
                        0,
                        1,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                    )
                    .await
                    .unwrap()
                    .records,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let busy = kernel
        .prepare_retirement(std::slice::from_ref(header.session_id()))
        .unwrap();
    let mut selected = request.clone();
    selected.targets.insert(
        0,
        PurgeTarget {
            session_id: first.session_id().clone(),
            header_sha256: first.fingerprint().to_owned(),
            fact_seq: 2,
            control_seq: 1,
        },
    );
    let expected = vec![rsi_agent_store_protocol::PurgeBlocker::Busy {
        session_id: header.session_id().clone(),
    }];
    assert_eq!(
        service
            .preview_purge(selected.clone())
            .await
            .unwrap()
            .blockers,
        expected
    );
    assert_eq!(
        service.purge(selected).await.unwrap().unwrap_err().blockers,
        expected
    );
    assert!(!read.is_retiring());
    // A rejected selection releases earlier reservations.
    drop(
        kernel
            .prepare_retirement(std::slice::from_ref(first.session_id()))
            .unwrap(),
    );
    drop(busy);
    if matches!(scenario, 2 | 3) {
        store.fail_next_purge_admission(scenario == 3);
    }
    let pause = (scenario == 4).then(|| store.pause_next_purge_admission());
    let purging = tokio::spawn({
        let service = service.clone();
        let request = request.clone();
        async move { service.purge(request).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), read.fence().retired())
        .await
        .unwrap();
    assert!(matches!(
        exporting.next().await,
        Some(Err(SessionError::ShuttingDown))
    ));
    assert!(exporting.next().await.is_none());
    assert!(!purging.is_finished());
    assert!(store.header(header.session_id()).await.is_ok());
    assert!(matches!(
        handle.header().await,
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        handle.answer_and_remember(remember_request()).await,
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        handle.observe_goal().await,
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        handle.observe_models().await,
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        handle.observe_projections().await,
        Err(SessionError::ShuttingDown)
    ));
    if scenario == 1 {
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
    }
    let mut receipt = if let Some((entered, pause)) = pause {
        drop(read);
        entered.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        assert!(matches!(
            purging.await.unwrap(),
            Err(SessionError::MaintenanceOutcomeUnknown { .. })
        ));
        tokio::time::resume();
        assert!(matches!(
            service.purge(request.clone()).await,
            Err(SessionError::MaintenanceOutcomeUnknown { .. })
        ));
        let mut other = request.clone();
        other.operation_id =
            rsi_agent_store_protocol::MaintenanceOperationId::new("different-operation").unwrap();
        assert!(matches!(
            service.purge(other).await,
            Err(SessionError::Capacity)
        ));
        drop(pause);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match service.purge(request.clone()).await {
                    Ok(Ok(receipt)) if receipt.store.complete => break receipt,
                    Ok(Ok(_))
                    | Err(
                        SessionError::MaintenanceOutcomeUnknown { .. } | SessionError::Capacity,
                    ) => tokio::task::yield_now().await,
                    other => panic!("unexpected reconciliation: {other:?}"),
                }
            }
        })
        .await
        .unwrap()
    } else if matches!(scenario, 0 | 5) {
        drop(read);
        purging.await.unwrap().unwrap().unwrap()
    } else {
        if scenario == 1 {
            assert!(matches!(
                purging.await.unwrap(),
                Err(SessionError::Capacity)
            ));
            tokio::time::resume();
            drop(read);
        } else {
            drop(read);
            assert!(matches!(
                purging.await.unwrap(),
                Err(SessionError::MaintenanceOutcomeUnknown { .. })
            ));
            assert!(
                service.attach(header.session_id()).await.is_err(),
                "unreadable admission retains its owners"
            );
        }
        if scenario >= 2 {
            let revoked = tokio_util::sync::CancellationToken::new();
            revoked.cancel();
            let denied = service.scoped(rsi_api_protocol::CallOrigin::Device(
                rsi_api_protocol::AuthenticatedDevice::new(
                    rsi_api_protocol::DeviceId::from_bytes([8; 16]),
                    revoked,
                ),
            ));
            assert!(matches!(
                denied.purge_status("unrelated-operation").await,
                Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
            ));
            let removed = service
                .as_ref()
                .clone()
                .with_execution(Arc::new(RemovedExecution));
            assert_eq!(
                removed.purge_status("unrelated-operation").await.unwrap(),
                None
            );
            if scenario == 3 {
                assert!(matches!(
                    removed.purge_status("service-purge").await,
                    Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
                ));
            }
        }
        let status = service.purge_status("service-purge").await.unwrap();
        assert_eq!(status.is_some(), scenario == 3);
        if scenario != 3 {
            let reopened = service
                .attach(header.session_id())
                .await
                .expect("confirmed absence reopens fresh handles");
            assert!(!Arc::ptr_eq(
                &original_header,
                &reopened.header().await.unwrap()
            ));
            assert!(
                handle.header().await.is_err(),
                "the old handle remains fenced"
            );
        }
        service.purge(request.clone()).await.unwrap().unwrap()
    };
    let reopened = if let Some((config, scope, reference, pending, flaky, selected)) = &spill {
        assert!(receipt.store.complete);
        assert_eq!(receipt.spill, rsi_session_protocol::CleanupStatus::Failed);
        assert!(flaky.fences.load(Ordering::SeqCst) > 0);
        assert!(pending.finish().await.is_none());
        assert!(flaky.read(&reference.locator, 0, 20).await.is_err());
        assert!(!flaky.is_clean(scope).await.unwrap());
        assert_eq!(
            service
                .purge_status("service-purge")
                .await
                .unwrap()
                .unwrap()
                .spill,
            rsi_session_protocol::CleanupStatus::Pending
        );
        // Completed Store binding survives an absent cache cleanup intent and cache restart.
        flaky.inner.shutdown().await;
        let reopened = rsi_spill_local::LocalSpillStore::open(config.clone())
            .await
            .unwrap();
        *selected.lock().unwrap() = reopened.clone();
        assert!(!reopened.is_clean(scope).await.unwrap());
        receipt = service.purge(request.clone()).await.unwrap().unwrap();
        assert_eq!(receipt.spill, rsi_session_protocol::CleanupStatus::Complete);
        assert!(reopened.is_clean(scope).await.unwrap());
        Some(reopened)
    } else {
        assert_eq!(
            receipt.spill,
            rsi_session_protocol::CleanupStatus::Unavailable
        );
        None
    };
    assert!(receipt.store.complete);
    assert_eq!(
        receipt.navigation,
        rsi_session_protocol::CleanupStatus::Unavailable
    );
    assert!(service.attach(header.session_id()).await.is_err());
    assert_eq!(
        service.purge_status("service-purge").await.unwrap(),
        Some(receipt.clone())
    );
    assert_eq!(service.purge(request).await.unwrap().unwrap(), receipt);
    service.stop().await.unwrap();
    if let Some(reopened) = reopened {
        reopened.shutdown().await;
    }
}
