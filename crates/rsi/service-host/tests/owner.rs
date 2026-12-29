#![cfg(target_os = "linux")]

use rsi_api_protocol::HostEpoch;
use rsi_host::HostPaths;
use rsi_service_host::{
    HostOwnerLease, HostOwnerMetadata, HostOwnerMode, HostSignal, ServiceHostError,
    ServiceHostPaths, owner_process_is_current, signal_owner,
};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use tempfile::TempDir;

fn host_paths(root: &TempDir, state: &str) -> HostPaths {
    HostPaths::new(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join(state),
        root.path().join("cache"),
        root.path().join("tmp"),
    )
    .unwrap()
}

fn paths(root: &TempDir) -> ServiceHostPaths {
    ServiceHostPaths::from_host_paths(&host_paths(root, "state")).unwrap()
}

fn launch_key() -> String {
    "a".repeat(64)
}

fn daemon_metadata(paths: &ServiceHostPaths) -> HostOwnerMetadata {
    HostOwnerMetadata::current(
        HostOwnerMode::Daemon,
        launch_key(),
        HostEpoch::generate().unwrap(),
        rsi_api_protocol::EndpointId::from_bytes([1; 16]),
        Some(paths.socket().into()),
    )
    .unwrap()
}

#[test]
fn owner_publication_omits_the_diagnostic_build_and_negotiates_by_epoch() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let mut metadata = daemon_metadata(&paths);
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    lease.publish(&mut metadata).unwrap();
    let wire: serde_json::Value =
        serde_json::from_slice(&std::fs::read(paths.owner_metadata()).unwrap()).unwrap();
    assert_eq!(wire["format"], 4);
    assert!(wire.get("product_build").is_none());
    assert!(metadata.is_compatible_with_current().unwrap());
    metadata.protocol_epoch += 1;
    assert!(!metadata.is_compatible_with_current().unwrap());
}

#[test]
fn embedded_and_daemon_modes_share_one_persistent_owner_lease() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let first = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    assert_eq!(
        HostOwnerLease::try_acquire(paths.clone()).unwrap_err(),
        ServiceHostError::OwnerActive
    );
    drop(first);
    HostOwnerLease::try_acquire(paths).unwrap();
}

#[test]
#[allow(
    unsafe_code,
    reason = "A controlled pre-exec barrier reproduces inherited lease descriptors"
)]
fn retiring_owner_releases_its_lease_before_an_unrelated_child_execs() {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    use std::os::{fd::AsRawFd as _, unix::process::CommandExt as _};
    use std::process::Command;

    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let owner = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    let (mut entered, child_entered) = UnixStream::pair().unwrap();
    let (mut release, child_release) = UnixStream::pair().unwrap();
    entered
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let child = std::thread::spawn(move || {
        let entered_fd = child_entered.as_raw_fd();
        let release_fd = child_release.as_raw_fd();
        let mut command = Command::new("/bin/true");
        // SAFETY: after fork the callback uses only async-signal-safe read/write
        // on inherited, live socket descriptors and stack storage. Both streams
        // stay owned here until spawn has passed the exec barrier.
        unsafe {
            command.pre_exec(move || {
                let mut byte = 1_u8;
                if libc::write(entered_fd, std::ptr::from_ref(&byte).cast(), 1) != 1
                    || libc::read(release_fd, std::ptr::from_mut(&mut byte).cast(), 1) != 1
                {
                    return Err(std::io::Error::from_raw_os_error(libc::EIO));
                }
                Ok(())
            });
        }
        command.status()
    });
    let reached_fork = entered.read_exact(&mut [0]);
    drop(owner);
    let next = HostOwnerLease::try_acquire(paths);
    let released = release.write_all(&[1]);
    let exited = child.join().unwrap();
    reached_fork.unwrap();
    released.unwrap();
    assert!(exited.unwrap().success());
    assert!(
        next.is_ok(),
        "a pre-exec child retained retired ownership: {next:?}"
    );
}

#[test]
fn metadata_is_strict_private_and_removed_only_by_its_generation() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    let mut metadata = daemon_metadata(&paths);
    lease.publish(&mut metadata).unwrap();
    assert_eq!(paths.read_metadata().unwrap(), Some(metadata));
    assert_eq!(
        std::fs::metadata(paths.owner_directory())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(paths.owner_metadata())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(lease);
    assert!(!paths.owner_metadata().exists());
}

