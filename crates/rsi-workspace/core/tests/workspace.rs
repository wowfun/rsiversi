#[path = "../../../../fixtures/rsi/workspace-access/resolver.rs"]
mod access;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_storage::StorageFactory;
use rsi_storage_domain::DomainFactory;
#[cfg(any(unix, windows))]
use rsi_storage_json::JsonStorageFactory;
use rsi_workspace::WorkspaceFactory;
use rsi_workspace_protocol::{WorkspaceRegistryContract, WorkspaceStatus};
use serde_json::{Value, json};
use std::fs;
use std::sync::Arc;

fn linked(id: &str, factory: Arc<dyn rsi_meta::PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(id, "test", UpdateMode::Replayable, factory)
}

async fn storage_runtime(path: &std::path::Path) -> Runtime {
    let runtime = Runtime::default();
    provide_access(&runtime).await;
    for (id, factory, config) in [
        (
            "storage",
            Arc::new(StorageFactory) as Arc<dyn rsi_meta::PluginFactory>,
            Value::Null,
        ),
        (
            "sqlite",
            Arc::new(rsi_storage_sqlite::SqliteStorageFactory),
            json!({"name":"sqlite","path":path}),
        ),
        ("domains", Arc::new(DomainFactory), Value::Null),
    ] {
        let fiber = runtime
            .root()
            .apply(linked(id, factory), config)
            .await
            .unwrap();
        assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active, "{id}");
    }
    runtime
}

async fn workspace_runtime(state: &std::path::Path) -> Runtime {
    let runtime = storage_runtime(&state.join("store.sqlite3")).await;
    runtime
        .root()
        .apply(
            linked("workspaces", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"sqlite"}),
        )
        .await
        .unwrap();
    runtime
}

