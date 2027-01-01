#![allow(unused_variables)]
use super::*;
use crate::HistorySources;
use rsi_agent_session_protocol::*;
use rsi_agent_store_protocol::AppendBatch;
use rsi_agent_testkit::{MemoryStore, append_history_fixture};
use rsi_api_protocol::{ApiError, CallOrigin, Result};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[test]
fn a_blank_history_page_advances_but_a_stale_scan_stops_only_native_discovery() {
    let mut cursor = DiscoveryCursor::default();
    let after = SessionId::new("blank").unwrap();
    let page = StoreHistorySourcePage {
        last_scanned: Some(after.clone()),
        entries: Vec::new(),
        has_more: true,
    };
    assert!(cursor.consume_native(Ok(page.clone()), 1).is_empty());
    assert_eq!(cursor.native_after.as_ref(), Some(&after));
    assert!(!cursor.native_done && !cursor.metadata_unavailable);
    assert!(cursor.external_next);
    assert!(cursor.consume_native(Ok(page), 1).is_empty());
    assert!(cursor.native_done && !cursor.external_done);
    assert!(cursor.metadata_unavailable);
    assert_eq!(cursor.sources, 0);
    assert_eq!(cursor.native_after, Some(after));
}

#[test]
fn oversized_history_pages_do_not_consume_counts_or_advance_the_cursor() {
    let mut cursor = DiscoveryCursor {
        sources: PASS_SOURCES - 1,
        ..DiscoveryCursor::default()
    };
    let entries = ["a", "b"].map(|id| (SessionId::new(id).unwrap(), Err(StoreError::ReadCapacity)));
    let page = StoreHistorySourcePage {
        last_scanned: Some(entries[1].0.clone()),
        entries: entries.into(),
        has_more: false,
    };
    assert!(cursor.consume_native(Ok(page), 1).is_empty());
    assert!(cursor.metadata_unavailable && cursor.native_done);
    assert_eq!(cursor.sources, PASS_SOURCES - 1);
    assert_eq!(cursor.native_after, None);
}

#[test]
fn selected_sources_keep_valid_neighbors_and_distinguish_absence_from_read_failure() {
    let coordinates = rsi_execution::ExecutionCoordinates::new(
        rsi_execution::ExecutionLocation::Local,
        "/workspace",
    )
    .unwrap();
    let first = SessionId::new("first").unwrap();
    let second = SessionId::new("second").unwrap();
    let selection = [&first, &second];
    let read = |id: &SessionId| {
        Ok(StoreHistorySource {
            header: history_header(&coordinates, id.clone()),
            durable_fact_seq: 3,
        })
    };
    for (row, expected_gap) in [
        (Err(StoreError::NotFound(first.to_string())), false),
        (Err(StoreError::Corrupt("damaged Header".into())), true),
        (read(&second), true),
    ] {
        let mut unavailable = false;
        let rows = Ok(vec![row, read(&second)]);
        let admitted =
            selected_native_sources(&selection, rows, &mut unavailable).collect::<Vec<_>>();
        assert_eq!(admitted.len(), 1);
        assert_eq!(admitted[0].header.session_id(), &second);
        assert_eq!(unavailable, expected_gap);
    }
    for batch in [Err(StoreError::ReadCapacity), Ok(vec![read(&first)])] {
        let mut unavailable = false;
        assert!(
            selected_native_sources(&selection, batch, &mut unavailable)
                .next()
                .is_none()
        );
        assert!(unavailable);
    }
}

#[derive(Debug)]
struct Fixture {
    workspace: rsi_workspace_protocol::WorkspaceRecord,
    gets: AtomicUsize,
    observed: Vec<rsi_acp_protocol::observation::Snapshot>,
    head_reads: AtomicUsize,
    scopes: Arc<tokio::sync::Semaphore>,
    admits: AtomicUsize,
    revoke_admit_at: AtomicUsize,
    revoked: CancellationToken,
}
mod sessions {
    use super::Fixture;
    use rsi_agent_session_protocol::SessionId;
    use rsi_session_protocol::*;
    use std::sync::Arc;
    #[async_trait::async_trait]
    impl SessionService for Fixture {
        async fn read_summary(
            &self,
            session_id: &SessionId,
        ) -> Result<rsi_session_protocol::SessionSummary> {
            panic!("unused history fixture facet")
        }
        async fn create(&self, request: CreateSession) -> Result<Arc<dyn SessionHandle>> {
            panic!("unused history fixture facet")
        }
        async fn attach(&self, session_id: &SessionId) -> Result<Arc<dyn SessionHandle>> {
            panic!("unused history fixture facet")
        }
        async fn list_recent(
            &self,
            after: Option<&RecentSessionCursor>,
            limit: usize,
        ) -> Result<RecentSessionPage> {
            panic!("unused history fixture facet")
        }
    }
    #[async_trait::async_trait]
    impl SessionIngress for Fixture {
        async fn device_drafts(
            &self,
            _: &rsi_api_protocol::AuthenticatedDevice,
            _: Option<&rsi_workspace_protocol::WorkspaceId>,
        ) -> rsi_session_protocol::Result<Vec<rsi_session_protocol::DeviceDraft>> {
            Ok(Vec::new())
        }
        fn scoped(&self, origin: rsi_api_protocol::CallOrigin) -> Arc<dyn SessionService> {
            panic!("unused history fixture facet")
        }
    }
}
mod external {
    use super::Fixture;
    use rsi_acp_protocol::{
        observation::{
            ConversationId, ObservationHead, Original, Page, Record, RecordKind, Snapshot,
        },
        service::*,
    };