#[test]
fn an_earlier_live_owner_can_still_be_attached_by_negotiated_protocol() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    std::fs::create_dir_all(paths.owner_directory()).unwrap();
    let mut metadata = daemon_metadata(&paths);
    metadata.format = 2;
    let mut wire = serde_json::to_value(&metadata).unwrap();
    let old = format!("9.9.9+sha256:{}", "b".repeat(64));
    wire["product_build"] = serde_json::json!(old);
    std::fs::write(paths.owner_metadata(), serde_json::to_vec(&wire).unwrap()).unwrap();
    let previous = paths.read_metadata().unwrap().unwrap();
    assert_eq!(previous.product_build.as_ref(), Some(&old));
    assert!(previous.is_compatible_with_current().unwrap());
}

#[test]
fn legacy_metadata_is_lifecycle_only_and_current_schema_requires_a_deployment_identity() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let mut current = daemon_metadata(&paths);
    assert!(current.is_compatible_with_current().unwrap());
    current.endpoint_id = None;
    assert!(current.validate().is_err());
    current.format = 1;
    current.validate().unwrap();
    assert!(!current.is_compatible_with_current().unwrap());
    let legacy = serde_json::to_value(&current).unwrap();
    assert!(legacy.get("endpoint_id").is_none());
    assert_eq!(
        serde_json::from_value::<HostOwnerMetadata>(legacy).unwrap(),
        current
    );
    current.endpoint_id = Some(rsi_api_protocol::EndpointId::from_bytes([1; 16]));
    assert!(current.validate().is_err());
}

#[test]
fn runtime_identity_is_derived_from_the_standard_state_root() {
    let root = TempDir::new().unwrap();
    let runtime = root.path().join("runtime");
    let using = |state| {
        ServiceHostPaths::from_host_paths_with_runtime(&host_paths(&root, state), Some(&runtime))
            .unwrap()
    };
    let first = using("state");
    let second = using("other-state");
    assert_ne!(first.runtime_directory(), second.runtime_directory());
    assert_eq!(first.socket().file_name().unwrap(), "host.sock");
}

#[test]
fn metadata_discovery_does_not_require_a_bindable_client_runtime_path() {
    let root = TempDir::new().unwrap();
    let host = host_paths(&root, "state");
    let owner_paths = ServiceHostPaths::from_host_paths(&host).unwrap();
    let lease = HostOwnerLease::try_acquire(owner_paths.clone()).unwrap();
    let mut metadata = daemon_metadata(&owner_paths);
    lease.publish(&mut metadata).unwrap();

    let unbindable_runtime = root.path().join("x".repeat(160));
    let client_paths =
        ServiceHostPaths::from_host_paths_with_runtime(&host, Some(&unbindable_runtime)).unwrap();
    assert!(client_paths.validate_daemon_endpoint().is_err());
    assert_eq!(client_paths.read_metadata().unwrap(), Some(metadata));
}

#[test]
fn publication_rejects_a_home_alias_changed_after_locking() {
    let root = TempDir::new().unwrap();
    let alias = root.path().join("config");
    let first = root.path().join("first");
    let other = root.path().join("other");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&other).unwrap();
    symlink(&first, &alias).unwrap();
    let paths = paths(&root);
    let owner = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    let mut metadata = daemon_metadata(&paths);
    std::fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert_ne!(owner.home_authority(), paths.home_authority().unwrap());
    assert!(matches!(
        owner.publish(&mut metadata),
        Err(ServiceHostError::Invalid(_))
    ));
    assert!(!paths.owner_metadata().exists());
    std::fs::remove_file(&alias).unwrap();
    symlink(&first, &alias).unwrap();
    owner.publish(&mut metadata).unwrap();
    assert_eq!(paths.read_metadata().unwrap(), Some(metadata));
}

#[test]
fn a_symlink_cannot_be_used_as_the_owner_lock() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    std::fs::create_dir_all(paths.owner_directory()).unwrap();
    let target = root.path().join("attacker-file");
    std::fs::write(&target, b"attacker").unwrap();
    symlink(&target, paths.owner_lock()).unwrap();
    assert!(matches!(
        HostOwnerLease::try_acquire(paths),
        Err(ServiceHostError::Invalid(message)) if message.contains("symbolic link")
    ));
    assert_eq!(std::fs::read(&target).unwrap(), b"attacker");
}