#[tokio::test]
async fn local_folder_check_preserves_unavailable_positions_in_a_full_batch() {
    use rsi_workspace_protocol::MAXIMUM_WORKSPACE_FOLDERS;

    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = workspace_runtime(&state).await;
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let record = registry.get_or_create(temp.path()).await.unwrap();
    let original = record.coordinates.path();
    let mut folders = vec![original.to_owned(); MAXIMUM_WORKSPACE_FOLDERS];
    let file = temp.path().join("file");
    fs::write(&file, b"regular file").unwrap();
    folders[1] = file.to_str().unwrap().to_owned();
    folders[4] = String::from(".");
    folders[10] = temp.path().join("missing").to_str().unwrap().to_owned();
    let mut expected = vec![WorkspaceStatus::Ok; MAXIMUM_WORKSPACE_FOLDERS];
    for slot in [1, 4, 10] {
        expected[slot] = WorkspaceStatus::MissingDirectory;
    }
    assert_eq!(
        registry
            .check_folders(&record.id, folders)
            .await
            .unwrap()
            .statuses,
        expected
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn workspace_edits_publish_atomic_folder_membership_and_permit_duplicate_titles() {
    use rsi_api_protocol::CallOrigin;
    use rsi_workspace_protocol::{WorkspaceError, WorkspaceIngressContract, WorkspaceName};
    let temp = tempfile::tempdir().unwrap();
    let root = rsi_workspace_protocol::canonical_native_path(temp.path().canonicalize().unwrap());
    let state = root.join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = workspace_runtime(&state).await;
    let ingress = runtime
        .root()
        .lookup_local::<WorkspaceIngressContract>()
        .unwrap();
    let registry = ingress.scoped(CallOrigin::Local);
    let mut rows = Vec::new();
    for folder in ["first", "second"] {
        let path = root.join(folder);
        fs::create_dir(&path).unwrap();
        rows.push(registry.get_or_create(&path).await.unwrap());
    }
    let name = |value: &str| WorkspaceName::parse(value).unwrap();
    let first = &rows[0].id;
    let second = &rows[1].id;
    let mut changes = ingress.directory_changes().unwrap();
    assert_eq!(
        registry
            .update(first, Some(name("first")), None, Vec::new())
            .await
            .unwrap(),
        rows[0]
    );
    assert!(!changes.has_changed().unwrap());
    let (a, b) = tokio::join!(
        registry.update(first, Some(name("Shared")), None, Vec::new()),
        registry.update(second, Some(name("Shared")), None, Vec::new()),
    );
    let a = a.unwrap();
    assert_eq!(a.display_title(), b.unwrap().display_title());
    assert_eq!(a.environment_revision, 1);
    assert_eq!(*changes.borrow_and_update(), 4);
    let main = root.join("new");
    fs::create_dir(&main).unwrap();
    let path = main.to_str().unwrap().to_owned();
    let previous = rows[0].coordinates.path().to_owned();
    let missing = root.join("missing").to_str().unwrap().to_owned();
    assert_eq!(
        registry
            .check_folders(first, vec![previous.clone(), missing.clone()])
            .await
            .unwrap()
            .statuses,
        [WorkspaceStatus::Ok, WorkspaceStatus::MissingDirectory]
    );
    for invalid in [
        vec![],
        vec![previous.clone(), missing],
        vec![previous.clone(), format!("{previous}/.")],
        vec![rows[1].coordinates.path().to_owned()],
        vec![previous.clone(); 17],
    ] {
        assert!(matches!(
            registry
                .update(first, Some(name("discarded")), Some(invalid), Vec::new())
                .await,
            Err(WorkspaceError::InvalidInput(_))
        ));
    }
    assert_eq!(registry.get(first).await.unwrap(), a);
    assert!(!changes.has_changed().unwrap());
    let folders = vec![path.clone(), previous.clone()];
    let updated = registry
        .update(
            first,
            Some(name("Moved")),
            Some(folders.clone()),
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(updated.id, *first);
    assert_eq!(updated.folders().collect::<Vec<_>>(), folders);
    assert_eq!(updated.environment_revision, 2);
    assert_eq!(*changes.borrow_and_update(), 5);
    assert_eq!(
        registry
            .update(first, None, Some(folders), Vec::new())
            .await
            .unwrap(),
        updated
    );
    assert!(!changes.has_changed().unwrap());
    let old_key = rsi_workspace_protocol::WorkspaceKey::from_coordinates(&rows[0].coordinates);
    assert_eq!(a.display_title(), "Shared");
    assert_eq!(a.coordinates.path(), previous);
    assert_moved(registry.as_ref(), &old_key, &updated, &main).await;
    drop(ingress);
    drop(registry);
    assert!(runtime.shutdown().await.is_clean());
    let runtime = workspace_runtime(&state).await;
    let reopened = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert_moved(reopened.as_ref(), &old_key, &updated, &main).await;
    assert!(runtime.shutdown().await.is_clean());
}

async fn assert_moved(
    registry: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    old_key: &rsi_workspace_protocol::WorkspaceKey,
    updated: &rsi_workspace_protocol::WorkspaceRecord,
    main: &std::path::Path,
) {
    let key = rsi_workspace_protocol::WorkspaceKey::from_coordinates(&updated.coordinates);
    assert!(registry.find(old_key).await.unwrap().is_none());
    assert_eq!(registry.find(&key).await.unwrap().as_ref(), Some(updated));
    assert_eq!(registry.get(&updated.id).await.unwrap(), *updated);
    assert_eq!(registry.list(None, 1).await.unwrap().records[0], *updated);
    assert_eq!(registry.get_or_create(main).await.unwrap(), *updated);
}

#[tokio::test]
async fn registration_removal_can_retry_cleanup_after_the_registry_commit() {
    use rsi_workspace_protocol::{
        WorkspaceError, WorkspaceId, WorkspaceRegistrationCleanup,
        WorkspaceRegistrationCleanupContract,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug, Default)]
    struct Cleanup(AtomicUsize);
    #[async_trait::async_trait]
    impl WorkspaceRegistrationCleanup for Cleanup {
        async fn forget(&self, _: &WorkspaceId) -> rsi_api_protocol::Result<()> {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Err(rsi_api_protocol::ApiError::Unavailable),
                2 => panic!("lost task after deleting the registration"),
                _ => Ok(()),
            }
        }
    }
    #[derive(Debug)]
    struct CleanupFactory(Arc<Cleanup>);
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for CleanupFactory {
        fn prepare(
            &self,
            _: &rsi_meta::ConfigValue,
        ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            Ok(rsi_meta::PreparedActivation::new(Value::Null))
        }
        async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            plan.provide_local::<WorkspaceRegistrationCleanupContract>(self.0.clone())
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let state =
        rsi_workspace_protocol::canonical_native_path(directory.path().canonicalize().unwrap())
            .join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = storage_runtime(&state.join("store.sqlite3")).await;
    runtime
        .root()
        .apply(
            linked("workspaces", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"sqlite"}),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let cleanup = Arc::new(Cleanup::default());
    let provider = runtime
        .root()
        .apply(
            linked("cleanup", Arc::new(CleanupFactory(cleanup.clone()))),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(provider.snapshot().state, rsi_meta::FiberState::Active);
    let row = registry.get_or_create(directory.path()).await.unwrap();
    assert!(matches!(
        registry.delete_registration(&row.id).await,
        Err(WorkspaceError::Api(rsi_api_protocol::ApiError::Unavailable))
    ));
    assert!(matches!(
        registry.get(&row.id).await,
        Err(WorkspaceError::Unknown(_))
    ));
    assert!(!registry.delete_registration(&row.id).await.unwrap());
    let another = registry.get_or_create(directory.path()).await.unwrap();
    assert_eq!(
        registry.delete_registration(&another.id).await,
        Err(WorkspaceError::Api(
            rsi_api_protocol::ApiError::OutcomeUnknown
        ))
    );
    assert!(!registry.delete_registration(&another.id).await.unwrap());
    assert_eq!(cleanup.0.load(Ordering::SeqCst), 4);
    assert!(directory.path().is_dir());
    assert!(runtime.shutdown().await.is_clean());
}

async fn assert_membership(
    registry: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    expected: &[rsi_workspace_protocol::WorkspaceRecord],
) {
    let seed = registry.order_seed().await.unwrap();
    seed.validate().unwrap();
    let rsi_workspace_protocol::WorkspaceOrderSeed::Available { records } = seed else {
        panic!("membership fits")
    };
    assert_eq!(
        records
            .iter()
            .map(|record| &record.id)
            .collect::<std::collections::BTreeSet<_>>(),
        expected.iter().map(|record| &record.id).collect()
    );
}

#[tokio::test]
async fn cursor_survives_deletion_of_highest_orders_and_registry_restart() {
    let temporary = tempfile::tempdir().unwrap();
    for name in ["first", "second", "third", "after_restart", "after_empty"] {
        fs::create_dir(temporary.path().join(name)).unwrap();
    }
    let state =
        rsi_workspace_protocol::canonical_native_path(temporary.path().canonicalize().unwrap())
            .join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = storage_runtime(&state.join("registry.sqlite3")).await;
    let config = json!({"backend":"sqlite"});
    let mut fiber = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            config.clone(),
        )
        .await
        .unwrap();
    let mut registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let first = registry
        .get_or_create(&temporary.path().join("first"))
        .await
        .unwrap();
    let second = registry
        .get_or_create(&temporary.path().join("second"))
        .await
        .unwrap();
    let third = registry
        .get_or_create(&temporary.path().join("third"))
        .await
        .unwrap();
    assert_membership(
        registry.as_ref(),
        &[first.clone(), second.clone(), third.clone()],
    )
    .await;
    let cursor = registry.list(None, 2).await.unwrap().next.unwrap();
    let ingress = runtime
        .root()
        .lookup_local::<rsi_workspace_protocol::WorkspaceIngressContract>()
        .unwrap();
    let changes = ingress.directory_changes().unwrap();
    assert_eq!(*changes.borrow(), 3);
    assert!(registry.delete_registration(&second.id).await.unwrap());
    assert!(registry.delete_registration(&third.id).await.unwrap());
    assert_eq!(*changes.borrow(), 5);
    drop(ingress);
    drop(registry);
    assert!(fiber.dispose().await.is_clean());
    fiber = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            config.clone(),
        )
        .await
        .unwrap();
    registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let after_restart = registry
        .get_or_create(&temporary.path().join("after_restart"))
        .await
        .unwrap();
    assert_eq!(
        registry.list(Some(cursor), 2).await.unwrap().records,
        vec![after_restart.clone()]
    );
    assert!(registry.delete_registration(&first.id).await.unwrap());
    assert!(
        registry
            .delete_registration(&after_restart.id)
            .await
            .unwrap()
    );
    drop(registry);
    assert!(fiber.dispose().await.is_clean());
    runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            config,
        )
        .await
        .unwrap();
    registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let after_empty = registry
        .get_or_create(&temporary.path().join("after_empty"))
        .await
        .unwrap();
    assert_eq!(
        registry.list(Some(cursor), 2).await.unwrap().records,
        vec![after_empty]
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one durable ordering lifecycle with two cold restarts"
)]
async fn display_order_survives_restart_without_changing_creation_cursors() {
    let temporary = tempfile::tempdir().unwrap();
    let state =
        rsi_workspace_protocol::canonical_native_path(temporary.path().canonicalize().unwrap())
            .join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = storage_runtime(&state.join("registry.sqlite3")).await;
    let config = json!({"backend":"sqlite"});
    let fiber = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            config.clone(),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let mut ids = Vec::new();
    for name in ["first", "second", "third"] {
        let path = temporary.path().join(name);
        fs::create_dir(&path).unwrap();
        ids.push(registry.get_or_create(&path).await.unwrap().id);
    }
    let [first, second, third] = ids.as_slice() else {
        unreachable!()
    };
    let cursor = registry.list(None, 1).await.unwrap().next.unwrap();
    assert_eq!(
        registry.display_order().await.unwrap().ids,
        vec![third.clone(), second.clone(), first.clone()]
    );
    assert_eq!(
        registry
            .insert_before(first, Some(second))
            .await
            .unwrap()
            .ids,
        vec![third.clone(), first.clone(), second.clone()]
    );
    assert_eq!(registry.insert_before(third, None).await.unwrap().ids, ids);
    assert_eq!(
        registry
            .list(Some(cursor), 2)
            .await
            .unwrap()
            .records
            .iter()
            .map(|r| &r.id)
            .collect::<Vec<_>>(),
        vec![second, third]
    );
    let ingress = runtime
        .root()
        .lookup_local::<rsi_workspace_protocol::WorkspaceIngressContract>()
        .unwrap();
    let changes = ingress.directory_changes().unwrap();
    let revision = *changes.borrow();
    for (id, before) in [(first, Some(second)), (second, Some(second)), (third, None)] {
        assert_eq!(registry.insert_before(id, before).await.unwrap().ids, ids);
    }
    let missing = rsi_workspace_protocol::WorkspaceId::parse("0".repeat(64)).unwrap();
    for (id, before) in [
        (&missing, None),
        (&missing, Some(&missing)),
        (first, Some(&missing)),
    ] {
        assert_eq!(
            registry.insert_before(id, before).await,
            Err(rsi_workspace_protocol::WorkspaceError::Unknown(
                missing.clone()
            ))
        );
    }
    assert_eq!(*changes.borrow(), revision);
    drop(ingress);
    drop(registry);
    assert!(fiber.dispose().await.is_clean());
    let fiber = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            config.clone(),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert_eq!(registry.display_order().await.unwrap().ids, ids);
    // Re-registering the same coordinates allocates a new position and must
    // not revive the deleted registration's manual position.
    assert!(registry.delete_registration(second).await.unwrap());
    let replacement = registry
        .get_or_create(&temporary.path().join("second"))
        .await
        .unwrap();
    assert_ne!(replacement.id, *second);
    assert!(matches!(
        registry.get(second).await,
        Err(rsi_workspace_protocol::WorkspaceError::Unknown(_))
    ));
    assert!(!registry.delete_registration(second).await.unwrap());
    assert_eq!(
        registry
            .find(&rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                &replacement.coordinates
            ))
            .await
            .unwrap(),
        Some(replacement.clone())
    );
    assert_eq!(
        registry.display_order().await.unwrap().ids,
        vec![replacement.id.clone(), first.clone(), third.clone()]
    );
    assert_eq!(
        registry
            .list(Some(cursor), 2)
            .await
            .unwrap()
            .records
            .iter()
            .map(|r| &r.id)
            .collect::<Vec<_>>(),
        vec![third, &replacement.id]
    );
    drop(registry);
    assert!(fiber.dispose().await.is_clean());
    runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            config,
        )
        .await
        .unwrap();
    assert_eq!(
        runtime
            .root()
            .lookup_local::<WorkspaceRegistryContract>()
            .unwrap()
            .display_order()
            .await
            .unwrap()
            .ids,
        vec![replacement.id.clone(), first.clone(), third.clone()]
    );
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One cold registry lifecycle proves canonicalization and non-destructive deletion.
async fn registration_is_canonical_durable_and_delete_never_touches_files() {
    let temporary = tempfile::tempdir().unwrap();
    let workspace_path = temporary.path().join("work");
    let second_workspace_path = temporary.path().join("work-two");
    fs::create_dir(&workspace_path).unwrap();
    fs::create_dir(&second_workspace_path).unwrap();
    let user_file = workspace_path.join("keep.txt");
    fs::write(&user_file, b"keep").unwrap();
    let state =
        rsi_workspace_protocol::canonical_native_path(temporary.path().canonicalize().unwrap())
            .join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = Runtime::default();
    provide_access(&runtime).await;
    let hub = runtime
        .root()
        .apply(linked("storage", Arc::new(StorageFactory)), Value::Null)
        .await
        .unwrap();
    let backend = runtime
        .root()
        .apply(
            linked(
                "storage-sqlite",
                Arc::new(rsi_storage_sqlite::SqliteStorageFactory),
            ),
            json!({"name":"sqlite","path":state.join("domains.sqlite3")}),
        )
        .await
        .unwrap();
    let domains = runtime
        .root()
        .apply(linked("domains", Arc::new(DomainFactory)), Value::Null)
        .await
        .unwrap();
    let workspace_config = json!({"backend":"sqlite"});
    let workspace = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            workspace_config.clone(),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let first = registry.get_or_create(&workspace_path).await.unwrap();
    let second = registry
        .get_or_create(&workspace_path.join("."))
        .await
        .unwrap();
    assert_eq!(first, second);
    let third = registry
        .get_or_create(&second_workspace_path)
        .await
        .unwrap();
    assert_eq!(registry.get(&first.id).await.unwrap(), first);
    let cursor = assert_bounded_pages(registry.as_ref(), &first, &third).await;
    assert_eq!(
        registry.status(&first.id).await.unwrap(),
        WorkspaceStatus::Ok
    );
    drop(registry);
    assert!(workspace.dispose().await.is_clean());
    let workspace = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            workspace_config,
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert_eq!(
        registry.list(None, 256).await.unwrap().records,
        vec![first.clone(), third.clone()]
    );
    assert!(registry.delete_registration(&first.id).await.unwrap());
    assert_eq!(
        registry.list(Some(cursor), 1).await.unwrap().records,
        vec![third.clone()]
    );
    fs::remove_dir(&second_workspace_path).unwrap();
    assert_eq!(registry.get(&third.id).await.unwrap(), third);
    assert_eq!(
        registry.status(&third.id).await.unwrap(),
        WorkspaceStatus::MissingDirectory
    );
    #[cfg(unix)]
    assert_replaced_directory_is_missing(
        registry.as_ref(),
        &third,
        &workspace_path,
        &second_workspace_path,
    )
    .await;
    assert!(user_file.is_file());
    assert!(workspace_path.is_dir());
    assert_eq!(registry.list(None, 256).await.unwrap().records, vec![third]);

    drop(registry);
    assert!(workspace.dispose().await.is_clean());
    assert!(domains.dispose().await.is_clean());
    assert!(backend.dispose().await.is_clean());
    assert!(hub.dispose().await.is_clean());
}

