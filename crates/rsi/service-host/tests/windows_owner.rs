#![cfg(windows)]

use rsi_api_protocol::{EndpointId, HostEpoch};
use rsi_host::HostPaths;
use rsi_service_host::{HostOwnerLease, HostOwnerMetadata, HostOwnerMode, ServiceHostPaths};

#[test]
fn home_locks_pin_the_directory_without_side_files_and_refuse_aliases() {
    let root = tempfile::tempdir().unwrap();
    let host = HostPaths::new(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("state"),
        root.path().join("cache"),
        root.path().join("tmp"),
    )
    .unwrap();
    let paths = ServiceHostPaths::from_host_paths(&host).unwrap();
    let start = rsi_service_host::HostStartupLease::try_acquire(&paths).unwrap();
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    for path in [host.config(), host.data(), host.state()] {
        let directory = path.join("session-host");
        assert!(std::fs::rename(&directory, path.join("other")).is_err());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
    }
    assert!(std::fs::remove_file(paths.owner_lock()).is_err());
    drop(lease);
    drop(start);
    std::fs::hard_link(paths.owner_lock(), root.path().join("alias")).unwrap();
    assert!(HostOwnerLease::try_acquire(paths).is_err());
}

#[test]
fn embedded_metadata_publishes_replaces_and_releases_its_native_owner() {
    let root = tempfile::tempdir().unwrap();
    let host = HostPaths::new(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("state"),
        root.path().join("cache"),
        root.path().join("tmp"),
    )
    .unwrap();
    let paths = ServiceHostPaths::from_host_paths(&host).unwrap();
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    for _ in 0..2 {
        let mut metadata = HostOwnerMetadata::current(
            HostOwnerMode::Embedded,
            "a".repeat(64),
            HostEpoch::generate().unwrap(),
            EndpointId::from_bytes([1; 16]),
            None,
        )
        .unwrap();
        lease.publish(&mut metadata).unwrap();
        assert!(!paths.owner_directory().join(".rsi-namespace-pin").exists());
        let wire: serde_json::Value =
            serde_json::from_slice(&std::fs::read(paths.owner_metadata()).unwrap()).unwrap();
        assert_eq!(wire["format"], 4);
        assert!(wire.get("product_build").is_none());
        assert_eq!(paths.read_metadata().unwrap(), Some(metadata));
    }
    let mut fallback = HostOwnerMetadata::current(
        HostOwnerMode::Embedded,
        "b".repeat(64),
        HostEpoch::generate().unwrap(),
        EndpointId::from_bytes([2; 16]),
        None,
    )
    .unwrap();
    fallback.process_start_token = format!("process-{}", fallback.pid);
    lease.publish(&mut fallback).unwrap();
    assert_eq!(
        paths
            .read_lifecycle_identity()
            .unwrap()
            .unwrap()
            .process_start_token,
        fallback.process_start_token
    );
    drop(lease);
    assert!(!paths.owner_metadata().exists());
    let replacement = HostOwnerLease::try_acquire(paths).unwrap();
    drop(replacement);
}
