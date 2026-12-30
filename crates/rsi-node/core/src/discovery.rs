//! Automatic Local selection from an immutable startup search path.
use super::{
    Arc, NODE_PROBE_TIMEOUT, NodeRuntime, NodeRuntimeConfiguration, Path, PathBuf, check_executable,
};
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// Paths captured before any Tool is prepared. Search itself is lazy.
#[derive(Debug)]
pub struct StartupPath {
    directories: Vec<PathBuf>,
    temporary: PathBuf,
    #[cfg(windows)]
    environment: Vec<(String, String)>,
}

/// A successful probe retains both sides of a possible executable link.
#[derive(Debug)]
pub struct DiscoveredNode {
    directory: PathBuf,
    runtime: NodeRuntime,
}

impl DiscoveredNode {
    /// Reuse the probe for a caller's current workspace set.
    ///
    /// # Errors
    /// Fails if the selected directory or executable is now inside a workspace.
    pub fn configuration(
        &self,
        roots: &[PathBuf],
        primary: &Path,
    ) -> Result<&NodeRuntimeConfiguration, String> {
        if std::iter::once(primary)
            .chain(roots.iter().map(PathBuf::as_path))
            .any(|root| {
                self.directory.starts_with(root) || self.runtime.executable().starts_with(root)
            })
        {
            return Err("Node runtime is inside an active workspace".into());
        }
        Ok(self.runtime.configuration())
    }
}

fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    let path = path.canonicalize()?;
    #[cfg(windows)]
    let path = rsi_workspace_path::canonical_native_path(path);
    Ok(path)
}

impl StartupPath {
    /// Snapshot absolute search entries and the operator's temporary home.
    pub fn capture(temporary: &Path) -> Self {
        Self::new(temporary, &std::env::var_os("PATH").unwrap_or_default())
    }

    /// Accept an explicit host-owned search path without reading PATH.
    pub fn new(temporary: &Path, search: &OsStr) -> Self {
        Self {
            directories: std::env::split_paths(search)
                .filter(|p| p.is_absolute())
                .collect(),
            temporary: temporary.to_owned(),
            #[cfg(windows)]
            environment: ["SystemRoot", "WINDIR"]
                .into_iter()
                .filter_map(|key| std::env::var(key).ok().map(|v| (key.into(), v)))
                .collect(),
        }
    }

    fn candidate(&self, mut excluded: Vec<PathBuf>) -> Result<(PathBuf, PathBuf), String> {
        match canonical(&self.temporary) {
            Ok(root) => excluded.push(root),
            // A missing scratch tree cannot contain an existing candidate.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot resolve temporary home: {e}")),
        }
        let outside = |path: &Path| !excluded.iter().any(|root| path.starts_with(root));
        for entry in &self.directories {
            let Ok(dir) = canonical(entry) else { continue };
            if !outside(&dir) {
                continue;
            }
            #[cfg(unix)]
            {
                let Ok(meta) = dir.metadata() else { continue };
                if meta.mode() & 0o022 != 0 && !(meta.uid() == 0 && meta.mode() & 0o1000 != 0) {
                    continue;
                }
            }
            let Ok(node) = canonical(&dir.join(if cfg!(windows) { "node.exe" } else { "node" }))
            else {
                continue;
            };
            if !outside(&node) {
                continue;
            }
            let Ok(meta) = node.metadata() else { continue };
            #[cfg(unix)]
            if meta.uid() != 0 && meta.uid() != rustix::process::geteuid().as_raw() {
                continue;
            }
            if check_executable(&node, &meta).is_ok() {
                return Ok((dir, node));
            }
        }
        Err(
            "Install Node.js 22.18 or newer outside the workspace or configure a Node runtime"
                .into(),
        )
    }

    /// Select and probe once. The caller owns sharing, retry and retirement.
    ///
    /// # Errors
    /// Fails if the search cannot run, finds no eligible binary, or its
    /// first eligible candidate fails the bounded compatibility probe.
    pub async fn discover(
        self: Arc<Self>,
        excluded: Vec<PathBuf>,
    ) -> Result<DiscoveredNode, String> {
        #[cfg(windows)]
        let environment = self.environment.clone();
        let (directory, node) = tokio::task::spawn_blocking(move || self.candidate(excluded))
            .await
            .map_err(|e| e.to_string())??;
        let configuration = NodeRuntimeConfiguration {
            node,
            #[cfg(unix)]
            environment: Vec::new(),
            #[cfg(windows)]
            environment,
        };
        let runtime = NodeRuntime::probe(configuration, NODE_PROBE_TIMEOUT).await?;
        Ok(DiscoveredNode { directory, runtime })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn absolute_search_excludes_workspace_scratch_links_and_writable_directories() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let workspace = root.join("projects/ws");
        let private = workspace.join("bin");
        let tmp = root.join("tmp");
        let tools = root.join("tools/bin");
        let unsafe_dir = root.join("group");
        let symlink_dir = root.join("linked");
        for dir in [&private, &tmp, &tools, &unsafe_dir, &symlink_dir] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
            if dir != &symlink_dir {
                fs::write(dir.join("node"), b"").unwrap();
                fs::set_permissions(dir.join("node"), Permissions::from_mode(0o755)).unwrap();
            }
        }
        symlink(private.join("node"), symlink_dir.join("node")).unwrap();
        symlink(&private, root.join("alias")).unwrap();
        fs::set_permissions(&unsafe_dir, Permissions::from_mode(0o775)).unwrap();
        let path = std::env::join_paths([
            Path::new(""),
            Path::new("."),
            Path::new("bin"),
            &private,
            &root.join("alias"),
            &tmp,
            &symlink_dir,
            &unsafe_dir,
            &tools,
        ])
        .unwrap();
        let search = StartupPath::new(&tmp, &path);
        assert_eq!(search.directories.len(), 6);
        let (_, node) = search.candidate(vec![workspace.clone()]).unwrap();
        assert_eq!(node, tools.join("node"));
        assert!(search.candidate(vec![workspace, tools]).is_err());
    }
}