#[cfg(unix)]
async fn assert_replaced_directory_is_missing(
    registry: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    record: &rsi_workspace_protocol::WorkspaceRecord,
    target: &std::path::Path,
    path: &std::path::Path,
) {
    std::os::unix::fs::symlink(target, path).unwrap();
    assert_eq!(
        registry.status(&record.id).await.unwrap(),
        WorkspaceStatus::MissingDirectory
    );
    fs::remove_file(path).unwrap();
}

async fn assert_bounded_pages(
    registry: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    first: &rsi_workspace_protocol::WorkspaceRecord,
    second: &rsi_workspace_protocol::WorkspaceRecord,
) -> rsi_workspace_protocol::WorkspaceCursor {
    assert!(
        matches!(registry.get_or_create(std::path::Path::new(".")).await,
        Err(rsi_workspace_protocol::WorkspaceError::InvalidInput(error)) if error.contains("absolute"))
    );
    first.validate().unwrap();
    let mut misbound = first.clone();
    misbound.created_at_ms = Some(u64::MAX);
    assert!(matches!(
        misbound.validate(),
        Err(rsi_workspace_protocol::WorkspaceError::Corrupt(_))
    ));
    let page = registry.list(None, 1).await.unwrap();
    assert_eq!(page.records, vec![first.clone()]);
    let cursor = page.next.expect("second registration remains");
    let next = registry.list(Some(cursor), 1).await.unwrap();
    assert_eq!(next.records, vec![second.clone()]);
    assert!(next.next.is_none());
    assert!(registry.list(None, 0).await.is_err());
    assert!(registry.list(None, 257).await.is_err());
    assert_eq!(
        registry.list(None, 256).await.unwrap().records,
        vec![first.clone(), second.clone()]
    );
    cursor
}

