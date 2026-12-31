use super::*;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_storage_testkit::{BackendFactory, MemoryBackend};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct FixtureOwner {
    pub owner: Arc<Navigation>,
    pub storage: Arc<TestDomain>,
}
impl std::ops::Deref for FixtureOwner {
    type Target = Arc<Navigation>;
    fn deref(&self) -> &Self::Target {
        &self.owner
    }
}
impl std::ops::DerefMut for FixtureOwner {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.owner
    }
}

pub(super) struct TestDomain {
    pub domain: Domain,
    pub backend: Arc<MemoryBackend>,
    _runtime: Runtime,
    consumed: AtomicUsize,
}
impl TestDomain {
    pub async fn new(spec: DomainSpec) -> Arc<Self> {
        Self::open(spec, Arc::new(MemoryBackend::default()))
            .await
            .unwrap()
    }
    pub async fn open(
        spec: DomainSpec,
        backend: Arc<MemoryBackend>,
    ) -> std::result::Result<Arc<Self>, rsi_storage::StorageError> {
        let runtime = Runtime::default();
        for (name, factory) in [
            (
                "storage",
                Arc::new(rsi_storage::StorageFactory) as Arc<dyn PluginFactory>,
            ),
            (
                "backend",
                Arc::new(BackendFactory::new(&spec.backend, backend.clone())),
            ),
            ("domains", Arc::new(rsi_storage_domain::DomainFactory)),
        ] {
            let fiber = runtime
                .root()
                .apply(
                    ResolvedFactory::linked(name, "test", UpdateMode::Replayable, factory),
                    ConfigValue::Null,
                )
                .await
                .unwrap();
            assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active);
        }
        let domain = runtime
            .root()
            .lookup_local::<DomainFacilityContract>()
            .unwrap()
            .open(spec, domain_schema().unwrap())
            .await?;
        Ok(Arc::new(Self {
            domain,
            backend,
            _runtime: runtime,
            consumed: AtomicUsize::new(0),
        }))
    }
    pub fn writes(&self) -> usize {
        self.backend.state.writes.load(Ordering::SeqCst)
    }
    pub fn document(&self) -> Option<serde_json::Value> {
        (self.writes() != self.consumed.load(Ordering::SeqCst))
            .then(|| serde_json::to_value(load_document(&self.domain).unwrap()).unwrap())
    }
    pub fn take_document(&self) -> Option<serde_json::Value> {
        let document = self.document();
        self.consumed.store(self.writes(), Ordering::SeqCst);
        document
    }
    pub async fn seed_document(&self, document: &Document) {
        let mut changes = vec![
            self.domain
                .global::<Revision>()
                .unwrap()
                .change(Revision {
                    revision: document.revision,
                })
                .unwrap(),
        ];
        let records = self.domain.table::<StoredMetadata>("metadata").unwrap();
        for (id, row) in &document.records {
            changes.push(records.put_change(id.as_str(), row.clone()).unwrap());
        }
        let orders = self.domain.table::<WorkspaceAccount>("orders").unwrap();
        for (id, order) in &document.workspace_orders {
            changes.push(orders.put_change(id.as_str(), order.clone()).unwrap());
        }
        self.domain.batch(changes).await.unwrap();
        self.backend.state.writes.store(0, Ordering::SeqCst);
        self.consumed.store(0, Ordering::SeqCst);
        self.backend.state.last_write.lock().unwrap().clear();
    }
}

#[tokio::test]
async fn navigation_requires_atomic_batches_before_publication() {
    let backend = Arc::new(MemoryBackend::default());
    backend.state.atomic.store(false, Ordering::SeqCst);
    let mut spec = domain_spec("fixture".into());
    spec.layout = rsi_storage::Layout::PerRecord;
    let fixture = TestDomain::open(spec, backend).await.unwrap();
    assert!(
        matches!(load_document(&fixture.domain), Err(ApiError::Invalid(message)) if message.contains("atomic"))
    );
    assert_eq!(fixture.writes(), 0);
    fixture.domain.close().await;
}