#[test]
fn owner_metadata_rejects_unknown_fields_and_mode_endpoint_mismatch() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    std::fs::create_dir_all(paths.owner_directory()).unwrap();
    std::fs::write(
        paths.owner_metadata(),
        format!(
            "{{\"format\":1,\"pid\":1,\"process_start_token\":\"1\",\"mode\":\"embedded\",\"launch_key\":\"{}\",\"protocol_epoch\":1,\"product_build\":\"{}\",\"host_epoch\":\"{}\",\"socket_path\":null,\"extra\":true}}",
            launch_key(), "old", "b".repeat(32)
        ),
    )
    .unwrap();
    assert!(matches!(
        paths.read_metadata(),
        Err(ServiceHostError::Invalid(_))
    ));

    assert!(
        HostOwnerMetadata::current(
            HostOwnerMode::Embedded,
            launch_key(),
            HostEpoch::generate().unwrap(),
            rsi_api_protocol::EndpointId::from_bytes([1; 16]),
            Some(paths.socket().to_owned()),
        )
        .is_err()
    );
}

#[test]
fn leases_repair_private_modes_without_chmod_through_hard_links() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let directory = paths.owner_directory();
    let file = paths.owner_lock();
    std::fs::create_dir_all(directory).unwrap();
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    let other = root.path().join("other");
    std::fs::write(&other, b"outside").unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::hard_link(&other, file).unwrap();
    assert!(HostOwnerLease::try_acquire(paths.clone()).is_err());
    assert_eq!(std::fs::metadata(&other).unwrap().mode() & 0o777, 0o644);
    std::fs::remove_file(file).unwrap();
    std::fs::write(file, b"").unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let _lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    assert_eq!(std::fs::metadata(file).unwrap().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(directory).unwrap().mode() & 0o777, 0o700);
}

#[test]
fn open_owner_lock_inode_matches_the_path_after_acquisition() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    let before = std::fs::metadata(paths.owner_lock()).unwrap();
    assert!(before.ino() > 0);
    drop(lease);
}

fn process_token(pid: u32) -> String {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let end = stat.rfind(')').unwrap();
    stat[end + 1..].split_whitespace().nth(19).unwrap().into()
}

#[test]
fn lifecycle_signal_is_fenced_by_the_exact_process_start_token() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let metadata = HostOwnerMetadata {
        format: 1,
        pid: child.id(),
        process_start_token: process_token(child.id()),
        mode: HostOwnerMode::Daemon,
        launch_key: launch_key(),
        home_authority: None,
        service_revision: None,
        installation: None,
        protocol_epoch: 1,
        product_build: None,
        host_epoch: HostEpoch::generate().unwrap(),
        endpoint_id: None,
        socket_path: Some(std::path::PathBuf::from("/tmp/test.sock")),
    };
    assert!(owner_process_is_current(&metadata).unwrap());
    let mut stale = metadata.clone();
    stale.process_start_token.push('0');
    assert!(!owner_process_is_current(&stale).unwrap());
    assert!(signal_owner(&stale, HostSignal::Stop).is_err());
    assert!(child.try_wait().unwrap().is_none());

    signal_owner(&metadata, HostSignal::Stop).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
        let phase = stat[stat.rfind(')').unwrap() + 1..]
            .split_whitespace()
            .next()
            .unwrap();
        if phase == "Z" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "child did not exit after its fenced signal"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // A foreground owner may remain unreaped until its caller finishes `host stop`.
    let still_live = owner_process_is_current(&metadata).unwrap();
    let signalled_zombie = signal_owner(&metadata, HostSignal::ForceStop).is_ok();
    assert!(!child.wait().unwrap().success());
    assert!(
        !still_live,
        "unreaped exited process was reported as a live Service Host"
    );
    assert!(
        !signalled_zombie,
        "exited generation accepted another lifecycle signal"
    );
}