#[derive(Debug)]
struct FaultDomain {
    spec: rsi_storage_domain::DomainSpec,
    values: tokio::sync::Mutex<std::collections::BTreeMap<String, Value>>,
    fail_registration: std::sync::atomic::AtomicBool,
    pause: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    failure: std::sync::Mutex<Option<rsi_storage::StorageError>>,
}
impl FaultDomain {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            spec: rsi_storage_domain::DomainSpec {
                id: "rsi.workspace".into(),
                backend: "test".into(),
                version: rsi_workspace::WORKSPACE_STORAGE_VERSION,
                maximum_records: 16_385,
                maximum_bytes: 128 * 1024 * 1024,
                ..rsi_storage_domain::DomainSpec::default()
            },
            values: tokio::sync::Mutex::default(),
            fail_registration: std::sync::atomic::AtomicBool::default(),
            failure: std::sync::Mutex::default(),
            pause: std::sync::atomic::AtomicBool::default(),
            entered: tokio::sync::Notify::default(),
            resume: tokio::sync::Notify::default(),
        })
    }
    fn ensure_available(&self) -> Result<(), rsi_storage::StorageError> {
        self.failure.lock().unwrap().clone().map_or(Ok(()), Err)
    }
}
#[derive(Debug)]
struct FaultBackend(Arc<FaultDomain>);
#[derive(Debug)]
struct FaultUnit(Arc<FaultDomain>, rsi_storage::UnitDescriptor);
#[async_trait::async_trait]
impl rsi_storage::KvBackend for FaultBackend {
    fn ensure_available(&self) -> Result<(), rsi_storage::StorageError> {
        self.0.ensure_available()
    }
    fn capabilities(&self, _: rsi_storage::Layout) -> rsi_storage::Capabilities {
        rsi_storage::Capabilities {
            atomic_batch: true,
            backup_record: false,
        }
    }
    async fn open(
        &self,
        descriptor: rsi_storage::UnitDescriptor,
    ) -> Result<rsi_storage::OpenedUnit, rsi_storage::StorageError> {
        self.ensure_available()?;
        descriptor.admit_version(self.0.spec.version)?;
        let records = self
            .0
            .values
            .lock()
            .await
            .iter()
            .map(|(key, value)| {
                (
                    if key == "allocation" {
                        rsi_storage::Address::global()
                    } else {
                        rsi_storage::Address::record("records", key).unwrap()
                    },
                    rsi_storage::EncodedValue::encode(value).unwrap(),
                )
            })
            .collect();
        Ok(rsi_storage::OpenedUnit {
            snapshot: rsi_storage::UnitSnapshot {
                version: Some(self.0.spec.version),
                records: Arc::new(records),
                recoveries: vec![],
            },
            unit: Arc::new(FaultUnit(self.0.clone(), descriptor)),
        })
    }
}
#[async_trait::async_trait]
impl rsi_storage::KvUnit for FaultUnit {
    fn descriptor(&self) -> &rsi_storage::UnitDescriptor {
        &self.1
    }
    fn ensure_available(&self) -> Result<(), rsi_storage::StorageError> {
        self.0.ensure_available()
    }
    async fn write(
        &self,
        changes: Vec<rsi_storage::Mutation>,
    ) -> Result<(), rsi_storage::StorageError> {
        self.ensure_available()?;
        if changes
            .iter()
            .any(|change| change.value.is_some() && !change.address.is_global())
            && self
                .0
                .fail_registration
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(rsi_storage::StorageError::Io(
                "injected registration failure".into(),
            ));
        }
        self.0.pause_commit().await;
        let mut values = self.0.values.lock().await;
        let mut staged = values.clone();
        for change in changes {
            let key = if change.address.is_global() {
                "allocation"
            } else {
                change.address.key()
            };
            if let Some(value) = change.value {
                staged.insert(key.into(), value.decode()?);
            } else if staged.remove(key).is_none() {
                return Err(rsi_storage::StorageError::Corrupt(
                    "registered Workspace is absent from its durable backend".into(),
                ));
            }
        }
        *values = staged;
        Ok(())
    }
}
async fn install_fault_storage(runtime: &Runtime, domain: Arc<FaultDomain>) {
    for (name, factory) in [
        (
            "storage",
            Arc::new(StorageFactory) as Arc<dyn rsi_meta::PluginFactory>,
        ),
        (
            "backend",
            Arc::new(rsi_storage_testkit::BackendFactory::new(
                "test",
                Arc::new(FaultBackend(domain)),
            )),
        ),
        ("domains", Arc::new(DomainFactory)),
    ] {
        let fiber = runtime
            .root()
            .apply(linked(name, factory), Value::Null)
            .await
            .unwrap();
        assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active);
    }
}
struct FirstUse<'a> {
    path: &'a std::path::Path,
    checks: std::sync::atomic::AtomicUsize,
    session_on: usize,
}

impl<'a> FirstUse<'a> {
    fn new(path: &'a std::path::Path) -> Self {
        Self {
            path,
            checks: std::sync::atomic::AtomicUsize::default(),
            session_on: 0,
        }
    }
}

#[async_trait::async_trait]
impl rsi_workspace_protocol::DefaultWorkspacePolicy for FirstUse<'_> {
    async fn has_sessions(&self) -> rsi_workspace_protocol::Result<bool> {
        Ok(self
            .checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
            == self.session_on)
    }
    async fn create_directory(&self) -> rsi_workspace_protocol::Result<Option<std::path::PathBuf>> {
        Ok((!self.has_sessions().await?).then(|| self.path.to_owned()))
    }
}

#[tokio::test]
async fn first_use_follows_session_checks_and_survives_deletion_across_restart() {
    use rsi_api_protocol::{ApiError, CallOrigin};
    use rsi_workspace_protocol::{WorkspaceError, WorkspaceIngressContract};
    use std::sync::atomic::Ordering;
    let temp = tempfile::tempdir().unwrap();
    let runtime = Runtime::default();
    provide_access(&runtime).await;
    let domain = FaultDomain::new();
    install_fault_storage(&runtime, domain.clone()).await;
    let start = || async {
        runtime
            .root()
            .apply(
                linked("workspace", Arc::new(WorkspaceFactory::default())),
                json!({"backend":"test"}),
            )
            .await
            .unwrap()
    };
    let fiber = start().await;
    let ingress = runtime
        .root()
        .lookup_local::<WorkspaceIngressContract>()
        .unwrap();
    let registry = ingress.scoped(CallOrigin::Local);
    for session_on in [1, 2] {
        let policy = FirstUse {
            session_on,
            ..FirstUse::new(temp.path())
        };
        assert!(
            ingress
                .initialize_default(CallOrigin::Local, &policy)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(policy.checks.load(Ordering::SeqCst), session_on);
    }
    let policy = FirstUse::new(temp.path());
    let initialize = || ingress.initialize_default(CallOrigin::Local, &policy);
    domain.fail_registration.store(true, Ordering::SeqCst);
    assert_eq!(
        initialize().await,
        Err(WorkspaceError::Api(ApiError::Unavailable))
    );
    assert!(domain.values.lock().await.is_empty());
    assert!(registry.list(None, 1).await.unwrap().records.is_empty());
    let one = initialize().await.unwrap().unwrap();
    assert_eq!(
        domain.values.lock().await["allocation"],
        json!({"high_water":2,"default_order":2,"display_order":[2]})
    );
    let other_path = temp.path().join("manual");
    fs::create_dir(&other_path).unwrap();
    let other = registry.get_or_create(&other_path).await.unwrap();
    registry
        .insert_before(&one.id, Some(&other.id))
        .await
        .unwrap();
    registry.delete_registration(&other.id).await.unwrap();
    assert!(fiber.dispose().await.is_clean());
    let reopened = start().await;
    let ingress = runtime
        .root()
        .lookup_local::<WorkspaceIngressContract>()
        .unwrap();
    let registry = ingress.scoped(CallOrigin::Local);
    let seen = policy.checks.load(Ordering::SeqCst);
    assert_eq!(
        ingress
            .initialize_default(CallOrigin::Local, &policy)
            .await
            .unwrap()
            .as_ref(),
        Some(&one)
    );
    assert!(registry.delete_registration(&one.id).await.unwrap());
    assert!(reopened.dispose().await.is_clean());

    let last = start().await;
    let ingress = runtime
        .root()
        .lookup_local::<WorkspaceIngressContract>()
        .unwrap();
    let registry = ingress.scoped(CallOrigin::Local);
    let initialize = || ingress.initialize_default(CallOrigin::Local, &policy);
    assert_eq!(initialize().await.unwrap(), None);
    let manual = registry.get_or_create(temp.path()).await.unwrap();
    assert_ne!(manual.id, one.id);
    assert_eq!(initialize().await.unwrap(), None);
    assert_eq!(policy.checks.load(Ordering::SeqCst), seen);
    assert!(last.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fault-injected registration and recovery lifecycle"
)]
async fn registration_is_atomic_and_invalid_allocation_is_rejected() {
    let temporary = tempfile::tempdir().unwrap();
    for name in ["failed", "kept"] {
        fs::create_dir(temporary.path().join(name)).unwrap();
    }
    let runtime = Runtime::default();
    provide_access(&runtime).await;
    let domain = FaultDomain::new();
    domain
        .fail_registration
        .store(true, std::sync::atomic::Ordering::SeqCst);
    install_fault_storage(&runtime, domain.clone()).await;
    let fiber = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"test"}),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert!(matches!(
        registry
            .get_or_create(&temporary.path().join("failed"))
            .await,
        Err(rsi_workspace_protocol::WorkspaceError::Api(
            rsi_api_protocol::ApiError::Unavailable
        ))
    ));
    let empty = registry.list(None, 256).await.unwrap();
    assert!(empty.records.is_empty());
    assert_eq!(
        empty.records.capacity(),
        0,
        "no full page reserved for an empty registry"
    );
    assert!(domain.values.lock().await.is_empty());
    let original = registry
        .get_or_create(&temporary.path().join("kept"))
        .await
        .unwrap();
    assert!(original.created_at_ms.is_some());
    assert!(original.renamed_at_ms.is_none());
    assert_eq!(
        domain.values.lock().await["allocation"]["display_order"],
        json!([2])
    );
    let ingress = runtime
        .root()
        .lookup_local::<rsi_workspace_protocol::WorkspaceIngressContract>()
        .unwrap();
    let changes = ingress.directory_changes().unwrap();
    assert_eq!(*changes.borrow(), 1);
    let kept = registry
        .update(
            &original.id,
            Some(rsi_workspace_protocol::WorkspaceName::parse("Renamed project").unwrap()),
            None,
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(kept.coordinates, original.coordinates);
    assert_eq!(kept.created_at_ms, original.created_at_ms);
    assert!(kept.renamed_at_ms >= original.created_at_ms);
    let unchanged = registry
        .update(&kept.id, kept.name.clone(), None, Vec::new())
        .await
        .unwrap();
    assert_eq!(unchanged, kept);
    assert_eq!(*changes.borrow(), 2);
    assert_eq!(
        registry
            .get_or_create(&temporary.path().join("kept"))
            .await
            .unwrap(),
        kept
    );
    assert_eq!(
        domain.values.lock().await[kept.id.as_str()]["record"]["name"],
        "Renamed project"
    );
    domain
        .fail_registration
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        registry
            .update(
                &kept.id,
                Some(rsi_workspace_protocol::WorkspaceName::parse("Failed rename").unwrap()),
                None,
                Vec::new()
            )
            .await
            .is_err()
    );
    assert_eq!(registry.get(&kept.id).await.unwrap(), kept);
    assert_eq!(*changes.borrow(), 2);
    drop(ingress);
    assert_eq!(
        registry
            .list(
                Some(rsi_workspace_protocol::WorkspaceCursor { after_order: 1 }),
                10
            )
            .await
            .unwrap()
            .records,
        vec![kept.clone()]
    );
    assert_storage_errors(registry.as_ref(), &domain, temporary.path(), &kept).await;
    drop(registry);
    assert!(fiber.dispose().await.is_clean());
    let restored = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"test"}),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert_eq!(registry.get(&kept.id).await.unwrap(), kept);
    fs::write(temporary.path().join("kept/keep.txt"), b"keep").unwrap();
    assert!(registry.delete_registration(&kept.id).await.unwrap());
    assert_eq!(
        domain.values.lock().await["allocation"],
        json!({"high_water":2})
    );
    assert_eq!(
        fs::read(temporary.path().join("kept/keep.txt")).unwrap(),
        b"keep"
    );
    assert!(registry.get(&kept.id).await.is_err());
    drop(registry);
    assert!(restored.dispose().await.is_clean());
    domain
        .values
        .lock()
        .await
        .insert(kept.id.to_string(), json!({"order":2,"record":kept}));
    assert_invalid_allocation(&runtime, &domain).await;
    assert_exhaustion_and_divergence(&runtime, &domain, temporary.path(), &kept).await;
    assert!(runtime.shutdown().await.is_clean());
}

