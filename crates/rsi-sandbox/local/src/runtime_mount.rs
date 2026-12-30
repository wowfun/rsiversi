//! Restore only runtime identities hidden by the private tmpfs.
use rsi_sandbox::{Result, SandboxError};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

fn owned(meta: &std::fs::Metadata) -> bool {
    meta.uid() == 0 || meta.uid() == rustix::process::geteuid().as_raw()
}

fn temporary(path: &Path) -> bool {
    path.starts_with("/tmp") && path != Path::new("/tmp")
}

pub(super) fn current(installation: Option<&Path>) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    if !temporary(&exe) {
        return None;
    }
    use std::io::Read;
    // The kernel may report unrelated mounts with non-UTF8 paths. Only
    // complete records can identify a runtime. A miss still restores the executable.
    let mut bytes = Vec::new();
    if let Ok(mounts) = std::fs::File::open("/proc/self/mountinfo") {
        let _ = mounts.take(4 * 1024 * 1024).read_to_end(&mut bytes);
    }
    let complete = bytes.iter().rposition(|b| *b == b'\n').unwrap_or(0);
    let mounts = String::from_utf8_lossy(&bytes[..complete]);
    runtime(&exe, installation, &mounts)
}

fn runtime(exe: &Path, installation: Option<&Path>, mounts: &str) -> Option<PathBuf> {
    let meta = exe.symlink_metadata().ok()?;
    if !meta.is_file() || !owned(&meta) || !temporary(exe) {
        return None;
    }
    let images = mounts.lines().filter_map(|line| {
        let (fields, filesystem) = line.split_once(" - ")?;
        let kind = filesystem.split_ascii_whitespace().next()?;
        if !matches!(kind, "squashfs" | "fuse" | "fuseblk") && !kind.starts_with("fuse.") {
            return None;
        }
        let path = fields.split_ascii_whitespace().nth(4)?;
        if !path.starts_with("/tmp/") {
            return None;
        }
        Some(PathBuf::from(
            path.replace(r"\040", " ")
                .replace(r"\011", "\t")
                .replace(r"\012", "\n")
                .replace(r"\134", "\\"),
        ))
    });
    // A directory bind already makes its executable visible.
    installation
        .map(Path::to_owned)
        .into_iter()
        .chain(images)
        .filter(|root| {
            temporary(root)
                && exe.starts_with(root)
                && root
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && owned(&m))
        })
        .min_by_key(|root| root.as_os_str().len())
        .or_else(|| Some(exe.to_owned()))
}

pub(super) fn append(
    args: &mut Vec<OsString>,
    runtime: Option<&Path>,
    program: &Path,
    workspace: &Path,
    extras: &[PathBuf],
) -> Result<()> {
    let mut bind = |path: &Path| args.extend(["--ro-bind".into(), path.into(), path.into()]);
    if let Some(root) = runtime {
        bind(root);
    }
    if temporary(program)
        && !program.starts_with(workspace)
        && !extras.iter().any(|root| program.starts_with(root))
        && !runtime.is_some_and(|root| program.starts_with(root))
    {
        if !program
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && owned(&m))
            || !program.canonicalize().is_ok_and(|path| path == program)
        {
            return Err(SandboxError::InvalidInput(
                "temporary program must be a direct executable owned by the effective user or root"
                    .into(),
            ));
        }
        bind(program);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_identified_runtime_roots_cover_the_running_executable() {
        let temporary = tempfile::tempdir_in("/tmp").unwrap();
        let root = temporary.path().join("an image");
        let sibling = temporary.path().join("unrelated");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&sibling).unwrap();
        let exe = root.join("rsi");
        fs::write(&exe, "").unwrap();
        let mounts = format!(
            "21 20 0:50 / {} ro - fuse.AppImage image ro",
            root.to_str().unwrap().replace(' ', r"\040")
        );
        assert_eq!(runtime(&exe, Some(&sibling), ""), Some(exe.clone()));
        assert_eq!(
            runtime(&exe, Some(Path::new("/tmp")), ""),
            Some(exe.clone())
        );
        assert_eq!(
            runtime(&exe, None, &mounts.replace("fuse.AppImage", "tmpfs")),
            Some(exe.clone())
        );
        assert_eq!(runtime(&exe, None, &mounts), Some(root.clone()));
        assert_eq!(runtime(&exe, Some(&root), ""), Some(root));
    }

    #[test]
    #[ignore = "requires Linux user namespaces and Bubblewrap"]
    fn private_scratch_restores_runtime_then_workspace_but_no_sibling() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = tempfile::tempdir_in("/tmp").unwrap();
        let root = temporary.path().join("runtime");
        let workspace = temporary.path().join("workspace");
        let secret = temporary.path().join("unrelated-secret");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&workspace).unwrap();
        let exe = root.join("program");
        let resource = root.join("data");
        fs::write(&resource, "OK").unwrap();
        fs::write(&secret, "private").unwrap();
        fs::write(
            &exe,
            "#!/bin/sh\nset -eu\ntest ! -e \"$1\"\ntest ! -w \"$2\"\ncat \"$2\" > \"$3/result\"\n",
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let mount = runtime(&exe, Some(&root), "").unwrap();
        let mut args = crate::bubblewrap_prefix(false);
        append(&mut args, Some(&mount), &exe, &workspace, &[]).unwrap();
        let result = std::process::Command::new("bwrap")
            .args(args)
            .arg("--bind")
            .arg(&workspace)
            .arg(&workspace)
            .arg("--")
            .arg(&exe)
            .arg(&secret)
            .arg(&resource)
            .arg(&workspace)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_to_string(workspace.join("result")).unwrap(), "OK");
    }
}
