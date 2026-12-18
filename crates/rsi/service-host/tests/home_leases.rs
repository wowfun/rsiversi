#![cfg(any(unix, windows))]

use rsi_host::HostPaths;
use rsi_service_host::{HostOwnerLease, ServiceHostError, ServiceHostPaths};
use std::path::Path;

fn paths(root: &Path, config: &str, state: &str) -> ServiceHostPaths {
    ServiceHostPaths::from_host_paths(
        &HostPaths::new(
            root.join(config),
            root.join(config),
            root.join(state),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn detached_log_appends_across_independent_opens_and_rejects_hard_links() {
    use std::io::Write as _;
    let root = tempfile::tempdir().unwrap();
    let selected = paths(root.path(), "config", "state");
    let _startup = rsi_service_host::HostStartupLease::try_acquire(&selected).unwrap();
    let mut first = selected.open_owner_log().unwrap();
    first.write_all(b"one").unwrap();
    let mut second = selected.open_owner_log().unwrap();
    first.write_all(b"two").unwrap();
    second.write_all(b"three").unwrap();
    drop((first, second));
    assert_eq!(std::fs::read(selected.owner_log()).unwrap(), b"onetwothree");
    std::fs::hard_link(selected.owner_log(), root.path().join("alias")).unwrap();
    assert!(selected.open_owner_log().is_err());
}

#[test]
fn detached_log_preserves_preceding_output_across_child_redirection() {
    use std::io::Write as _;
    let root = tempfile::tempdir().unwrap();
    let selected = paths(root.path(), "config", "state");
    let _startup = rsi_service_host::HostStartupLease::try_acquire(&selected).unwrap();
    let mut log = selected.open_owner_log().unwrap();
    log.write_all(b"previous:").unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--list", "detached_log_preserves"])
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .status()
        .unwrap();
    assert!(child.success());
    let recorded = std::fs::read_to_string(selected.owner_log()).unwrap();
    assert!(recorded.starts_with("previous:"));
    assert!(recorded.contains("detached_log_preserves"));
}

#[cfg(windows)]
#[test]
fn detached_log_leaves_an_inherited_dacl_untouched() {
    let root = tempfile::tempdir().unwrap();
    let selected = paths(root.path(), "config", "state");
    let _startup = rsi_service_host::HostStartupLease::try_acquire(&selected).unwrap();
    std::fs::write(selected.owner_log(), b"keep").unwrap();
    assert!(selected.open_owner_log().is_err());
    let file = std::fs::File::open(selected.owner_log()).unwrap();
    assert!(rsi_files_native_fs::verify_private_file(&file).is_err());
}

#[cfg(unix)]
#[test]
fn detached_log_requires_a_private_regular_file_without_following_links() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    let root = tempfile::tempdir().unwrap();
    let selected = paths(root.path(), "config", "state");
    let _startup = rsi_service_host::HostStartupLease::try_acquire(&selected).unwrap();
    let path = selected.owner_log();
    let other = root.path().join("other");
    std::fs::write(&other, b"other").unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&other, path).unwrap();
    assert!(selected.open_owner_log().is_err());
    std::fs::remove_file(path).unwrap();
    std::fs::hard_link(&other, path).unwrap();
    assert!(selected.open_owner_log().is_err());
    assert_eq!(std::fs::metadata(&other).unwrap().mode() & 0o777, 0o644);
    std::fs::remove_file(&other).unwrap();
    let log = selected.open_owner_log().unwrap();
    assert_eq!(log.metadata().unwrap().mode() & 0o777, 0o600);
}

#[test]
fn a_failed_first_home_does_not_initialize_later_homes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("config"), b"not a directory").unwrap();
    let selected = paths(root.path(), "config", "state");
    assert!(HostOwnerLease::try_acquire(selected).is_err());
    assert!(!root.path().join("state").exists());
}