async fn assert_invalid_allocation(runtime: &Runtime, domain: &FaultDomain) {
    for bad in [
        Some(json!({"high_water":0})),
        Some(json!({"high_water":"2"})),
        Some(json!({"high_water":2,"default_order":0})),
        Some(json!({"high_water":2,"default_order":3})),
        Some(json!({"high_water":2,"display_order":[1,1]})),
        Some(json!({"high_water":2,"display_order":[0]})),
        Some(json!({"high_water":2,"display_order":[3]})),
        Some(json!({"high_water":2,"display_order":vec![1;16_385]})),
        None,
    ] {
        let mut records = domain.values.lock().await;
        if let Some(bad) = bad {
            records.insert("allocation".into(), bad);
        } else {
            records.remove("allocation");
        }
        drop(records);
        let failed = runtime
            .root()
            .apply(
                linked("workspace", Arc::new(WorkspaceFactory::default())),
                json!({"backend":"test"}),
            )
            .await
            .unwrap();
        assert!(matches!(
            failed.snapshot().state,
            rsi_meta::FiberState::Failed(_)
        ));
        assert!(
            runtime
                .root()
                .lookup_local::<WorkspaceRegistryContract>()
                .is_none()
        );
        assert!(failed.dispose().await.is_clean());
    }
}

async fn assert_storage_errors(
    registry: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    domain: &FaultDomain,
    root: &std::path::Path,
    kept: &rsi_workspace_protocol::WorkspaceRecord,
) {
    for (error, expected) in [
        (
            rsi_storage::StorageError::RecoveryRequired,
            rsi_api_protocol::ApiError::Unavailable,
        ),
        (
            rsi_storage::StorageError::OutcomeUnknown("lost result".into()),
            rsi_api_protocol::ApiError::OutcomeUnknown,
        ),
    ] {
        *domain.failure.lock().unwrap() = Some(error);
        assert_eq!(
            registry.get(&kept.id).await,
            Err(rsi_workspace_protocol::WorkspaceError::Api(
                expected.clone()
            ))
        );
        assert_eq!(
            registry.list(None, 10).await,
            Err(rsi_workspace_protocol::WorkspaceError::Api(
                expected.clone()
            ))
        );
        assert_eq!(
            registry.get_or_create(&root.join("kept")).await,
            Err(rsi_workspace_protocol::WorkspaceError::Api(
                expected.clone()
            ))
        );
        assert_eq!(
            registry.delete_registration(&kept.id).await,
            Err(rsi_workspace_protocol::WorkspaceError::Api(expected))
        );
    }
    *domain.failure.lock().unwrap() = None;
}