#[tokio::test]
async fn one_metadata_edit_commits_two_records_and_preserves_old_snapshots() {
    let mut owner = owner().await;
    let fixture = TestDomain::new(owner.domain.spec().clone()).await;
    Arc::get_mut(&mut owner).unwrap().domain = fixture.domain.clone();
    let changed = SessionId::new("row-001").unwrap();
    let untouched = SessionId::new("row-002").unwrap();
    let mut document = Document::default();
    for id in [&changed, &untouched] {
        document
            .edit(
                id,
                &SessionMetadata {
                    title: Some(id.to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let workspace = WorkspaceId::from_bytes([7; 32]);
    document
        .edit_order(&workspace, vec![changed.clone(), untouched.clone()])
        .unwrap();
    fixture.seed_document(&document).await;
    owner.state.lock().unwrap().document = Arc::new(load_document(&fixture.domain).unwrap());
    let before = owner.document();
    let old_position = before.account_member(&untouched).unwrap();
    let records = fixture.domain.table::<StoredMetadata>("metadata").unwrap();
    let old_row = records.get(untouched.as_str()).unwrap().unwrap();
    assert!(Arc::ptr_eq(&before.records[&untouched], &old_row));
    fixture
        .backend
        .state
        .pause_write
        .store(true, Ordering::SeqCst);
    let pending = owner
        .replace(
            CallOrigin::Local,
            changed.clone(),
            &before.revision.to_string(),
            SessionMetadata {
                title: Some("updated".into()),
                ..Default::default()
            },
        )
        .unwrap();
    fixture.backend.state.entered.notified().await;
    assert!(Arc::ptr_eq(&owner.document(), &before));
    fixture.backend.state.release.notify_one();
    pending.await.unwrap();
    assert_eq!(
        before.records[&changed].title.as_deref(),
        Some(changed.as_str())
    );
    let updated = owner.document();
    assert_eq!(updated.records[&changed].title.as_deref(), Some("updated"));
    assert!(std::ptr::eq(
        old_position,
        updated.account_member(&untouched).unwrap()
    ));
    assert!(Arc::ptr_eq(
        &before.workspace_orders[&workspace],
        &updated.workspace_orders[&workspace]
    ));
    assert!(Arc::ptr_eq(
        &updated.records[&changed],
        &records.get(changed.as_str()).unwrap().unwrap()
    ));
    let new_row = records.get(untouched.as_str()).unwrap().unwrap();
    assert!(Arc::ptr_eq(&old_row, &new_row));
    assert!(Arc::ptr_eq(&updated.records[&untouched], &new_row));
    {
        let writes = fixture.backend.state.last_write.lock().unwrap();
        assert_eq!(writes.len(), 2);
        assert!(writes.iter().any(|change| change.address.is_global()));
        assert!(
            writes
                .iter()
                .any(|change| change.address.table() == "metadata"
                    && change.address.key() == changed.as_str())
        );
    }
    owner.close().await;
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn navigation_reopens_full_membership_within_the_domain_byte_limit() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("navigation");
    let metadata = SessionMetadata {
        title: Some("\"".repeat(256)),
        ..Default::default()
    };
    for seed in [true, false] {
        let runtime = Runtime::default();
        for (name, factory, config) in [
            (
                "storage",
                Arc::new(rsi_storage::StorageFactory) as Arc<dyn PluginFactory>,
                ConfigValue::Null,
            ),
            (
                "json",
                Arc::new(rsi_storage_json::JsonStorageFactory),
                serde_json::json!({"name":"json","path":path}),
            ),
            (
                "domain",
                Arc::new(rsi_storage_domain::DomainFactory),
                ConfigValue::Null,
            ),
        ] {
            runtime
                .root()
                .apply(
                    ResolvedFactory::linked(name, "test", UpdateMode::Replayable, factory),
                    config,
                )
                .await
                .unwrap();
        }
        let domain = runtime
            .root()
            .lookup_local::<DomainFacilityContract>()
            .unwrap()
            .open(domain_spec("json".into()), domain_schema().unwrap())
            .await
            .unwrap();
        if seed {
            let records = domain.table::<StoredMetadata>("metadata").unwrap();
            let orders = domain.table::<WorkspaceAccount>("orders").unwrap();
            let mut changes = vec![
                domain
                    .global::<Revision>()
                    .unwrap()
                    .change(Revision { revision: 8192 })
                    .unwrap(),
            ];
            for group in 0..64 {
                let mut members = Vec::with_capacity(128);
                for n in 0..128 {
                    let id = SessionId::new(format!("{:0231}", group * 128 + n)).unwrap();
                    changes.push(
                        records
                            .put_change(id.as_str(), stored(metadata.clone()))
                            .unwrap(),
                    );
                    members.push(id);
                }
                changes.push(
                    orders
                        .put_change(
                            &format!("{group:064}"),
                            Arc::new(WorkspaceAccount {
                                updated_at_ms: 1,
                                members,
                            }),
                        )
                        .unwrap(),
                );
            }
            domain.batch(changes).await.unwrap();
        } else {
            let reopened = load_document(&domain).unwrap();
            assert_eq!(reopened.records.len(), 8192);
            assert_eq!(reopened.workspace_orders.len(), 64);
            assert_eq!(reopened.counts.order_members, 8192);
            for (workspace, account) in &reopened.workspace_orders {
                for (rank, session) in account.members.iter().enumerate() {
                    let (identity, position) = reopened.account_member(session).unwrap();
                    assert!(std::ptr::eq(identity.as_str(), workspace.as_str()));
                    assert_eq!(
                        *position,
                        std::cmp::Reverse(account.members.len() - rank - 1)
                    );
                }
            }
            assert!(
                reopened
                    .project_metadata(&SessionId::new("extra").unwrap(), &metadata)
                    .is_err()
            );
        }
        domain.close().await;
    }
}