    pub(super) fn observations() -> Vec<Snapshot> {
        (0..4)
            .map(|n| Snapshot {
                id: ConversationId::new(format!("observed-{n}")).unwrap(),
                endpoint: "test".into(),
                cwd: "/workspace".into(),
                generation: 0,
                epoch: 1,
                status: rsi_acp_protocol::observation::Status::Starting,
                remote: None,
                completion: None,
                capabilities: rsi_acp_protocol::observation::Capabilities::default(),
            })
            .collect()
    }

    #[async_trait::async_trait]
    impl ObservationHistory for Fixture {
        async fn list(&self, after: Option<ConversationId>) -> Result<Vec<Snapshot>> {
            assert!(after.is_none());
            Ok(self.observed.clone())
        }
        async fn heads(
            &self,
            ids: Vec<ConversationId>,
        ) -> Result<Vec<(ConversationId, ObservationHead)>> {
            if self
                .head_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                == 1
            {
                return Err(Error::Busy);
            }
            assert_eq!(ids.len(), 4);
            Ok(ids
                .into_iter()
                .map(|id| {
                    let saved = self.observed.iter().find(|s| s.id == id).unwrap();
                    let cwd = if id.as_str() == "observed-3" {
                        "/moved".into()
                    } else {
                        saved.cwd.clone()
                    };
                    (
                        id,
                        ObservationHead {
                            cwd,
                            epoch: saved.epoch + 1,
                            through: 0,
                        },
                    )
                })
                .collect())
        }
        async fn page(&self, id: &ConversationId, epoch: u64, after: u64) -> Result<(Page, usize)> {
            // Current catalog entries must not call this path.
            assert_eq!((id.as_str(), epoch, after), ("selected", 2, 0));
            let records = (1..=18)
                .map(|sequence| Record {
                    sequence,
                    epoch,
                    kind: RecordKind::User,
                    bytes: size(sequence),
                    value: (sequence == 1).then(|| payload(sequence)),
                })
                .collect();
            Ok((
                Page {
                    records,
                    has_more: false,
                },
                size(1),
            ))
        }
        async fn original(
            &self,
            id: &ConversationId,
            epoch: u64,
            sequence: u64,
            through: u64,
        ) -> Result<Original> {
            assert_eq!((id.as_str(), epoch), ("selected", 2));
            if through == sequence {
                assert!((2..=17).contains(&sequence));
            } else {
                assert_eq!((sequence, through), (17, 18));
            }
            Ok(Original {
                kind: RecordKind::User,
                bytes: size(sequence),
                value: payload(sequence),
            })
        }
    }
    fn size(sequence: u64) -> usize {
        match sequence {
            1 => 128 * 1024,
            17 => 896 * 1024,
            _ => 1024 * 1024,
        }
    }

