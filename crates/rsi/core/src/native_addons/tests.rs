use super::*;

#[test]
fn failed_current_selection_cannot_be_bypassed_by_a_saved_catalog() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let paths = HostPaths::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
    )
    .unwrap();
    let composition = crate::StandardComposition::new(
        paths,
        std::collections::BTreeMap::new(),
        None,
        crate::ApplicationCatalogMetadata::default(),
    );
    let store = Arc::new(NativeAddonStore::open(root.join("addons")).unwrap());
    let loader = NativeCatalog::new(rsi_meta_native_loader::CatalogOptions::new(
        root.join("loader"),
    ))
    .unwrap();
    let manager = composition
        .native_addon_manager(store.clone(), loader)
        .unwrap();
    manager.refresh().unwrap();
    let _retained = manager.snapshot().unwrap();
    let selected = manager.catalog().unwrap();
    let early = manager.changes_since(&selected);
    assert!(!early.has_changed().unwrap());
    std::fs::write(root.join("bad.bin"), b"invalid executable").unwrap();
    let manifest = root.join("addon.toml");
    std::fs::write(&manifest, format!("format = 2\nscope = 'agent'\nid = 'fixture.failed'\nplugin = 'fixture.failed'\ntarget = '{}'\nartifact = 'bad.bin'\n", crate::native_addon_target())).unwrap();
    let installed = store.install(&manifest).unwrap().record.unwrap();
    store.enable(installed.id()).unwrap();
    assert!(manager.refresh().is_err());
    assert!(manager.snapshot().is_err());
    assert_eq!(manager.inspect().health, NativeAddonHealth::Failed);
    assert!(
        manager.snapshot().is_err(),
        "retained catalogs cannot bypass current admission"
    );
    assert!(
        !early.has_changed().unwrap(),
        "a failed candidate was not published"
    );
    store.disable(installed.id()).unwrap();
    manager.refresh().unwrap();
    let current = manager.catalog().unwrap();
    assert!(early.has_changed().unwrap());
    // Returning to the original linked catalog reuses the very same selection.
    assert!(selected.same_generation(&current));
    let other = StandardAddonSet::new([]).unwrap();
    assert!(manager.changes_since(&other).has_changed().unwrap());
    assert!(!manager.changes_since(&current).has_changed().unwrap());
}