async fn assert_exhaustion_and_divergence(
    runtime: &Runtime,
    domain: &FaultDomain,
    root: &std::path::Path,
    kept: &rsi_workspace_protocol::WorkspaceRecord,
) {
    domain
        .values
        .lock()
        .await
        .insert("allocation".into(), json!({"high_water":u64::MAX}));
    let fiber = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"test"}),
        )
        .await
        .unwrap();
    assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active);
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    let before = domain.values.lock().await.clone();
    assert!(matches!(registry.get_or_create(&root.join("failed")).await,
        Err(rsi_workspace_protocol::WorkspaceError::InvalidInput(error)) if error.contains("exhausted")));
    assert_eq!(*domain.values.lock().await, before);
    assert_eq!(
        registry.list(None, 10).await.unwrap().records,
        vec![kept.clone()]
    );
    // A provider divergence must not be reported as successful deletion.
    domain.values.lock().await.remove(kept.id.as_str());
    assert!(matches!(
        registry.delete_registration(&kept.id).await,
        Err(rsi_workspace_protocol::WorkspaceError::Api(
            rsi_api_protocol::ApiError::Backend(_)
        ))
    ));
    assert_eq!(registry.get(&kept.id).await.unwrap(), *kept);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn version_seven_uses_the_real_consolidated_store_and_is_refused_without_rewriting() {
    use rsi_storage_domain::{DomainFacilityContract, DomainSpec, Schema};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("base");
    let runtime = Runtime::default();
    provide_access(&runtime).await;
    for (name, factory, config) in [
        (
            "storage",
            Arc::new(StorageFactory) as Arc<dyn rsi_meta::PluginFactory>,
            Value::Null,
        ),
        (
            "json",
            Arc::new(JsonStorageFactory),
            json!({"name":"json","path":base,"consolidate_single_units":true}),
        ),
        ("domains", Arc::new(DomainFactory), Value::Null),
    ] {
        let fiber = runtime
            .root()
            .apply(linked(name, factory), config)
            .await
            .unwrap();
        assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active);
    }
    let domain = runtime
        .root()
        .lookup_local::<DomainFacilityContract>()
        .unwrap()
        .open(
            DomainSpec {
                id: "rsi.workspace".into(),
                backend: "json".into(),
                version: 7,
                ..DomainSpec::default()
            },
            Schema::default()
                .global::<Value>()
                .unwrap()
                .table::<Value>("records")
                .unwrap(),
        )
        .await
        .unwrap();
    let previous: Value =
        serde_json::from_str(include_str!("fixtures/persistence/records-v7.json")).unwrap();
    let record: Value =
        serde_json::from_str(previous["payload"]["samples"][0].as_str().unwrap()).unwrap();
    domain
        .table::<Value>("records")
        .unwrap()
        .put(&"02".repeat(32), record)
        .await
        .unwrap();
    domain
        .global::<Value>()
        .unwrap()
        .set(json!({"high_water":3,"display_order":[3]}))
        .await
        .unwrap();
    domain.close().await;
    drop(domain);
    let file = base.join("store.json");
    let original = fs::read(&file).unwrap();
    let refused = runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"json"}),
        )
        .await
        .unwrap();
    let state = refused.snapshot().state;
    assert!(
        matches!(&state,rsi_meta::FiberState::Failed(error) if error.contains("version 7, expected 8")),
        "{state:?}"
    );
    assert!(
        runtime
            .root()
            .lookup_local::<WorkspaceRegistryContract>()
            .is_none()
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(fs::read(file).unwrap(), original);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn legacy_shared_json_backend_is_refused_byte_for_byte() {
    use sha2::{Digest, Sha256};
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().canonicalize().unwrap();
    let path = directory.to_str().unwrap();
    let id = hex::encode(Sha256::digest(path.as_bytes()));
    let file = temporary.path().join("registry.json");
    let original = serde_json::to_vec_pretty(&json!({"format":1,"domains":{
        "rsi.workspace":{"version":3,"records":{id.clone():{"order":9,"record":{"id":id,"path":path}}}},
        "another.domain":{"version":1,"records":{"keep":{"value":"unchanged"}}}
    }})).unwrap();
    fs::write(&file, &original).unwrap();
    let runtime = Runtime::default();
    provide_access(&runtime).await;
    runtime
        .root()
        .apply(linked("storage", Arc::new(StorageFactory)), Value::Null)
        .await
        .unwrap();
    let fiber = runtime
        .root()
        .apply(
            linked("json", Arc::new(JsonStorageFactory)),
            json!({"name":"json","path":file}),
        )
        .await
        .unwrap();
    assert!(matches!(
        fiber.snapshot().state,
        rsi_meta::FiberState::Failed(_)
    ));
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_storage::StorageHubContract>()
            .unwrap()
            .resolve("json")
            .is_err()
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(fs::read(&file).unwrap(), original);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "The cold-start scenario verifies local and remote identities through one registry."
)]
async fn cold_registry_preserves_distinct_machines_without_local_remote_probes() {
    use rsi_workspace_protocol::{ExecutionCoordinates, ExecutionLocation, WorkspaceOrderSeed};
    let temporary = tempfile::tempdir().unwrap();
    let canonical = temporary.path().canonicalize().unwrap();
    let path = canonical.to_str().unwrap();
    let records = [
        ExecutionLocation::Local,
        ExecutionLocation::Ssh {
            target: serde_json::from_value(json!("a".repeat(32))).unwrap(),
        },
        ExecutionLocation::Ssh {
            target: serde_json::from_value(json!("b".repeat(32))).unwrap(),
        },
    ]
    .map(|location| {
        let host_path = if cfg!(windows) && location != ExecutionLocation::Local {
            "/shared"
        } else {
            path
        };
        workspace_record(ExecutionCoordinates::new(location, host_path).unwrap())
    });
    let state =
        rsi_workspace_protocol::canonical_native_path(temporary.path().canonicalize().unwrap())
            .join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = storage_runtime(&state.join("registry.sqlite3")).await;
    let backend = runtime
        .root()
        .lookup_local::<rsi_storage::StorageHubContract>()
        .unwrap()
        .resolve("sqlite")
        .unwrap();
    let descriptor = rsi_storage::UnitDescriptor::new(
        "rsi.workspace".into(),
        rsi_workspace::WORKSPACE_STORAGE_VERSION,
        std::collections::BTreeSet::new(),
        [("records".into(), rsi_storage::RecordPolicy::Reject)].into(),
        true,
        rsi_storage::Layout::Single,
    )
    .unwrap();
    let opened = backend.open(descriptor).await.unwrap();
    let mut changes = vec![rsi_storage::Mutation {
        address: rsi_storage::Address::global(),
        value: Some(
            rsi_storage::EncodedValue::encode(&json!({
                "high_water":4, "display_order":[1,4,2]
            }))
            .unwrap(),
        ),
    }];
    for (index, record) in records.iter().enumerate() {
        changes.push(rsi_storage::Mutation {
            address: rsi_storage::Address::record("records", record.id.as_str()).unwrap(),
            value: Some(
                rsi_storage::EncodedValue::encode(&json!({"order":index+1,"record":record}))
                    .unwrap(),
            ),
        });
    }
    opened.unit.write(changes).await.unwrap();
    drop(opened);
    runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"sqlite"}),
        )
        .await
        .unwrap();
    let registry = runtime
        .root()
        .lookup_local::<WorkspaceRegistryContract>()
        .unwrap();
    assert_eq!(registry.list(None, 64).await.unwrap().records, records);
    // The retired fourth position cannot hide the unlisted third, even at equal lengths.
    assert_eq!(
        registry.display_order().await.unwrap().ids,
        [2, 0, 1].map(|i| records[i].id.clone())
    );
    let WorkspaceOrderSeed::Available { records: seed } = registry.order_seed().await.unwrap()
    else {
        panic!("three fit")
    };
    assert_eq!(seed.len(), 3);
    assert_eq!(
        registry
            .find(&rsi_workspace_protocol::WorkspaceKey::from_canonical_path(&canonical).unwrap())
            .await
            .unwrap()
            .unwrap()
            .id,
        records[0].id
    );
    assert_eq!(
        registry.status(&records[0].id).await.unwrap(),
        WorkspaceStatus::Ok
    );
    for record in &records[1..] {
        assert_eq!(registry.get(&record.id).await.unwrap(), *record);
        assert!(
            matches!(
                registry.status(&record.id).await,
                Err(rsi_workspace_protocol::WorkspaceError::Api(
                    rsi_api_protocol::ApiError::Unavailable
                ))
            ),
            "native registry must not test the matching Local directory for SSH status"
        );
    }
    drop(registry);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One durable snapshot proves filtering, offline status and revocation through the same view.