    fn payload(sequence: u64) -> serde_json::Value {
        let mut value = serde_json::json!([
            {"type":"image","data":"","text":"forbidden"},
            {"type":"text","text":format!("record {sequence}")}
        ]);
        let padding = size(sequence) - value.to_string().len();
        value[0]["data"] = serde_json::Value::String("a".repeat(padding));
        value
    }
}
mod workspaces {
    use super::Fixture;
    use rsi_workspace_protocol::*;
    use std::path::Path;
    use std::sync::atomic::Ordering;
    #[async_trait::async_trait]
    impl WorkspaceRegistry for Fixture {
        async fn find(
            &self,
            key: &rsi_workspace_protocol::WorkspaceKey,
        ) -> rsi_workspace_protocol::Result<Option<rsi_workspace_protocol::WorkspaceRecord>>
        {
            assert_eq!(
                *key,
                rsi_workspace_protocol::WorkspaceKey::from_coordinates(&self.workspace.coordinates)
            );
            self.get(&self.workspace.id).await.map(Some)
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

        async fn get(&self, id: &WorkspaceId) -> Result<WorkspaceRecord> {
            let _ = self.gets.fetch_add(1, Ordering::SeqCst);
            assert_eq!(id, &self.workspace.id);
            Ok(self.workspace.clone())
        }
        async fn list(
            &self,
            after: Option<WorkspaceCursor>,
            limit: usize,
        ) -> Result<WorkspacePage> {
            panic!("unused history fixture facet")
        }
        async fn order_seed(&self) -> Result<WorkspaceOrderSeed> {
            panic!("unused history fixture facet")
        }
        async fn register_at(
            &self,
            location: &ExecutionLocation,
            path: &Path,
            _: Vec<String>,
        ) -> Result<WorkspaceRecord> {
            panic!("unused history fixture facet")
        }
        async fn status(&self, id: &WorkspaceId) -> Result<WorkspaceStatus> {
            panic!("unused history fixture facet")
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
            id: &WorkspaceId,
            name: Option<rsi_workspace_protocol::WorkspaceName>,
            _: Option<Vec<String>>,
            _: Vec<String>,
        ) -> Result<WorkspaceRecord> {
            panic!("unused history fixture facet")
        }
        async fn delete_registration(&self, id: &WorkspaceId) -> Result<bool> {
            panic!("unused history fixture facet")
        }
    }
}
impl rsi_execution::ExecutionResolver for Fixture {
    fn visibility(&self, _: &CallOrigin) -> Result<rsi_execution::ExecutionVisibility> {
        panic!("unused visibility")
    }
    fn admit_for(
        &self,
        _: &CallOrigin,
        _: &rsi_execution::ExecutionLocation,
        kind: rsi_execution::ExecutionAdmissionKind,
    ) -> Result<rsi_execution::ExecutionOperation> {
        let n = self.admits.fetch_add(1, Ordering::SeqCst) + 1;
        if self.revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        if n == self.revoke_admit_at.load(Ordering::SeqCst) {
            self.revoked.cancel();
        }
        if kind == rsi_execution::ExecutionAdmissionKind::Publication {
            return Ok(rsi_execution::ExecutionOperation::new(()));
        }
        let permit = self
            .scopes
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        Ok(rsi_execution::ExecutionOperation::new(permit))
    }
    fn lease(
        &self,
        _: CallOrigin,
        _: &rsi_execution::ExecutionLocation,
    ) -> Result<rsi_execution::ExecutionLease> {
        panic!("offline history opened a connection")
    }
}
async fn index_and_select_observed(
    owner: &ProductHistorySearch,
    workspace: &rsi_workspace_protocol::WorkspaceRecord,
    stop: &CancellationToken,
) {
    use rsi_acp_protocol::observation::{ConversationId, ObservationHead};
    let source = source::Source::observed(
        workspace,
        &ConversationId::new("selected").unwrap(),
        &ObservationHead {
            cwd: "/workspace".into(),
            epoch: 2,
            through: 18,
        },
    )
    .unwrap();
    let batch = owner.batch(&source.identity, 0, stop).await.unwrap();
    assert_eq!(
        (batch.through, batch.horizon, batch.has_more),
        (17, 18, true)
    );
    assert_eq!(
        batch.documents.len(),
        17,
        "128 KiB inline plus 15 full frames and 896 KiB fit exactly"
    );
    let document = &batch.documents[16];
    let (_, mut selected) = source::indexed_selection(
        document.metadata_json.as_bytes(),
        &document.text,
        &source.identity,
    )
    .unwrap();
    assert_eq!(
        owner
            .observed_original(&source.identity, &selected, stop)
            .await
            .unwrap(),
        "record 17"
    );
    assert_eq!(selected.record.content_index, 1);
    let (identity, changed) = source::indexed_selection(
        document.metadata_json.as_bytes(),
        "record 18",
        &source.identity,
    )
    .unwrap();
    let hit = crate::Hit {
        source: identity,
        original: changed,
        preview: "record 18".into(),
    };
    hit.validate().unwrap();
    assert!(owner.read_original(&hit, 0, stop).await.is_err());

    selected.record.kind = ReferenceContentKind::Assistant;
    assert!(
        owner
            .observed_original(&source.identity, &selected, stop)
            .await
            .is_err()
    );
    selected.record.kind = ReferenceContentKind::Human;
    selected.record.content_index = 0;
    assert!(
        owner
            .observed_original(&source.identity, &selected, stop)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn large_catalog_reads_horizons_once_and_indexes_one_batch_with_final_reauthorization() {
    catalog_case(CatalogCase::Pending).await;
}

#[tokio::test]
async fn completed_sources_do_not_consume_the_only_indexing_batch() {
    catalog_case(CatalogCase::CompletePrefix).await;
}

#[tokio::test]
async fn accessible_host_discovers_without_enumerating_the_workspace_registry() {
    catalog_case(CatalogCase::AccessibleHost).await;
}

#[tokio::test]
async fn fresh_discovery_retries_a_repaired_source_in_its_first_pass() {
    catalog_case(CatalogCase::Repaired).await;
}

enum CatalogCase {
    Pending,
    CompletePrefix,
    AccessibleHost,
    Repaired,
}

#[expect(
    clippy::too_many_lines,
    reason = "shared catalog fixture measures scheduling and revocation at public query boundaries"
)]
async fn catalog_case(case: CatalogCase) {
    let complete_prefix = matches!(case, CatalogCase::CompletePrefix | CatalogCase::Repaired);
    let accessible_host = matches!(case, CatalogCase::AccessibleHost);
    let repaired = matches!(case, CatalogCase::Repaired);
    let runtime = rsi_meta::Runtime::default();
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let coordinates = rsi_execution::ExecutionCoordinates::new(
        rsi_execution::ExecutionLocation::Local,
        "/workspace",
    )
    .unwrap();
    let fixture = Arc::new(Fixture {
        workspace: rsi_workspace_protocol::WorkspaceRecord::new(
            rsi_workspace_protocol::WorkspaceId::parse("a".repeat(64)).unwrap(),
            coordinates.clone(),
        ),
        gets: AtomicUsize::new(0),
        observed: if accessible_host {
            external::observations()
        } else {
            vec![]
        },
        head_reads: AtomicUsize::new(0),
        scopes: Arc::new(tokio::sync::Semaphore::new(1)),
        admits: AtomicUsize::new(0),
        revoke_admit_at: AtomicUsize::new(0),
        revoked: CancellationToken::new(),
    });
    let references = Arc::new(rsi_agent_references::References::new(
        store.clone(),
        runtime.execution().clone(),
    ));
    let owner = ProductHistorySearch::open(
        directory.path().join("cache"),
        HistorySources {
            store: store.clone(),
            sessions: fixture.clone(),
            ingress: fixture.clone(),
            external: fixture.clone(),
            workspaces: fixture.clone(),
            references: references.clone(),
            resolver: fixture.clone(),
            protection: None,
        },
        runtime.execution().clone(),
    )
    .await
    .unwrap();
    let stop = CancellationToken::new();
    let mut scopes = Vec::new();
    for n in 0..300 {
        let id = SessionId::new(format!("source-{n}")).unwrap();
        seed_native_history_session(
            &store,
            &coordinates,
            id.clone(),
            "searchable evidence".into(),
        )
        .await;
        scopes.push(Scope {
            workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                &fixture.workspace.coordinates,
            ),
            conversation: ConversationIdentity::Native(id),
        });
    }
    let (entries, limited) = owner
        .cache
        .catalog(QueryScope::AccessibleHost, scopes, stop.clone())
        .await
        .unwrap();
    assert!(!limited);
    assert_eq!(entries.len(), 300);
    let range = if accessible_host {
        QueryScope::AccessibleHost
    } else {
        QueryScope::Workspace {
            workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                &fixture.workspace.coordinates,
            ),
        }
    };
    let authority = HistoryAuthority::Caller(CallOrigin::Local);
    let mut previous_failures = Vec::new();
    if complete_prefix {
        let mut access = source::Admissions::new(&authority);
        let Visibility { sources, .. } = owner
            .visible(&mut access, &range, &[], None, &stop)
            .await
            .unwrap();
        if repaired {
            previous_failures.push(sources.last().unwrap().0.to_string());
        }
        for (source_key, status) in sources.iter().take(299) {
            let source = owner
                .authorize(&mut access, &status.scope, &stop)
                .await
                .unwrap();
            let previous = owner
                .cache
                .coverage(
                    source_key.to_string(),
                    source.identity.clone(),
                    stop.clone(),
                )
                .await
                .unwrap();
            let batch = owner.batch(&source.identity, 0, &stop).await.unwrap();
            owner
                .cache
                .advance(source_key.to_string(), previous, batch, stop.clone())
                .await
                .unwrap();
        }
        fixture.gets.store(0, Ordering::SeqCst);
    }
    let token = "a".repeat(32);
    owner.discovery.lock().unwrap().push_back(Pass {
        token: Some(token.clone()),
        caller: authority.principal(),
        scope: range.clone(),
        cursor: DiscoveryCursor {
            native_done: true,
            external_done: true,
            unavailable: previous_failures,
            ..Default::default()
        },
        store_write_epoch: None,
    });
    if repaired {
        let before = store.history_read_counts();
        let Reply::Progress { progress, .. } = owner
            .execute_query(
                authority.clone(),
                Request::Discover {
                    scope: range.clone(),
                    after: Some(token.clone()),
                },
                &stop,
            )
            .await
            .unwrap()
        else {
            panic!("discovery progress");
        };
        assert_eq!(progress.pending_sources, 0);
        let after = store.history_read_counts();
        assert_eq!(
            (after.1, after.2),
            (before.1, before.2),
            "continuation retains pass failures"
        );
    }
    let before = store.history_read_counts();
    let reply = owner
        .execute_query(
            authority.clone(),
            Request::Discover {
                scope: range.clone(),
                after: if accessible_host || repaired {
                    None
                } else {
                    Some(token)
                },
            },
            &stop,
        )
        .await
        .unwrap();
    let expected = if accessible_host {
        assert_eq!(
            (
                fixture.gets.load(Ordering::Relaxed),
                fixture.head_reads.load(Ordering::Relaxed)
            ),
            (2, 1),
            "one registry lookup per phase and one read of the four current observation heads"
        );
        303 // the fourth observed source moved after listing
    } else {
        300
    };
    assert!(
        matches!(reply, Reply::Progress { progress, .. } if progress.visible_sources == expected && progress.pending_sources == if complete_prefix { 0 } else { 44 })
    );
    let after = store.history_read_counts();
    let indexed = if complete_prefix { 1 } else { 256 };
    assert_eq!(
        (after.0 - before.0, after.1 - before.1, after.2 - before.2),
        (300, 0, indexed),
        "metadata and admitted windows only, without preparing execution"
    );
    if accessible_host {
        index_and_select_observed(&owner, &fixture.workspace, &stop).await;
        // The second read cannot admit a journal worker. Other sources remain visible.
        for count in [300, 303] {
            let reply = owner
                .execute_query(
                    authority.clone(),
                    Request::Progress {
                        scope: range.clone(),
                        after: None,
                    },
                    &stop,
                )
                .await
                .unwrap();
            let Reply::Progress { progress, .. } = reply else {
                panic!("discovery progress")
            };
            assert_eq!(progress.visible_sources, count);
            assert_eq!(progress.metadata_unavailable, count == 300);
            assert_eq!(progress.discovery_complete, count == 303);
        }
    }
    if complete_prefix || accessible_host {
        owner.close().await;
        references.close().await;
        assert!(runtime.shutdown().await.is_clean());
        return;
    }
    assert_eq!(
        fixture.gets.swap(0, Ordering::SeqCst),
        1,
        "workspace lookup is deduplicated across all 300 sources in the same workspace"
    );
    let before = after;
    owner
        .execute_query(
            authority.clone(),
            Request::Progress {
                scope: range.clone(),
                after: None,
            },
            &stop,
        )
        .await
        .unwrap();
    let after = store.history_read_counts();
    assert_eq!(
        (after.0 - before.0, after.1 - before.1, after.2 - before.2),
        (300, 0, 0)
    );
    let busy = fixture.scopes.try_acquire().unwrap();
    let previous = owner
        .discovery
        .lock()
        .unwrap()
        .back()
        .unwrap()
        .token
        .clone()
        .expect("44 pending sources");
    for request in [
        Request::Progress {
            scope: range.clone(),
            after: None,
        },
        Request::Discover {
            scope: range.clone(),
            after: None,
        },
        Request::Discover {
            scope: range.clone(),
            after: Some(previous.clone()),
        },
    ] {
        let result = owner.execute_query(authority.clone(), request, &stop).await;
        assert!(
            matches!(result, Err(ApiError::Capacity)),
            "a busy location cannot look empty"
        );
    }
    drop(busy);
    assert_eq!(
        owner
            .discovery
            .lock()
            .unwrap()
            .back()
            .unwrap()
            .token
            .as_ref(),
        Some(&previous)
    );
    fixture.gets.store(0, Ordering::SeqCst);
    fixture.admits.store(0, Ordering::SeqCst);
    // The page has a single Workspace. Withdraw the grant immediately
    // after admitting it, before its current result can be published.
    fixture.revoke_admit_at.store(1, Ordering::SeqCst);
    assert!(matches!(
        owner
            .execute_query(
                authority,
                Request::Discover {
                    scope: range,
                    after: Some(previous)
                },
                &stop
            )
            .await,
        Err(ApiError::Unauthorized)
    ));
    owner.close().await;
    let closed: Result<()> = owner
        .dispatch(false, CancellationToken::new(), |_, _| async {
            panic!("work was constructed after the history lease closed")
        })
        .await;
    assert_eq!(closed, Err(ApiError::ShuttingDown));
    assert!(owner.tasks.is_empty());
    references.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "End-to-end 1,000-session test exercises fixture seeding, cold batched indexing, warm query, and post-revocation invisibility in one flow."
)]
async fn thousand_sessions_cold_batch_warm_query_resumption_and_post_revocation_invisibility() {
    use futures_util::StreamExt as _;
    use rsi_api_protocol::{ApiContext, ApiHandler, ApiOutput, ApiResponseCapacity, ByteBudget};
    let runtime = rsi_meta::Runtime::default();
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let coordinates = rsi_execution::ExecutionCoordinates::new(
        rsi_execution::ExecutionLocation::Local,
        "/workspace-1k",
    )
    .unwrap();
    let fixture = Arc::new(Fixture {
        workspace: rsi_workspace_protocol::WorkspaceRecord::new(
            rsi_workspace_protocol::WorkspaceId::parse("c".repeat(64)).unwrap(),
            coordinates.clone(),
        ),
        gets: AtomicUsize::new(0),
        observed: vec![],
        head_reads: AtomicUsize::new(0),
        scopes: Arc::new(tokio::sync::Semaphore::new(1)),
        admits: AtomicUsize::new(0),
        revoke_admit_at: AtomicUsize::new(0),
        revoked: CancellationToken::new(),
    });
    let references = Arc::new(rsi_agent_references::References::new(
        store.clone(),
        runtime.execution().clone(),
    ));
    let owner = ProductHistorySearch::open(
        directory.path().join("cache"),
        HistorySources {
            store: store.clone(),
            sessions: fixture.clone(),
            ingress: fixture.clone(),
            external: fixture.clone(),
            workspaces: fixture.clone(),
            references: references.clone(),
            resolver: fixture.clone(),
            protection: None,
        },
        runtime.execution().clone(),
    )
    .await
    .unwrap();
    let stop = CancellationToken::new();
    for n in 0..1000 {
        let text = if n % 100 == 42 {
            format!("needle-token-1k occurrence in session {n:04}")
        } else {
            format!("ordinary conversation text for session {n:04}")
        };
        let id = SessionId::new(format!("session-{n:04}")).unwrap();
        seed_native_history_session(&store, &coordinates, id, text).await;
    }

    let authority = HistoryAuthority::Caller(CallOrigin::Local);
    let range = QueryScope::Workspace {
        workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates),
    };
    let other = rsi_execution::ExecutionCoordinates::new(
        rsi_execution::ExecutionLocation::Local,
        "/other-workspace",
    )
    .unwrap();
    let outside = SessionId::new("zz-outside").unwrap();
    seed_native_history_session(&store, &other, outside.clone(), "needle-token-1k".into()).await;

    // The first step exhausts the metadata slice before the index catches up.
    let mut after: Option<String> = None;
    let mut steps = 0usize;
    loop {
        steps += 1;
        assert!(steps <= 4, "each step can index 256 of these small sources");
        let Reply::Progress { progress, .. } = owner
            .execute_query(
                authority.clone(),
                Request::Discover {
                    scope: range.clone(),
                    after: after.clone(),
                },
                &stop,
            )
            .await
            .unwrap()
        else {
            panic!("expected Progress");
        };
        assert_eq!(progress.visible_sources, (steps * 512).min(1000));
        assert_eq!(progress.discovery_complete, steps >= 2);
        assert_eq!(
            progress.pending_sources,
            progress.visible_sources - (steps * 256).min(1000)
        );
        if progress.pending_sources > 0 || !progress.discovery_complete {
            assert!(
                progress.continuation.is_some(),
                "unfinished index must supply continuation for resumption"
            );
            after = progress.continuation;
        } else {
            assert_eq!(progress.visible_sources, 1000);
            assert_eq!(progress.pending_sources, 0);
            break;
        }
    }
    assert_eq!(steps, 4);
    {
        let cache = owner.native_meta.lock().unwrap();
        assert_eq!(cache.len(), 1000);
        assert!(!cache.contains_key(&outside));
    }

    // 2. Warm FTS5 Query over all 1,000 indexed sessions finds all 10 exact matches.
    fixture.admits.store(0, Ordering::SeqCst);
    let Reply::Matches { matches, next, .. } = owner
        .execute_query(
            authority.clone(),
            Request::Query {
                scope: range.clone(),
                query: "needle-token-1k".into(),
                after: None,
            },
            &stop,
        )
        .await
        .unwrap()
    else {
        panic!("expected Matches");
    };
    assert_eq!(matches.len(), 10);
    assert!(next.is_none());
    assert_eq!(
        fixture.admits.load(Ordering::SeqCst),
        2,
        "one admission for the Workspace and one fresh publication check"
    );

    // A count can reveal an otherwise protected conversation even after the
    // last match, so revalidate the terminal frame as well.
    for before_count in [false, true] {
        let protection = CancellationToken::new();
        let mut publication = crate::stream::Publication::default();
        publication.include_location(&coordinates);
        publication.protect(1, protection.clone());
        let page = Reply::Matches {
            progress: QueryProgress {
                visible_sources: 1,
                ..Default::default()
            },
            matches: matches.clone(),
            next: None,
        };
        let labels = matches
            .iter()
            .filter_map(rsi_history_api::Match::native_session)
            .map(|id| {
                (
                    id.clone(),
                    rsi_history_api::SessionLabel {
                        title: Some("Private".into()),
                        archived: false,
                    },
                )
            })
            .collect();
        let mut frames = crate::stream::frames(page, labels, |frame| {
            publication.check(&authority, fixture.as_ref())?;
            Ok(match frame {
                rsi_history_api::SearchFrame::Matches { matches, labels } => {
                    assert_eq!(labels.len(), matches.len());
                    matches.len()
                }
                _ => 0,
            })
        });
        assert!(matches!(frames.next(), Some(Ok(8))));
        if before_count {
            assert!(matches!(frames.next(), Some(Ok(2))));
        }
        protection.cancel();
        assert!(matches!(frames.next(), Some(Err(ApiError::Unauthorized))));
        assert!(frames.next().is_none());
    }
    let handler = crate::stream::SearchHandler {
        owner: owner.clone(),
        context: runtime.root(),
    };
    let request = rsi_history_api::SearchRequest {
        scope: range.clone(),
        query: "needle-token-1k".into(),
        after: None,
        continuation: None,
    };
    let ApiOutput::Stream(mut stream) = handler
        .invoke(
            ApiContext {
                origin: CallOrigin::Local,
                retiring: CancellationToken::new(),
            },
            ByteBudget::default().encode(&request, 16384).unwrap(),
            ApiResponseCapacity::Subscription {
                budget: ByteBudget::default(),
                maximum: 262_144,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected stream")
    };
    let frame = stream.next().await.unwrap().unwrap();
    let batch: rsi_history_api::SearchFrame =
        serde_json::from_slice(frame.json.as_bytes()).unwrap();
    assert!(
        matches!(batch,rsi_history_api::SearchFrame::Matches{matches,labels} if matches.len()==8 && labels.is_empty())
    );

    fixture.gets.store(0, Ordering::SeqCst);
    let Reply::Progress {
        progress,
        sources,
        next,
    } = owner
        .execute_query(
            authority.clone(),
            Request::Reset {
                scope: QueryScope::Workspace {
                    workspace: WorkspaceKey::from_coordinates(&coordinates),
                },
                after: None,
            },
            &stop,
        )
        .await
        .unwrap()
    else {
        panic!("expected reset page")
    };
    assert_eq!(sources.len(), 64);
    assert!(next.is_some());
    assert!(
        sources
            .iter()
            .all(|source| source.coverage.indexed_through == 0)
    );
    assert_eq!(progress.pending_sources, 64);
    assert_eq!(
        fixture.gets.load(Ordering::SeqCst),
        1,
        "reset resolves its workspace once"
    );

    // Cancel a new catalog pass at the first grant while an earlier
    // search is still streaming. Neither pass may publish another row.
    fixture.admits.store(0, Ordering::SeqCst);
    fixture.revoke_admit_at.store(1, Ordering::SeqCst);
    assert!(matches!(
        owner
            .execute_query(
                authority.clone(),
                Request::Progress {
                    scope: range.clone(),
                    after: None,
                },
                &fixture.revoked,
            )
            .await,
        Err(ApiError::ShuttingDown)
    ));
    assert_eq!(fixture.admits.load(Ordering::SeqCst), 1);
    assert!(matches!(
        stream.next().await,
        Some(Err(ApiError::Unauthorized))
    ));
    assert!(stream.next().await.is_none());
    drop((handler, stream));
    fixture.admits.store(0, Ordering::SeqCst);
    let Reply::Matches {
        matches: revoked_matches,
        progress: revoked_progress,
        ..
    } = owner
        .execute_query(
            authority,
            Request::Query {
                scope: range,
                query: "needle-token-1k".into(),
                after: None,
            },
            &stop,
        )
        .await
        .unwrap()
    else {
        panic!("expected empty Matches after revocation");
    };
    assert_eq!(revoked_matches.len(), 0);
    assert_eq!(revoked_progress.visible_sources, 0);
    assert_eq!(
        fixture.admits.load(Ordering::SeqCst),
        1,
        "one refusal excludes the entire Workspace for this pass"
    );

    owner.close().await;
    references.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

fn history_header(
    coordinates: &rsi_execution::ExecutionCoordinates,
    id: SessionId,
) -> SessionHeader {
    SessionHeader::new(
        id,
        1,
        coordinates.clone(),
        AgentPresetId::new("fixture").unwrap(),
        FrozenAgentSettings::new(
            "fixture",
            "",
            rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}

async fn seed_native_history_session(
    store: &MemoryStore,
    coordinates: &rsi_execution::ExecutionCoordinates,
    id: SessionId,
    text: String,
) {
    let header = history_header(coordinates, id);
    let fact = Arc::new(
        SessionFact::new(
            1,
            1,
            SessionFactBody::TurnAccepted {
                turn_id: TurnId::new("turn").unwrap(),
                text,
                model: None,
                reasoning_effort: None,
                sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                require_approval: false,
            },
        )
        .unwrap(),
    );
    append_history_fixture(
        store,
        AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![fact],
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn discover_query_indexes_and_searches_thousand_sessions_in_one_call() {
    let runtime = rsi_meta::Runtime::default();
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let coordinates = rsi_execution::ExecutionCoordinates::new(
        rsi_execution::ExecutionLocation::Local,
        "/workspace-1k-single-call",
    )
    .unwrap();
    let fixture = Arc::new(Fixture {
        workspace: rsi_workspace_protocol::WorkspaceRecord::new(
            rsi_workspace_protocol::WorkspaceId::parse("d".repeat(64)).unwrap(),
            coordinates.clone(),
        ),
        gets: AtomicUsize::new(0),
        observed: vec![],
        head_reads: AtomicUsize::new(0),
        scopes: Arc::new(tokio::sync::Semaphore::new(1)),
        admits: AtomicUsize::new(0),
        revoke_admit_at: AtomicUsize::new(0),
        revoked: CancellationToken::new(),
    });
    let references = Arc::new(rsi_agent_references::References::new(
        store.clone(),
        runtime.execution().clone(),
    ));
    let owner = ProductHistorySearch::open(
        directory.path().join("cache"),
        HistorySources {
            store: store.clone(),
            sessions: fixture.clone(),
            ingress: fixture.clone(),
            external: fixture.clone(),
            workspaces: fixture.clone(),
            references: references.clone(),
            resolver: fixture.clone(),
            protection: None,
        },
        runtime.execution().clone(),
    )
    .await
    .unwrap();
    let stop = CancellationToken::new();
    for n in 0..1000 {
        let text = if n == 777 {
            "single-call-discover-query-token-777".into()
        } else {
            format!("ordinary conversation text for session {n:04}")
        };
        let id = SessionId::new(format!("dq-{n:04}")).unwrap();
        seed_native_history_session(&store, &coordinates, id, text).await;
    }

    let Reply::Matches {
        progress,
        matches,
        next,
    } = owner
        .execute_query(
            HistoryAuthority::Caller(CallOrigin::Local),
            Request::DiscoverQuery {
                scope: QueryScope::AccessibleHost,
                query: "single-call-discover-query-token-777".into(),
                after: None,
            },
            &stop,
        )
        .await
        .unwrap()
    else {
        panic!("expected Matches from DiscoverQuery");
    };
    assert!(progress.discovery_complete);
    assert_eq!(progress.visible_sources, 1000);
    assert_eq!(progress.pending_sources, 0);
    assert_eq!(matches.len(), 1);
    assert!(next.is_none());

    assert!(progress.continuation.is_none());
    assert!(
        owner
            .discovery
            .lock()
            .unwrap()
            .back()
            .unwrap()
            .token
            .is_none()
    );
    assert_partial_metadata_reuse(&owner, &store, &stop).await;
    assert_long_conversation_search(&owner, &store, &stop).await;
    owner.close().await;
    references.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

async fn assert_partial_metadata_reuse(
    owner: &ProductHistorySearch,
    store: &MemoryStore,
    stop: &CancellationToken,
) {
    // A continued listing can reuse individual horizons before its last page.
    let authority = HistoryAuthority::Caller(CallOrigin::Local);
    let mut pass = Pass {
        caller: authority.principal(),
        scope: QueryScope::AccessibleHost,
        token: None,
        cursor: DiscoveryCursor::default(),
        store_write_epoch: Some(7),
    };
    assert!(pass.metadata_epoch(None).is_none());
    assert!(pass.listing_epoch(Some(7)).is_none());
    {
        let mut metadata = owner.native_meta.lock().unwrap();
        for (session, row) in &mut *metadata {
            let epoch = if session.as_str() == "dq-0042" { 6 } else { 7 };
            Arc::make_mut(row).observed_epoch = Some(epoch);
        }
        assert!(
            metadata
                .remove(&SessionId::new("dq-0777").unwrap())
                .is_some()
        );
    }
    let mut access = source::Admissions::new(&authority);
    let before = store.history_read_counts();
    let visible = owner
        .visible(
            &mut access,
            &pass.scope,
            &[],
            pass.metadata_epoch(Some(7)),
            stop,
        )
        .await
        .unwrap();
    assert_eq!(
        store.history_read_counts(),
        (before.0 + 2, before.1, before.2)
    );
    assert_eq!(visible.progress().visible_sources, 1000);
    assert_eq!(visible.progress().pending_sources, 0);
    drop(access);
    pass.cursor.native_done = true;
    assert_eq!(pass.listing_epoch(Some(7)), Some(7));
    assert!(pass.listing_epoch(Some(8)).is_none());
    for (epoch, expected_reads) in [(7, 0), (8, 1_000), (8, 0)] {
        let before = store.history_read_counts();
        let mut access = source::Admissions::new(&authority);
        let refreshed = owner
            .visible(
                &mut access,
                &pass.scope,
                &[],
                pass.metadata_epoch(Some(epoch)),
                stop,
            )
            .await
            .unwrap();
        assert_eq!(refreshed.progress(), visible.progress());
        assert_eq!(
            store.history_read_counts(),
            (before.0 + expected_reads, before.1, before.2),
        );
    }
    let native = owner.native_meta.lock().unwrap();
    let shared_label = &visible.sources[0].1.label;
    for (_, status) in &visible.sources {
        assert!(Arc::ptr_eq(shared_label, &status.label));
        let (ConversationIdentity::Native(id), ReferenceSource::Native { binding }) =
            (&status.scope.conversation, &status.coverage.source)
        else {
            panic!("native fixture");
        };
        assert_eq!(&binding.session_id, id);
        assert_eq!(binding.header_sha256, native[id].header_sha256);
    }
}

async fn assert_long_conversation_search(
    owner: &ProductHistorySearch,
    store: &MemoryStore,
    stop: &CancellationToken,
) {
    let session_id = SessionId::new("dq-0001").unwrap();
    let mut last = TurnId::new("turn").unwrap();
    let mut facts = Vec::new();
    for n in 1..=260 {
        let seq = 2 * n;
        let end = SessionFactBody::TurnTerminal {
            turn_id: last,
            outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
            result: None,
        };
        facts.push(Arc::new(SessionFact::new(seq, seq, end).unwrap()));
        last = TurnId::new(format!("turn-{n}")).unwrap();
        let start = SessionFactBody::TurnAccepted {
            turn_id: last.clone(),
            text: format!("next-window-{n}"),
            model: None,
            reasoning_effort: None,
            sandbox: rsi_sandbox::SandboxMode::ReadOnly,
            require_approval: false,
        };
        facts.push(Arc::new(SessionFact::new(seq + 1, seq + 1, start).unwrap()));
    }
    append_history_fixture(
        store,
        AppendBatch {
            session_id,
            expected_seq: 1,
            header: None,
            facts,
        },
    )
    .await
    .unwrap();
    let continuation = async || {
        let Reply::Progress { progress, .. } = owner
            .execute_query(
                HistoryAuthority::Caller(CallOrigin::Local),
                Request::Progress {
                    scope: QueryScope::AccessibleHost,
                    after: None,
                },
                stop,
            )
            .await
            .unwrap()
        else {
            panic!("expected progress after append");
        };
        assert_eq!(progress.pending_sources, 1);
        progress.continuation.expect("new work can resume")
    };
    let token = continuation().await;
    assert_eq!(continuation().await, token);
    // A late match in a longer conversation uses spare indexing windows.
    let Reply::Matches {
        progress, matches, ..
    } = owner
        .execute_query(
            HistoryAuthority::Caller(CallOrigin::Local),
            Request::DiscoverQuery {
                scope: QueryScope::AccessibleHost,
                query: "next-window-260".into(),
                after: Some(token),
            },
            stop,
        )
        .await
        .unwrap()
    else {
        panic!("matches")
    };
    assert!(progress.continuation.is_none());
    assert_eq!(progress.pending_sources, 0);
    assert_eq!(matches.len(), 1);
}