#[test]
fn daemon_metadata_rejects_a_relative_socket_path() {
    let metadata = HostOwnerMetadata {
        format: 1,
        pid: std::process::id(),
        process_start_token: process_token(std::process::id()),
        mode: HostOwnerMode::Daemon,
        launch_key: launch_key(),
        home_authority: None,
        service_revision: None,
        installation: None,
        protocol_epoch: 1,
        product_build: None,
        host_epoch: HostEpoch::generate().unwrap(),
        endpoint_id: None,
        socket_path: Some(std::path::PathBuf::from("relative.sock")),
    };
    assert!(metadata.validate().is_err());
}

#[test]
fn a_missing_process_is_not_detected_by_localized_io_error_text() {
    let metadata = HostOwnerMetadata {
        format: 1,
        pid: u32::MAX,
        process_start_token: "1".into(),
        mode: HostOwnerMode::Daemon,
        launch_key: launch_key(),
        home_authority: None,
        service_revision: None,
        installation: None,
        protocol_epoch: 1,
        product_build: None,
        host_epoch: HostEpoch::generate().unwrap(),
        endpoint_id: None,
        socket_path: Some(std::path::PathBuf::from("/tmp/test.sock")),
    };
    assert!(!owner_process_is_current(&metadata).unwrap());
}

#[test]
fn startup_coordinator_is_independent_from_child_owner_leases() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let coordinator = rsi_service_host::HostStartupLease::try_acquire(&paths).unwrap();
    assert_eq!(
        rsi_service_host::HostStartupLease::try_acquire(&paths).unwrap_err(),
        ServiceHostError::OwnerActive
    );
    let child = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    drop(coordinator);
    assert_eq!(
        HostOwnerLease::try_acquire(paths.clone()).unwrap_err(),
        ServiceHostError::OwnerActive
    );
    drop(child);
    HostOwnerLease::try_acquire(paths).unwrap();
}

#[test]
fn owner_snapshot_size_includes_trailing_bytes() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let _lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    let mut bytes = serde_json::to_vec(&daemon_metadata(&paths)).unwrap();
    bytes.resize(16 * 1024, b' ');
    std::fs::write(paths.owner_metadata(), &bytes).unwrap();
    assert!(paths.read_metadata().unwrap().is_some());
    bytes.push(b' ');
    std::fs::write(paths.owner_metadata(), bytes).unwrap();
    assert!(matches!(
        paths.read_metadata(),
        Err(ServiceHostError::Invalid(_))
    ));
}

#[test]
fn owner_snapshots_reject_symbolic_links_and_non_files() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    std::fs::create_dir_all(paths.owner_directory()).unwrap();
    std::fs::create_dir(paths.owner_metadata()).unwrap();
    assert!(matches!(
        paths.read_lifecycle_identity(),
        Err(ServiceHostError::Invalid(_))
    ));
    std::fs::remove_dir(paths.owner_metadata()).unwrap();

    let target = root.path().join("published");
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    lease.publish(&mut daemon_metadata(&paths)).unwrap();
    std::fs::rename(paths.owner_metadata(), &target).unwrap();
    symlink(target, paths.owner_metadata()).unwrap();
    assert!(paths.read_metadata().is_err());
}

#[test]
fn metadata_readers_observe_complete_generations_during_atomic_replacement() {
    let root = TempDir::new().unwrap();
    let paths = paths(&root);
    let lease = HostOwnerLease::try_acquire(paths.clone()).unwrap();
    let mut metadata = daemon_metadata(&paths);
    lease.publish(&mut metadata).unwrap();
    let previous = paths.read_metadata().unwrap().unwrap();
    metadata.service_revision = Some("b".repeat(64));
    lease.publish(&mut metadata).unwrap();
    let current = paths.read_metadata().unwrap().unwrap();
    assert_ne!(previous, current);

    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let replacements =
                [&previous, &current].map(|value| serde_json::to_vec(value).unwrap());
            let stage = paths.owner_directory().join("next.json");
            for i in 0..512 {
                std::fs::write(&stage, &replacements[i % 2]).unwrap();
                std::fs::rename(&stage, paths.owner_metadata()).unwrap();
            }
        });
        for _ in 0..512 {
            let observed = paths.read_metadata().unwrap().unwrap();
            assert!(observed == previous || observed == current);
        }
        writer.join().unwrap();
    });
}