#[test]
fn ownership_fences_either_shared_home_and_releases_partial_acquisitions() {
    let root = tempfile::tempdir().unwrap();
    let first = HostOwnerLease::try_acquire(paths(root.path(), "b-config", "c-state")).unwrap();
    for pair in [
        ("b-config", "d-state"),
        ("a-config", "c-state"),
        ("c-state", "b-config"),
    ] {
        assert_eq!(
            HostOwnerLease::try_acquire(paths(root.path(), pair.0, pair.1)).unwrap_err(),
            ServiceHostError::OwnerActive,
        );
    }
    // The earlier lock in a failed acquisition must have been released.
    let independent =
        HostOwnerLease::try_acquire(paths(root.path(), "a-config", "d-state")).unwrap();
    drop(independent);
    drop(first);
    HostOwnerLease::try_acquire(paths(root.path(), "b-config", "c-state")).unwrap();
}

#[test]
fn data_authority_is_exclusive_even_with_distinct_config_and_state() {
    let root = tempfile::tempdir().unwrap();
    let homes = |config: &str, data: &str, state: &str| {
        ServiceHostPaths::from_host_paths(
            &HostPaths::new(
                root.path().join(config),
                root.path().join(data),
                root.path().join(state),
                root.path().join("cache"),
                root.path().join("tmp"),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let owner = HostOwnerLease::try_acquire(homes("b-config", "shared-data", "c-state")).unwrap();
    assert_eq!(
        HostOwnerLease::try_acquire(homes("a-config", "shared-data", "d-state")).unwrap_err(),
        ServiceHostError::OwnerActive,
    );
    let independent =
        HostOwnerLease::try_acquire(homes("a-config", "other-data", "d-state")).unwrap();
    drop(independent);
    drop(owner);
    HostOwnerLease::try_acquire(homes("a-config", "shared-data", "d-state")).unwrap();
}

#[test]
fn identical_homes_use_one_authority() {
    let root = tempfile::tempdir().unwrap();
    let selected = paths(root.path(), "shared", "shared");
    HostOwnerLease::check_available(&selected).unwrap();
    let first = HostOwnerLease::try_acquire(selected.clone()).unwrap();
    assert_eq!(first.home_authority(), selected.home_authority().unwrap());
    assert_eq!(
        HostOwnerLease::check_available(&selected),
        Err(ServiceHostError::OwnerActive)
    );
    assert_eq!(
        HostOwnerLease::try_acquire(paths(root.path(), "shared", "elsewhere")).unwrap_err(),
        ServiceHostError::OwnerActive,
    );
    drop(first);
    HostOwnerLease::try_acquire(paths(root.path(), "shared", "shared")).unwrap();
}

#[test]
fn readers_cannot_attach_to_the_same_state_with_a_different_config_home() {
    use rsi_api_protocol::{EndpointId, HostEpoch};
    use rsi_service_host::{HostOwnerMetadata, HostOwnerMode};
    let root = tempfile::tempdir().unwrap();
    let selected = paths(root.path(), "config", "state");
    let lease = HostOwnerLease::try_acquire(selected.clone()).unwrap();
    let mut metadata = HostOwnerMetadata::current(
        HostOwnerMode::Embedded,
        "a".repeat(64),
        HostEpoch::generate().unwrap(),
        EndpointId::from_bytes([2; 16]),
        None,
    )
    .unwrap();
    lease.publish(&mut metadata).unwrap();
    assert_eq!(
        metadata.home_authority,
        Some(selected.home_authority().unwrap())
    );
    let other = paths(root.path(), "other-config", "state");
    std::fs::create_dir(root.path().join("other-config")).unwrap();
    assert!(matches!(
        other.read_metadata(),
        Err(ServiceHostError::Invalid(_))
    ));
    let published = metadata.clone();
    metadata.home_authority = Some(other.home_authority().unwrap());
    assert!(matches!(
        lease.publish(&mut metadata),
        Err(ServiceHostError::Invalid(_))
    ));
    assert_eq!(selected.read_metadata().unwrap(), Some(published));
}
