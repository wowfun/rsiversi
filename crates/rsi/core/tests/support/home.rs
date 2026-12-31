use rsi_host::HostPaths;

/// Canonicalize the parent once so profile, package and workspace paths share
/// the native spelling accepted by each owner, including Windows drive roots.
pub fn isolated() -> (tempfile::TempDir, HostPaths) {
    let parent =
        rsi_workspace_protocol::canonical_native_path(std::env::temp_dir().canonicalize().unwrap());
    let temp = tempfile::tempdir_in(parent).unwrap();
    let root = temp.path();
    let paths = HostPaths::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
    )
    .unwrap();
    (temp, paths)
}
