#![cfg(unix)]
use rsi::{NativeAddonStore, NativeAddonStoreLimits};
use std::fs;

#[path = "addon_store/boundaries.rs"]
mod boundaries;
#[path = "addon_store/durable.rs"]
mod durable;

fn addon_id(value: &str) -> rsi::NativeAddonId {
    value.to_owned().try_into().unwrap()
}

#[test]
fn addon_ids_have_the_same_manifest_and_management_spelling() {
    let id = format!("7._-{}", "a".repeat(60));
    assert_eq!(addon_id(&id).as_str(), id);
    for value in ["", ".first", "a/b", "插件", &format!("{id}x")] {
        assert!(rsi::NativeAddonId::try_from(value.to_owned()).is_err());
        assert!(serde_json::from_value::<rsi::NativeAddonId>(value.into()).is_err());
    }
}

fn source(root: &std::path::Path, bytes: &[u8]) -> std::path::PathBuf {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("artifact.bin"), bytes).unwrap();
    let manifest = root.join("addon.toml");
    fs::write(&manifest, format!("format = 2\nscope = 'agent'\nid = 'fixture.addon'\nplugin = 'fixture.native-addon'\ntarget = '{}-{}'\nartifact = 'artifact.bin'\nportable_services = ['fixture.native.tools']\n", std::env::consts::OS, std::env::consts::ARCH)).unwrap();
    manifest
}

#[test]
fn install_is_non_executing_and_enabled_identity_changes_only_on_explicit_enable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    // Deliberately not a dynamic library: storage must never attempt to execute it.
    let manifest = source(&root.join("source"), b"first artifact");
    let store = NativeAddonStore::open(root.join("store")).unwrap();
    let first = store.install(&manifest).unwrap();
    assert!(first.changed);
    let installed = first.record.unwrap();
    assert_eq!(store.snapshot().unwrap().installed.len(), 1);
    assert!(store.snapshot().unwrap().enabled.is_empty());
    store.enable(&addon_id("fixture.addon")).unwrap();
    let enabled = store.snapshot().unwrap().enabled[0].clone();
    assert_eq!(installed, enabled);
    fs::write(root.join("source/artifact.bin"), b"second artifact").unwrap();
    store.install(&manifest).unwrap();
    let snapshot = store.snapshot().unwrap();
    assert_eq!(snapshot.enabled, [enabled]);
    assert_ne!(snapshot.installed[0], snapshot.enabled[0]);
    assert!(store.uninstall(&addon_id("fixture.addon")).is_err());
    store.enable(&addon_id("fixture.addon")).unwrap();
    let snapshot = store.snapshot().unwrap();
    assert_eq!(snapshot.installed, snapshot.enabled);
    store.disable(&addon_id("fixture.addon")).unwrap();
    store.uninstall(&addon_id("fixture.addon")).unwrap();
    assert!(store.snapshot().unwrap().installed.is_empty());
    assert!(store.snapshot().unwrap().enabled.is_empty());
}

#[test]
fn repeated_operations_preserve_the_index_and_return_the_right_record() {
    use std::os::unix::fs::MetadataExt as _;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let manifest = source(&root.join("source"), b"fixture");
    let store = NativeAddonStore::open(root.join("store")).unwrap();
    let record = store.install(&manifest).unwrap().record.unwrap();
    let revision = store.enable(record.id()).unwrap().revision;
    let index = root.join("store/state.json");
    let pinned = fs::File::open(&index).unwrap();
    for (receipt, expected) in [
        (store.install(&manifest).unwrap(), Some(&record)),
        (store.enable(record.id()).unwrap(), Some(&record)),
        (
            store.enable_exact(&record, Some(&record)).unwrap(),
            Some(&record),
        ),
        (store.disable(&addon_id("unknown")).unwrap(), None),
        (store.uninstall(&addon_id("unknown")).unwrap(), None),
    ] {
        assert!(!receipt.changed);
        assert_eq!(receipt.record.as_ref(), expected);
        assert_eq!(receipt.revision, revision);
        assert!(receipt.directory_synced.is_none());
    }
    assert_eq!(
        fs::metadata(&index).unwrap().ino(),
        pinned.metadata().unwrap().ino()
    );
    assert_eq!(
        store.disable(record.id()).unwrap().record.as_ref(),
        Some(&record)
    );
    let removed = store.uninstall(record.id()).unwrap();
    assert_eq!(removed.record, Some(record));
    assert_eq!(removed.revision, revision + 2);
}

#[test]
fn object_quotas_reject_without_publishing_a_new_installation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let manifest = source(&root.join("source"), b"first");
    let store = NativeAddonStore::with_limits(
        root.join("store"),
        NativeAddonStoreLimits {
            maximum_objects: 1,
            maximum_object_bytes: 5,
        },
    )
    .unwrap();
    store.install(&manifest).unwrap();
    let before = store.snapshot().unwrap();
    assert!(!store.install(&manifest).unwrap().changed);
    fs::write(root.join("source/artifact.bin"), b"second").unwrap();
    assert!(store.install(&manifest).is_err());
    assert_eq!(store.snapshot().unwrap(), before);
}

#[test]
fn conditional_enable_rejects_other_installations_and_preserves_external_disable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = source(&root.join("source"), b"A");
    let store = NativeAddonStore::open(root.join("store")).unwrap();
    let a = store.install(&path).unwrap().record.unwrap();
    store.enable_exact(&a, None).unwrap();
    fs::write(root.join("source/artifact.bin"), b"B").unwrap();
    let b = store.install(&path).unwrap().record.unwrap();
    let before = store.snapshot().unwrap();
    assert!(matches!(
        store.enable_exact(&a, Some(&a)),
        Err(rsi::NativeAddonError::Conflict)
    ));
    assert!(matches!(
        store.enable_exact(&b, None),
        Err(rsi::NativeAddonError::Conflict)
    ));
    assert_eq!(store.snapshot().unwrap(), before);
    store.disable(&addon_id("fixture.addon")).unwrap();
    let disabled = store.snapshot().unwrap();
    assert!(matches!(
        store.enable_exact(&b, Some(&a)),
        Err(rsi::NativeAddonError::Conflict)
    ));
    assert_eq!(store.snapshot().unwrap(), disabled);
    store.enable_exact(&b, None).unwrap();
    assert_eq!(store.snapshot().unwrap().enabled, std::slice::from_ref(&b));
    let revision = store.snapshot().unwrap().revision;
    let unchanged = store.enable_exact(&b, Some(&b)).unwrap();
    assert!(!unchanged.changed);
    assert_eq!(unchanged.revision, revision);
}
