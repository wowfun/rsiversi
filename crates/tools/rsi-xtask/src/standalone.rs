//! Build the working tree with no access to adjacent, unshipped inputs.
use std::{fs, io, path::Path, process::Command};

use crate::architecture;

pub fn run(root: &Path) -> Result<(), String> {
    crate::repository_root::require(root, "verify-standalone")?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let tree = tmp.path().join("source");
    let assets = tmp.path().join("web");
    for rel in architecture::collect_scan_files(root, true)? {
        copy_source(root, &tree, &rel).map_err(|e| format!("{rel}: {e}"))?;
    }
    architecture::run(&tree)?;
    negative_controls(&tree)?;
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    checked(Command::new(npm).current_dir(tree.join("apps/web")).args([
        "ci",
        "--prefer-offline",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
    ]))?;
    checked(
        Command::new("node")
            .current_dir(&tree)
            .arg("apps/web/build.mjs")
            .arg(&assets)
            .env_remove("NODE_PATH"),
    )?;
    let mut errors = Vec::new();
    architecture::check_bundle_dir(&assets, &mut errors)?;
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    checked(
        Command::new("cargo")
            .current_dir(&tree)
            .env("CARGO_INCREMENTAL", "0")
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .args([
                "build",
                "--locked",
                "--features",
                "full",
                "-p",
                "rsi-cli",
                "-p",
                "rsi-desktop",
                "--target-dir",
            ])
            .arg(tmp.path().join("target")),
    )
}

fn copy_source(root: &Path, tree: &Path, rel: &str) -> io::Result<()> {
    if rel
        .split('/')
        .any(|part| matches!(part, ".references" | ".local" | "node_modules" | "target"))
    {
        return Ok(());
    }
    let source = root.join(rel);
    let Some(meta) = source.symlink_metadata().map(Some).or_else(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(e)
        }
    })?
    else {
        return Ok(());
    };
    let dest = tree.join(rel);
    fs::create_dir_all(dest.parent().unwrap())?;
    if meta.is_symlink() {
        // Match a checkout with core.symlinks disabled. Never follow a link out of the copy.
        fs::write(dest, fs::read_link(source)?.as_os_str().as_encoded_bytes())?;
    } else {
        fs::copy(source, dest)?;
    }
    Ok(())
}

fn checked(cmd: &mut Command) -> Result<(), String> {
    let status = cmd.status().map_err(|e| format!("{cmd:?}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd:?} failed with {status}"))
    }
}

fn negative_controls(tree: &Path) -> Result<(), String> {
    let token = tree.join("apps/standalone-probe.css");
    fs::write(&token, ["--ds", "w-probe: 1"].concat()).map_err(|e| e.to_string())?;
    let result = architecture::run(tree);
    fs::remove_file(token).map_err(|e| e.to_string())?;
    if !result.is_err_and(|e| e.contains("standalone-probe.css:1: obsolete retired contract")) {
        return Err("architecture gate failed to detect a planted style token".into());
    }
    let read = tree.join("probe.rs");
    fs::write(
        &read,
        r#"fn main() { let _ = include_str!(".references/standalone-sentinel"); }"#,
    )
    .map_err(|e| e.to_string())?;
    let out = Command::new("rustc")
        .current_dir(tree)
        .args(["--emit=metadata", "probe.rs"])
        .output()
        .map_err(|e| e.to_string())?;
    fs::remove_file(read).map_err(|e| e.to_string())?;
    if out.status.success() || !String::from_utf8_lossy(&out.stderr).contains("standalone-sentinel")
    {
        return Err("compiler did not reject the external include".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_uses_current_source_and_omits_local_and_deleted_files() {
        let inputs = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        for rel in [
            "apps/entry.rs",
            ".references/local",
            ".local/secret",
            "apps/web/node_modules/pkg",
        ] {
            let path = inputs.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "current").unwrap();
            copy_source(inputs.path(), output.path(), rel).unwrap();
            assert_eq!(output.path().join(rel).exists(), rel == "apps/entry.rs");
        }
        copy_source(inputs.path(), output.path(), "deleted").unwrap();
        fs::create_dir(output.path().join("crates")).unwrap();
        negative_controls(output.path()).unwrap();
    }
}