async fn scoped_registry_filters_before_paging_and_seed_budget_and_rechecks_revocation() {
    use rsi_api_protocol::{ApiError, AuthenticatedDevice, CallOrigin, DeviceId};
    use rsi_workspace_protocol::{
        ExecutionCoordinates, ExecutionLocation, WorkspaceError, WorkspaceIngressContract,
        WorkspaceOrderSeed,
    };
    use std::sync::atomic::Ordering;
    let temporary = tempfile::tempdir().unwrap();
    let local_path = temporary.path().canonicalize().unwrap();
    let local = workspace_record(
        ExecutionCoordinates::new(ExecutionLocation::Local, local_path.to_str().unwrap()).unwrap(),
    );
    let remote_location = ExecutionLocation::Ssh {
        target: serde_json::from_value(json!("a".repeat(32))).unwrap(),
    };
    let remote_path = if cfg!(windows) {
        "/visible-offline"
    } else {
        local_path.to_str().unwrap()
    };
    let remote =
        workspace_record(ExecutionCoordinates::new(remote_location.clone(), remote_path).unwrap());
    // Hidden entries exceed the full manual-order seed budget, before the visible row.
    let mut values = std::collections::BTreeMap::new();
    values.insert("allocation".into(), json!({"high_water":1027}));
    for index in 0..1025 {
        let record = workspace_record(
            ExecutionCoordinates::new(remote_location.clone(), format!("/private/remote/{index}"))
                .unwrap(),
        );
        values.insert(
            record.id.to_string(),
            json!({"order":index+1,"record":record}),
        );
    }
    values.insert(remote.id.to_string(), json!({"order":1026,"record":remote}));
    values.insert(local.id.to_string(), json!({"order":1027,"record":local}));
    let domain = FaultDomain::new();
    *domain.values.lock().await = values;
    let (runtime, resolver) = scoped_registry(domain.clone()).await;
    let revoked = tokio_util::sync::CancellationToken::new();
    let device = CallOrigin::Device(AuthenticatedDevice::new(
        DeviceId::from_bytes([7; 16]),
        revoked.clone(),
    ));
    let ingress = runtime
        .root()
        .lookup_local::<WorkspaceIngressContract>()
        .unwrap();
    let scoped = ingress.scoped(device.clone());
    let page = scoped.list(None, 1).await.unwrap();
    assert_eq!(
        resolver.admissions.load(Ordering::Relaxed),
        2,
        "one denied target and one admitted Local location"
    );
    page.validate(None, 1).unwrap();
    assert_eq!(page.records.as_slice(), std::slice::from_ref(&local));
    assert_eq!(page.next, None);
    assert_eq!(
        scoped.order_seed().await.unwrap(),
        WorkspaceOrderSeed::Available {
            records: vec![local.clone()]
        }
    );
    for result in [
        ingress.admit_use(&device, &remote.id).await.map(drop),
        scoped.get(&remote.id).await.map(|_| ()),
        scoped
            .insert_before(&remote.id, Some(&remote.id))
            .await
            .map(drop),
        scoped
            .find(&rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                &remote.coordinates,
            ))
            .await
            .map(|_| ()),
        scoped.status(&remote.id).await.map(|_| ()),
        scoped
            .check_folders(&remote.id, vec![remote.coordinates.path().into()])
            .await
            .map(|_| ()),
        scoped
            .update(
                &remote.id,
                None,
                Some(vec![remote.coordinates.path().into()]),
                Vec::new(),
            )
            .await
            .map(|_| ()),
        scoped.delete_registration(&remote.id).await.map(|_| ()),
        scoped
            .register_at(&remote_location, &local_path, Vec::new())
            .await
            .map(|_| ()),
    ] {
        assert_eq!(result, Err(WorkspaceError::Api(ApiError::Unauthorized)));
    }
    resolver.ssh_use.store(true, Ordering::SeqCst);
    let admitted = ingress.admit_use(&device, &remote.id).await.unwrap();
    assert_eq!(Arc::strong_count(&resolver.permits), 2);
    assert_eq!(scoped.get(&remote.id).await.unwrap(), remote);
    assert!(
        matches!(
            scoped.status(&remote.id).await,
            Err(WorkspaceError::Api(ApiError::Unavailable))
        ),
        "offline remote path must not use existing Local directory"
    );
    assert!(matches!(
        scoped
            .check_folders(&remote.id, vec![remote.coordinates.path().into()])
            .await,
        Err(WorkspaceError::Api(ApiError::Unavailable))
    ));
    assert!(matches!(
        scoped.order_seed().await.unwrap(),
        WorkspaceOrderSeed::TooLarge { .. }
    ));
    let first = scoped.list(None, 1).await.unwrap();
    let second = scoped.list(first.next, 1).await.unwrap();
    assert_ne!(first.records[0].id, second.records[0].id);
    resolver.ssh_use.store(false, Ordering::SeqCst);
    assert!(matches!(
        ingress.admit_use(&device, &remote.id).await,
        Err(WorkspaceError::Api(ApiError::Unauthorized))
    ));
    assert_eq!(Arc::strong_count(&resolver.permits), 2);
    drop(admitted);
    assert_eq!(Arc::strong_count(&resolver.permits), 1);
    assert_eq!(
        scoped.get(&remote.id).await,
        Err(WorkspaceError::Api(ApiError::Unauthorized))
    );
    assert_eq!(
        scoped.list(first.next, 1).await.unwrap().records,
        std::slice::from_ref(&local)
    );
    let hidden_title = rsi_workspace_protocol::WorkspaceName::parse("313").unwrap();
    let renamed = scoped
        .update(&local.id, Some(hidden_title), None, Vec::new())
        .await
        .unwrap();
    assert_eq!(renamed.display_title(), "313");
    revoked.cancel();
    assert_eq!(
        scoped.list(None, 1).await,
        Err(WorkspaceError::Api(ApiError::Unauthorized))
    );
    assert_eq!(
        domain.values.lock().await.len(),
        1028,
        "denied mutations perform zero domain writes"
    );
    assert!(local_path.is_dir());
    let workspace_path = temporary.path().join("concurrent-registration");
    fs::create_dir(&workspace_path).unwrap();
    let local = rsi_api_protocol::CallOrigin::Local;
    let changes = ingress.directory_changes().unwrap();
    let revision = *changes.borrow();
    assert_eq!(
        ingress.local_coordinates(device, &workspace_path).await,
        Err(WorkspaceError::Api(ApiError::Unauthorized))
    );
    let file = temporary.path().join("a-file");
    fs::write(&file, b"").unwrap();
    assert!(
        ingress
            .local_coordinates(local.clone(), &file)
            .await
            .is_err()
    );
    let coordinates = ingress
        .local_coordinates(local.clone(), &workspace_path)
        .await
        .unwrap();
    assert_eq!(*changes.borrow(), revision);
    assert!(
        ingress
            .scoped(local)
            .find(&rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                &coordinates
            ))
            .await
            .unwrap()
            .is_none()
    );
    let (one, two) = tokio::join!(
        ingress.register_local(rsi_api_protocol::CallOrigin::Local, &workspace_path),
        ingress.register_local(rsi_api_protocol::CallOrigin::Local, &workspace_path)
    );
    let (first, inserted) = one.unwrap();
    let (concurrent, other_inserted) = two.unwrap();
    assert_eq!(first, concurrent);
    assert_ne!(inserted, other_inserted);

    assert!(runtime.shutdown().await.is_clean());
}

async fn provide_access(runtime: &Runtime) -> Arc<access::Resolver> {
    let resolver = Arc::new(access::Resolver::default());
    runtime
        .root()
        .apply(
            linked("execution", Arc::new(access::Factory(resolver.clone()))),
            Value::Null,
        )
        .await
        .unwrap();
    resolver
}

async fn scoped_registry(domain: Arc<FaultDomain>) -> (Runtime, Arc<access::Resolver>) {
    let runtime = Runtime::default();
    let resolver = provide_access(&runtime).await;
    install_fault_storage(&runtime, domain).await;
    runtime
        .root()
        .apply(
            linked("workspace", Arc::new(WorkspaceFactory::default())),
            json!({"backend":"test"}),
        )
        .await
        .unwrap();
    (runtime, resolver)
}

#[test]
fn local_status_retains_one_admission_until_the_probe_finishes() {
    use futures_util::FutureExt as _;
    use rsi_api_protocol::{ApiError, AuthenticatedDevice, CallOrigin, DeviceId};
    use rsi_workspace_protocol::{WorkspaceError, WorkspaceIngressContract};
    use std::sync::atomic::Ordering;
    use tokio::sync::oneshot;

    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let (runtime, resolver) = scoped_registry(FaultDomain::new()).await;
            let revoked = tokio_util::sync::CancellationToken::new();
            let registry = runtime
                .root()
                .lookup_local::<WorkspaceIngressContract>()
                .unwrap()
                .scoped(CallOrigin::Device(AuthenticatedDevice::new(
                    DeviceId::from_bytes([8; 16]),
                    revoked.clone(),
                )));
            let record = registry.get_or_create(directory.path()).await.unwrap();
            resolver.admissions.store(0, Ordering::Relaxed);

            // Hold the only blocking worker while a status read is queued.
            let (entered, ready) = oneshot::channel();
            let (release, hold) = oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                let _ = hold.blocking_recv();
            });
            ready.await.unwrap();
            let mut pending = registry.status(&record.id);
            assert!(futures_util::poll!(pending.as_mut()).is_pending());
            assert_eq!(resolver.admissions.load(Ordering::Relaxed), 1);
            revoked.cancel();
            assert_eq!(
                registry.status(&record.id).now_or_never(),
                Some(Err(WorkspaceError::Api(ApiError::Unauthorized)))
            );
            drop(pending);
            assert_eq!(Arc::strong_count(&resolver.permits), 2);

            release.send(()).unwrap();
            blocker.await.unwrap();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(Arc::strong_count(&resolver.permits), 1);
            assert!(runtime.shutdown().await.is_clean());
        });
}

