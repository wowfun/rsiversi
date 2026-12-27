use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::PathBuf;

pub fn runtime() -> PathBuf {
    let uid = fs::metadata("/proc/self").unwrap().uid();
    PathBuf::from(format!("/run/user/{uid}"))
}

/// Reserve the exact service name before allowing the helper to populate it.
pub fn namespace() -> (String, tempfile::TempDir) {
    let family = runtime().join("rsi-ssh");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&family)
        .unwrap();
    assert!(family.symlink_metadata().unwrap().is_dir());
    let mut random = [0; 16];
    getrandom::fill(&mut random).unwrap();
    let service = hex::encode(random);
    let directory = tempfile::Builder::new()
        .prefix(&service)
        .rand_bytes(0)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(family)
        .unwrap();
    (service, directory)
}
