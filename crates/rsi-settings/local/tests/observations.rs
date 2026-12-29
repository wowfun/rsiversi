//! One lifecycle per process because counter snapshots cover the whole process.
#![cfg(all(unix, feature = "parity-counters"))]

use rsi_counters::snapshot;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_settings_local::LocalSettingsFactory;
use rsi_settings_protocol::{SettingsError, SettingsProviderContract, SettingsSection};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn both_file_cas_outcomes_take_the_locks_but_only_a_match_encodes_output() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("settings.json");
    std::fs::write(&path, br#"{"fixture":1}"#).unwrap();
    let runtime = Runtime::default();
    let root = runtime.root();
    let factory = ResolvedFactory::linked(
        "settings",
        "test",
        UpdateMode::Replayable,
        Arc::new(LocalSettingsFactory),
    );
    let _plugin = root.apply(factory, json!({"path":path})).await.unwrap();
    let provider = root.lookup_local::<SettingsProviderContract>().unwrap();
    let old = SettingsSection::try_from(json!(1)).unwrap();
    let new = SettingsSection::try_from(json!(2)).unwrap();

    snapshot(true);
    provider
        .compare_and_set("fixture", Some(old.clone()), Some(new))
        .await
        .unwrap();
    let [locks, _, _, json_passes, _, verified, counted, bounded] = snapshot(true);
    assert_eq!(locks, 2, "provider gate and file lock");
    assert_eq!(json_passes, counted + 2, "decode and encode");
    assert!(verified > 0 && bounded > 0);
    let committed = std::fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&committed).unwrap(),
        json!({"fixture":2})
    );

    snapshot(true);
    assert!(matches!(
        provider.compare_and_set("fixture", Some(old), None).await,
        Err(SettingsError::ConcurrentDocumentChange)
    ));
    let [locks, _, _, json_passes, _, _, counted, _] = snapshot(true);
    assert_eq!(locks, 2);
    assert_eq!(json_passes, counted + 1, "only the document decode");
    assert_eq!(std::fs::read(&path).unwrap(), committed);
    assert_eq!(snapshot(false), [0; 8]);
    assert!(runtime.shutdown().await.is_clean());
}