impl FaultDomain {
    async fn pause_commit(&self) {
        if self.pause.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.entered.notify_one();
            self.resume.notified().await;
        }
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the same held commit proves retirement ownership for all mutations"
)]
async fn retirement_drains_abandoned_workspace_mutations_before_withdrawal() {
    for operation in ["register", "delete", "move", "default"] {
        let directory = tempfile::tempdir().unwrap();
        let runtime = Runtime::default();
        provide_access(&runtime).await;
        let domain = FaultDomain::new();
        install_fault_storage(&runtime, domain.clone()).await;
        let fiber = runtime
            .root()
            .apply(
                linked("workspace", Arc::new(WorkspaceFactory::default())),
                json!({"backend":"test"}),
            )
            .await
            .unwrap();
        let registry = runtime
            .root()
            .lookup_local::<WorkspaceRegistryContract>()
            .unwrap();
        let record = if matches!(operation, "register" | "default") {
            None
        } else {
            Some(registry.get_or_create(directory.path()).await.unwrap())
        };
        if operation == "move" {
            let second = directory.path().join("second");
            fs::create_dir(&second).unwrap();
            registry.get_or_create(&second).await.unwrap();
            let id = &record.as_ref().unwrap().id;
            let before = domain.values.lock().await.clone();
            registry.insert_before(id, None).await.unwrap();
            registry.insert_before(id, Some(id)).await.unwrap();
            assert_eq!(
                *domain.values.lock().await,
                before,
                "no-op moves must not write"
            );
        }
        domain
            .pause
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let worker = {
            let registry = registry.clone();
            let path = directory.path().to_owned();
            let ingress = runtime
                .root()
                .lookup_local::<rsi_workspace_protocol::WorkspaceIngressContract>()
                .unwrap();
            tokio::spawn(async move {
                if let Some(record) = record {
                    if operation == "move" {
                        let order = registry.display_order().await.unwrap();
                        registry
                            .insert_before(&record.id, Some(&order.ids[0]))
                            .await
                            .map(|_| ())
                    } else {
                        registry.delete_registration(&record.id).await.map(|_| ())
                    }
                } else if operation == "default" {
                    ingress
                        .initialize_default(
                            rsi_api_protocol::CallOrigin::Local,
                            &FirstUse::new(&path),
                        )
                        .await
                        .map(|_| ())
                } else {
                    registry.get_or_create(&path).await.map(|_| ())
                }
            })
        };
        domain.entered.notified().await;
        worker.abort();
        let _ = worker.await;
        let closing = tokio::spawn(async move { fiber.dispose().await });
        // Retirement must reach the fence while the durable call is held open.
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(
            !closing.is_finished(),
            "withdrawal raced the accepted commit"
        );
        assert!(matches!(
            registry.list(None, 1).await,
            Err(rsi_workspace_protocol::WorkspaceError::Api(
                rsi_api_protocol::ApiError::ShuttingDown
            ))
        ));
        domain.resume.notify_one();
        assert!(closing.await.unwrap().is_clean());
        assert!(
            runtime
                .root()
                .lookup_local::<WorkspaceRegistryContract>()
                .is_none()
        );
        let durable = domain.values.lock().await;
        assert_eq!(
            durable.len(),
            match operation {
                "delete" => 1,
                "move" => 3,
                _ => 2,
            }
        );
        if operation == "default" {
            assert_eq!(durable["allocation"]["default_order"], json!(1));
        }
        if operation == "move" {
            assert_eq!(durable["allocation"]["display_order"], json!([1, 2]));
        }
        drop(durable);
        assert!(runtime.shutdown().await.is_clean());
    }
}

fn workspace_record(
    coordinates: rsi_workspace_protocol::ExecutionCoordinates,
) -> rsi_workspace_protocol::WorkspaceRecord {
    let key = rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates);
    rsi_workspace_protocol::WorkspaceRecord::new(
        rsi_workspace_protocol::WorkspaceId::parse(key.as_str()).unwrap(),
        coordinates,
    )
}

#[tokio::test]
async fn installation_consent_is_exact_per_mutation_and_rechecks_physical_paths() {
    use rsi_workspace_protocol::{ExecutionLocation, WorkspaceError, WorkspaceIngressContract};
    let temp = tempfile::tempdir().unwrap();
    let root = rsi_workspace_protocol::canonical_native_path(temp.path().canonicalize().unwrap());
    let install = root.join("install");
    let first = install.join("one");
    let second = install.join("two");
    fs::create_dir_all(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let state = root.join("state");
    rsi_files_native_fs::create_absolute_directory_no_follow(&state).unwrap();
    let runtime = storage_runtime(&state.join("store.sqlite3")).await;
    runtime
        .root()
        .apply(
            linked(
                "workspaces",
                Arc::new(WorkspaceFactory {
                    installation_root: Some(install.into()),
                }),
            ),
            json!({"backend":"sqlite"}),
        )
        .await
        .unwrap();
    let ingress = runtime
        .root()
        .lookup_local::<WorkspaceIngressContract>()
        .unwrap();
    let a = ingress.scoped(rsi_api_protocol::CallOrigin::Local);
    let b = ingress.scoped(rsi_api_protocol::CallOrigin::Local);
    let first_path = first.to_str().unwrap().to_owned();
    let second_path = second.to_str().unwrap().to_owned();
    let reviewed = vec![first_path.clone()];
    let error = WorkspaceError::InstallationDirectory {
        paths: reviewed.clone(),
    };
    assert_eq!(a.get_or_create(&first).await.unwrap_err(), error);
    let record = a
        .register_at(&ExecutionLocation::Local, &first, reviewed.clone())
        .await
        .unwrap();
    assert_eq!(b.get_or_create(&first).await.unwrap_err(), error);
    let folders = vec![first_path, second_path.clone()];
    let check = b.check_folders(&record.id, folders.clone()).await.unwrap();
    assert_eq!(check.inside_installation_directory, folders);
    assert_eq!(
        b.update(&record.id, None, Some(folders.clone()), reviewed.clone())
            .await
            .unwrap_err(),
        WorkspaceError::InstallationDirectory {
            paths: folders.clone()
        }
    );
    assert_eq!(a.get(&record.id).await.unwrap(), record);
    #[cfg(any(unix, windows))]
    {
        let alias = root.join("selected");
        let point = |target: &std::path::Path| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &alias).unwrap();
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd.exe")
                    .args(["/D", "/C", "mklink", "/J"])
                    .arg(&alias)
                    .arg(target)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        point(&first);
        let selection = vec![alias.to_str().unwrap().to_owned()];
        let consent = b
            .check_folders(&record.id, selection.clone())
            .await
            .unwrap();
        assert_eq!(consent.inside_installation_directory, reviewed);
        #[cfg(unix)]
        fs::remove_file(&alias).unwrap();
        #[cfg(windows)]
        fs::remove_dir(&alias).unwrap();
        point(&second);
        assert_eq!(
            b.update(&record.id, None, Some(selection), reviewed)
                .await
                .unwrap_err(),
            WorkspaceError::InstallationDirectory {
                paths: vec![second_path]
            }
        );
    }
    let updated = a
        .update(&record.id, None, Some(folders.clone()), folders)
        .await
        .unwrap();
    assert_eq!(updated.extra_paths.len(), 1);
}
