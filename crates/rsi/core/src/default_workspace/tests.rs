use super::*;
use rsi_workspace_protocol::{WorkspaceName, WorkspaceRegistryContract};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_retry_concurrent_initialization_and_deliberate_removal() {
    let temp = tempfile::tempdir().unwrap();
    let root = rsi_files_native_fs::resolve_absolute_root_alias(temp.path(), false).unwrap();
    let profile = root.join("profile.toml");
    std::fs::write(&profile, "format = 1\nsteps = []\n").unwrap();
    let host = crate::StandardComposition::new(
        rsi_host::HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap(),
        std::collections::BTreeMap::new(),
        None,
        crate::ApplicationCatalogMetadata::default(),
    )
    .build()
    .unwrap()
    .start_file(&profile)
    .await
    .unwrap();
    let mut activation = host.subscribe_profile();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        activation.wait_for(|_| {
            host.lookup_local::<WorkspaceRegistryContract>().is_some()
                && host.lookup_local::<WorkspaceIngressContract>().is_some()
                && host.lookup_local::<SessionStoreContract>().is_some()
                && host.lookup_local::<ConfigurationAccessContract>().is_some()
        }),
    )
    .await
    .expect("default workspace dependencies did not activate")
    .expect("Host profile ended before activation");
    let registry = host.lookup_local::<WorkspaceRegistryContract>().unwrap();
    let documents = root.join("Documents");
    std::fs::create_dir(&documents).unwrap();
    let directory = documents.join("RSIversi/default-workspace");
    let mut owner = Arc::new(Owner {
        documents: None,
        ingress: host.lookup_local::<WorkspaceIngressContract>().unwrap(),
        store: host.lookup_local::<SessionStoreContract>().unwrap(),
        access: host.lookup_local::<ConfigurationAccessContract>().unwrap(),
    });
    assert_eq!(
        owner
            .clone()
            .initialize(CallOrigin::Local)
            .await
            .unwrap()
            .unwrap(),
        None
    );
    Arc::get_mut(&mut owner).unwrap().documents = Some(documents.clone());
    let initialize = || owner.clone().initialize(CallOrigin::Local);
    let blocked = documents.join("RSIversi");
    std::fs::write(&blocked, b"keep").unwrap();
    assert!(matches!(initialize().await, Ok(Err(_))));
    assert!(registry.list(None, 1).await.unwrap().records.is_empty());
    assert_eq!(std::fs::read(&blocked).unwrap(), b"keep");
    std::fs::remove_file(blocked).unwrap();

    std::fs::create_dir_all(&directory).unwrap();
    let manual = registry.get_or_create(&directory).await.unwrap();
    assert_eq!(initialize().await.unwrap().unwrap(), None);
    assert!(registry.delete_registration(&manual.id).await.unwrap());

    let (first, second) = tokio::join!(initialize(), initialize());
    let one = first.unwrap().unwrap().unwrap();
    assert_ne!(one.id, manual.id);
    assert_eq!(second.unwrap().unwrap().as_ref(), Some(&one));
    assert_eq!(registry.list(None, 2).await.unwrap().records.len(), 1);

    let renamed = registry
        .update(
            &one.id,
            Some(WorkspaceName::parse("Kept").unwrap()),
            None,
            vec![],
        )
        .await
        .unwrap();
    std::fs::remove_dir(&directory).unwrap();
    assert_eq!(initialize().await.unwrap().unwrap(), Some(renamed));
    assert!(registry.delete_registration(&one.id).await.unwrap());
    assert_eq!(initialize().await.unwrap().unwrap(), None);
    assert!(!directory.exists());
    assert!(host.shutdown().await.is_clean());
}
