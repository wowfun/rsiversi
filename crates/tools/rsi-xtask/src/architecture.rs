//! Source ownership checks, including maintained standalone Cargo workspaces.
use std::{fs, path::Path};

pub fn run(root: &Path) -> Result<(), String> {
    crate::require_repository_root(root)?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let apps = root
        .join("apps")
        .canonicalize()
        .map_err(|error| format!("{}: {error}", root.join("apps").display()))?;
    if !apps.starts_with(&root) {
        return Err("application root escapes repository".into());
    }
    let mut errors = Vec::new();
    let mut manifests = Vec::new();
    visit(
        &root.join("crates"),
        &root,
        &mut std::collections::BTreeSet::new(),
        &mut manifests,
        &mut errors,
    );
    for manifest in manifests {
        if let Err(error) = check_manifest(&root, &apps, &manifest, &mut errors) {
            errors.push(error);
        }
    }
    check_external_coupling(&root, &mut errors)?;
    errors.sort();
    errors.dedup();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("verify-architecture:\n{}", errors.join("\n")))
    }
}

const COUPLING_ALLOWLIST: &[&str] = &[
    "apps/web/THIRD_PARTY_NOTICES.md",
    "fixtures/rsi/parity-bench/run.py",
    "fixtures/rsi/parity-bench/shell-process.mjs",
];

fn is_coupling_exempt(rel_path: &str) -> bool {
    rel_path == "Cargo.lock"
        || rel_path == "crates/tools/rsi-xtask/src/architecture.rs"
        || rel_path.starts_with(".agents/notes/")
        || COUPLING_ALLOWLIST.contains(&rel_path)
}

fn contains_forbidden_coupling_token(text: &str) -> Option<&'static str> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut prev_was_deepseek = false;

    while i < len {
        if !bytes[i].is_ascii_alphanumeric() {
            if !matches!(bytes[i], b'-' | b'_' | b' ' | b'\t' | b'/' | b'.') {
                prev_was_deepseek = false;
            }
            i += 1;
            continue;
        }
        let start = i;
        if bytes[i].is_ascii_digit() {
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            prev_was_deepseek = false;
            continue;
        }
        if bytes[i].is_ascii_uppercase() {
            i += 1;
            if i < len && bytes[i].is_ascii_uppercase() {
                while i < len && bytes[i].is_ascii_uppercase() {
                    if i + 1 < len && bytes[i + 1].is_ascii_lowercase() {
                        break;
                    }
                    i += 1;
                }
            } else {
                while i < len && bytes[i].is_ascii_lowercase() {
                    i += 1;
                }
            }
        } else {
            while i < len && bytes[i].is_ascii_lowercase() {
                i += 1;
            }
        }
        let word = &bytes[start..i];
        if word.eq_ignore_ascii_case(b"dsh") {
            return Some("dsh");
        }
        if word.eq_ignore_ascii_case(b"cordis") {
            return Some("cordis");
        }
        if prev_was_deepseek && word.eq_ignore_ascii_case(b"harness") {
            return Some("deepseek-harness");
        }
        prev_was_deepseek = word.eq_ignore_ascii_case(b"deepseek")
            || (word.eq_ignore_ascii_case(b"seek")
                && start >= 4
                && bytes[start - 4..start].eq_ignore_ascii_case(b"deep"));
    }
    None
}

fn walk_plain(base: &Path, current: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for entry in fs::read_dir(current).map_err(|e| format!("{}: {e}", current.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some("target" | "node_modules" | ".git" | ".local" | ".references")
        ) {
            continue;
        }
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_dir() {
            walk_plain(base, &path, out)?;
        } else if kind.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

pub(super) fn collect_scan_files(root: &Path, additions: bool) -> Result<Vec<String>, String> {
    if root.join(".git").exists() {
        let mut git = std::process::Command::new("git");
        git.arg("-C").arg(root).args(["ls-files", "-z", "--cached"]);
        if additions {
            git.args(["--others", "--exclude-standard"]);
        }
        let output = git.output().map_err(|e| format!("git ls-files: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "git ls-files failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        return output
            .stdout
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|raw| {
                std::str::from_utf8(raw)
                    .map(|s| s.replace('\\', "/"))
                    .map_err(|e| e.to_string())
            })
            .collect();
    }

    let mut out = Vec::new();
    walk_plain(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

fn has_extension(path: &str, extensions: &[&str]) -> bool {
    Path::new(path).extension().is_some_and(|ext| {
        extensions
            .iter()
            .any(|&candidate| ext.eq_ignore_ascii_case(candidate))
    })
}

fn is_binary_asset_path(rel_path: &str) -> bool {
    has_extension(
        rel_path,
        &[
            "png", "ico", "icns", "webp", "jpg", "jpeg", "gif", "woff", "woff2", "ttf", "otf",
            "gz", "spv", "bin", "pdf", "sqlite3",
        ],
    )
}

fn contains_retired_shipped_token(rel_path: &str, text: &mut str) -> Option<(usize, &'static str)> {
    if !["apps/", "crates/", "docs/", "schemas/"]
        .iter()
        .any(|prefix| rel_path.starts_with(prefix))
    {
        return None;
    }
    text.make_ascii_lowercase();
    text.lines().enumerate().find_map(|(index, line)| {
        [
            "--dsw-",
            "x-dsh-",
            "dsh-resource://",
            "/api/remote.mux",
            "typert",
        ]
        .into_iter()
        .find(|token| line.contains(token))
        .map(|token| (index + 1, token))
    })
}

const MAX_ARCHITECTURE_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUNDLE_SCAN_BYTES: u64 = 32 * 1024 * 1024;

fn is_code_source_path(rel_path: &str) -> bool {
    has_extension(rel_path, &["py", "js", "mjs", "cjs", "ts", "tsx", "rs"])
}

// Only the two launchers may name the external checkout in literals. Preserve
// line breaks so diagnostics point at code inside nested interpolations too.
fn strip_strings_and_comments(rel_path: &str, bytes: &mut [u8]) {
    let python = has_extension(rel_path, &["py"]);
    let mut templates: Vec<(u8, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let start = i;
        if (python && rest[0] == b'#') || (!python && rest.starts_with(b"//")) {
            i += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        } else if !python && rest.starts_with(b"/*") {
            i += rest[2..]
                .windows(2)
                .position(|s| s == b"*/")
                .map_or(rest.len(), |n| n + 4);
        } else {
            let (quote, width, interpolate) = match rest[0] {
                q @ (b'"' | b'\'' | b'`') => {
                    let triple = python && rest.starts_with(&[q; 3]);
                    let prefix = &bytes[i.saturating_sub(2)..i];
                    let formatted = python
                        && (prefix.last().is_some_and(|c| c.eq_ignore_ascii_case(&b'f'))
                            || prefix.eq_ignore_ascii_case(b"fr"));
                    let width = if triple { 3 } else { 1 };
                    i += width;
                    (q, width, formatted || q == b'`')
                }
                b'}' if templates.last().is_some_and(|entry| entry.2 == 1) => {
                    let (quote, width, _) = templates.pop().expect("open interpolation");
                    i += 1;
                    (quote, width, true)
                }
                b => {
                    if let Some((_, _, depth)) = templates.last_mut() {
                        match b {
                            b'{' => *depth += 1,
                            b'}' => *depth -= 1,
                            _ => {}
                        }
                    }
                    i += 1;
                    continue;
                }
            };
            while i < bytes.len() {
                let tail = &bytes[i..];
                if tail.starts_with(&[quote; 3][..width]) {
                    i += width;
                    break;
                }
                let escaped = tail[0] == b'\\' && tail.len() > 1 && (!python || tail[1] != b'{');
                if escaped || (interpolate && python && tail.starts_with(b"{{")) {
                    i += 2;
                } else if interpolate && tail.starts_with(if python { b"{" } else { b"${" }) {
                    templates.push((quote, width, 1));
                    i += if python { 1 } else { 2 };
                    break;
                } else {
                    i += 1;
                }
            }
        }
        for byte in &mut bytes[start..i] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
}

fn check_external_coupling(root: &Path, errors: &mut Vec<String>) -> Result<(), String> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    for rel in collect_scan_files(root, false)? {
        let allowlisted_code =
            COUPLING_ALLOWLIST.contains(&rel.as_str()) && is_code_source_path(&rel);
        if is_coupling_exempt(&rel) && !allowlisted_code {
            continue;
        }
        let full = root.join(&rel);
        let metadata = match fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{rel}: failed to inspect tracked path: {error}")),
        };
        if let Some(token) = contains_forbidden_coupling_token(&rel) {
            errors.push(format!(
                "{rel}: path contains unallowlisted external coupling token `{token}`"
            ));
            continue;
        }
        if is_binary_asset_path(&rel) {
            continue;
        }
        bytes.clear();
        if metadata.is_symlink() {
            let target = fs::read_link(&full)
                .map_err(|e| format!("{rel}: failed to read tracked link: {e}"))?;
            bytes.extend_from_slice(target.as_os_str().as_encoded_bytes());
        } else {
            let file = fs::File::open(&full).map_err(|e| {
                format!("{rel}: failed to open tracked file for architecture scan: {e}")
            })?;
            file.take(MAX_ARCHITECTURE_SCAN_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| {
                    format!("{rel}: failed to read tracked file for architecture scan: {e}")
                })?;
        }
        if bytes.len() as u64 > MAX_ARCHITECTURE_SCAN_BYTES {
            errors.push(format!(
                "{rel}: tracked text source exceeds 4 MiB architecture scan ceiling"
            ));
            continue;
        }
        if bytes.contains(&0) {
            continue;
        }
        if allowlisted_code {
            strip_strings_and_comments(&rel, &mut bytes);
        }
        let Ok(content) = std::str::from_utf8_mut(&mut bytes) else {
            continue;
        };
        if let Some((line, token)) = content.lines().enumerate().find_map(|(index, text)| {
            contains_forbidden_coupling_token(text).map(|token| (index + 1, token))
        }) {
            let message = if allowlisted_code {
                "allowlisted source declares forbidden identifier token"
            } else {
                "unallowlisted external coupling token"
            };
            errors.push(format!("{rel}:{line}: {message} `{token}`"));
        } else if let Some((line, token)) = contains_retired_shipped_token(&rel, content) {
            errors.push(format!(
                "{rel}:{line}: obsolete retired contract reference `{token}`"
            ));
        }
    }
    if let Some(bundle_dir) = std::env::var_os("RSI_VERIFY_BUNDLE_DIR") {
        check_bundle_dir(Path::new(&bundle_dir), errors)?;
    }
    Ok(())
}

pub(super) fn check_bundle_dir(bundle: &Path, errors: &mut Vec<String>) -> Result<(), String> {
    use std::io::Read as _;
    let mut files = Vec::new();
    walk_plain(bundle, bundle, &mut files)?;
    files.sort();
    let mut bytes = Vec::new();
    for rel in files {
        if let Some(token) = contains_forbidden_coupling_token(&rel) {
            errors.push(format!(
                "bundle/{rel}: path contains forbidden coupling token `{token}`"
            ));
            continue;
        }
        if is_binary_asset_path(&rel) {
            continue;
        }
        let full = bundle.join(&rel);
        let file = fs::File::open(&full)
            .map_err(|e| format!("bundle/{rel}: failed to open bundle asset: {e}"))?;
        bytes.clear();
        file.take(MAX_BUNDLE_SCAN_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("bundle/{rel}: failed to read bundle asset: {e}"))?;
        if bytes.len() as u64 > MAX_BUNDLE_SCAN_BYTES {
            errors.push(format!(
                "bundle/{rel}: built text asset exceeds 32 MiB architecture scan ceiling"
            ));
            continue;
        }
        if bytes.contains(&0) {
            continue;
        }
        let Ok(content) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if has_extension(&rel, &["map"])
            && let Ok(map) = serde_json::from_str::<serde_json::Value>(content)
            && map["version"] == 3
        {
            if let Some(token) = scan_sourcemap_v3(&map, MapPart::Map) {
                errors.push(format!(
                    "bundle/{rel}:1: built sourcemap asset contains forbidden coupling token `{token}`"
                ));
            }
            continue;
        }
        for (idx, line) in content.lines().enumerate() {
            if let Some(token) = contains_forbidden_coupling_token(line) {
                errors.push(format!(
                    "bundle/{rel}:{}: built asset contains forbidden coupling token `{token}`",
                    idx + 1
                ));
                break;
            }
        }
    }
    Ok(())
}

// Only a map and its section maps have encoded coordinates. Extension
// objects are ordinary data, even if they also have a "mappings" key.
#[derive(Clone, Copy)]
enum MapPart {
    Map,
    Sections,
    Section,
    Data,
}

fn scan_sourcemap_v3(value: &serde_json::Value, part: MapPart) -> Option<&'static str> {
    use serde_json::Value;
    match value {
        Value::String(text) => contains_forbidden_coupling_token(text),
        Value::Array(items) => {
            let item = if matches!(part, MapPart::Sections) {
                MapPart::Section
            } else {
                MapPart::Data
            };
            items
                .iter()
                .find_map(|value| scan_sourcemap_v3(value, item))
        }
        Value::Object(fields) => fields.iter().find_map(|(key, value)| {
            if let Some(token) = contains_forbidden_coupling_token(key) {
                return Some(token);
            }
            let child = match (part, key.as_str()) {
                (MapPart::Map, "mappings") if value.is_string() => return None,
                (MapPart::Map, "sections") => MapPart::Sections,
                (MapPart::Section, "map") if value["version"] == 3 => MapPart::Map,
                _ => MapPart::Data,
            };
            scan_sourcemap_v3(value, child)
        }),
        _ => None,
    }
}

fn check_manifest(
    root: &Path,
    apps: &Path,
    manifest: &Path,
    errors: &mut Vec<String>,
) -> Result<(), String> {
    let value = read(manifest)?;
    let (workspace_root, workspace) = owning_workspace(manifest, root, &value)?;
    let inherited = workspace
        .get("workspace")
        .and_then(|v| v.get("dependencies"));
    let mut check_path = |base: &Path, name: &str, declaration: &toml::Value| {
        if let Some(path) = declaration.get("path").and_then(toml::Value::as_str) {
            let resolved = match base.join(path).canonicalize() {
                Ok(path) => path,
                Err(error) => {
                    errors.push(format!("{}: {name}: {error}", manifest.display()));
                    return Ok(());
                }
            };
            if resolved.starts_with(apps) {
                errors.push(format!(
                    "{}: `{name}` points from crates to apps",
                    manifest
                        .strip_prefix(root)
                        .expect("repository manifest")
                        .display()
                ));
            }
        }
        Ok(())
    };
    dependencies(&value, &mut |name, dependency| {
        let (base, declaration) =
            if dependency.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                (
                    workspace_root.as_path(),
                    inherited.and_then(|v| v.get(name)).unwrap_or(dependency),
                )
            } else {
                (manifest.parent().expect("manifest parent"), dependency)
            };
        check_path(base, name, declaration)
    })?;
    if let Some(registries) = workspace.get("patch").and_then(toml::Value::as_table) {
        for (registry, patches) in registries {
            if let Some(patches) = patches.as_table() {
                for (name, declaration) in patches {
                    check_path(
                        &workspace_root,
                        &format!("patch.{registry}.{name}"),
                        declaration,
                    )?;
                }
            }
        }
    }
    if let Some(replacements) = workspace.get("replace").and_then(toml::Value::as_table) {
        for (name, declaration) in replacements {
            check_path(&workspace_root, &format!("replace.{name}"), declaration)?;
        }
    }
    let base = manifest.parent().expect("manifest parent");
    if let Some(lib) = value.get("lib") {
        check_path(base, "lib", lib)?;
    }
    for kind in ["bin", "test", "bench", "example"] {
        if let Some(targets) = value.get(kind).and_then(toml::Value::as_array) {
            for target in targets {
                check_path(base, kind, target)?;
            }
        }
    }
    if let Some(build) = value
        .get("package")
        .and_then(|v| v.get("build"))
        .and_then(toml::Value::as_str)
    {
        let declaration = toml::Value::Table(toml::map::Map::from_iter([(
            "path".into(),
            toml::Value::String(build.into()),
        )]));
        check_path(base, "package.build", &declaration)?;
    }
    Ok(())
}

fn owning_workspace(
    manifest: &Path,
    root: &Path,
    value: &toml::Value,
) -> Result<(std::path::PathBuf, toml::Value), String> {
    let directory = manifest.parent().expect("manifest parent");
    if let Some(explicit) = value
        .get("package")
        .and_then(|p| p.get("workspace"))
        .and_then(toml::Value::as_str)
    {
        let path = directory
            .join(explicit)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        return Ok((path.clone(), read(&path.join("Cargo.toml"))?));
    }
    for ancestor in directory
        .ancestors()
        .take_while(|path| path.starts_with(root))
    {
        let path = ancestor.join("Cargo.toml");
        if path.is_file() {
            let value = read(&path)?;
            if value.get("workspace").is_some() {
                return Ok((ancestor.to_owned(), value));
            }
        }
    }
    Err(format!("{} has no owning workspace", manifest.display()))
}

fn read(path: &Path) -> Result<toml::Value, String> {
    toml::from_str(&fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn visit(
    path: &Path,
    root: &Path,
    seen: &mut std::collections::BTreeSet<std::path::PathBuf>,
    manifests: &mut Vec<std::path::PathBuf>,
    errors: &mut Vec<String>,
) {
    let physical = match path.canonicalize() {
        Ok(path) if path.starts_with(root) => path,
        Ok(_) => {
            errors.push(format!(
                "{}: source directory escapes repository",
                path.display()
            ));
            return;
        }
        Err(error) => {
            errors.push(format!("{}: {error}", path.display()));
            return;
        }
    };
    if !seen.insert(physical.clone()) {
        return;
    }
    let entries = match fs::read_dir(&physical) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(format!("{}: {error}", path.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        if matches!(
            entry.file_name().to_str(),
            Some("target" | "node_modules" | ".git")
        ) {
            continue;
        }
        let metadata = match fs::metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) => {
                errors.push(format!("{}: {error}", entry.path().display()));
                continue;
            }
        };
        if metadata.is_dir() {
            visit(&entry.path(), root, seen, manifests, errors);
        } else if metadata.is_file() && entry.file_name() == "Cargo.toml" {
            manifests.push(entry.path());
        }
    }
}

fn dependencies(
    value: &toml::Value,
    check: &mut impl FnMut(&str, &toml::Value) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(table) = value.as_table() {
        for (key, value) in table {
            if matches!(
                key.as_str(),
                "dependencies" | "dev-dependencies" | "build-dependencies"
            ) {
                if let Some(deps) = value.as_table() {
                    for (name, dependency) in deps {
                        check(name, dependency)?;
                    }
                }
            } else if key != "workspace" {
                dependencies(value, check)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_command_and_descriptor_have_no_default_feature() {
        for manifest in [
            include_str!("../../../rsi/host-control/Cargo.toml"),
            include_str!("../../../../apps/serve/Cargo.toml"),
            include_str!("../../../../apps/cli/Cargo.toml"),
            include_str!("../../../../apps/desktop/Cargo.toml"),
        ] {
            let manifest = toml::from_str::<toml::Table>(manifest).unwrap();
            let features = manifest["features"].as_table().unwrap();
            assert!(features.contains_key("parity-counters"));
            assert!(features.get("default").is_none_or(|v| {
                v.as_array()
                    .unwrap()
                    .iter()
                    .all(|item| !item.as_str().unwrap().ends_with("parity-counters"))
            }));
        }
    }
    #[cfg(unix)]
    #[test]
    fn rejects_reverse_edges_through_a_symlinked_application_root() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/product/core")).unwrap();
        fs::create_dir_all(root.path().join("actual-applications/catalog")).unwrap();
        std::os::unix::fs::symlink("actual-applications", root.path().join("apps")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        let manifest = root.path().join("crates/product/core/Cargo.toml");
        fs::write(
            &manifest,
            "[dependencies]\napp={path='../../../apps/catalog'}\n",
        )
        .unwrap();
        assert!(
            run(root.path())
                .unwrap_err()
                .contains("points from crates to apps")
        );
        fs::create_dir_all(root.path().join("appsfoo/catalog")).unwrap();
        fs::write(
            manifest,
            "[dependencies]\napp={path='../../../appsfoo/catalog'}\n",
        )
        .unwrap();
        run(root.path()).unwrap();
    }
    #[test]
    fn rejects_invocation_below_the_repository_root() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(".agents/notes")).unwrap();
        fs::create_dir_all(root.path().join("crates/product")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        assert_eq!(
            run(&root.path().join("crates/product")).unwrap_err(),
            "command must run from the repository root"
        );
    }
    #[test]
    fn rejects_all_reverse_dependency_kinds_in_standalone_packages() {
        for section in [
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "target.'cfg(unix)'.dependencies",
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir_all(root.path().join("crates/product/standalone")).unwrap();
            fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
            fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
            fs::write(
                root.path().join("crates/product/standalone/Cargo.toml"),
                format!("[workspace]\n[{section}]\napp={{path='../../../apps/catalog'}}\n"),
            )
            .unwrap();
            assert!(
                run(root.path())
                    .unwrap_err()
                    .contains("points from crates to apps")
            );
        }
    }
    #[test]
    fn rejects_workspace_patch_and_replace_of_consumed_packages() {
        for override_table in [
            "patch.crates-io",
            "patch.'https://example.invalid/registry'",
            "replace",
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir_all(root.path().join("crates/product/core")).unwrap();
            fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
            let key = if override_table == "replace" {
                "'library:1.0.0'"
            } else {
                "library"
            };
            fs::write(
                root.path().join("Cargo.toml"),
                format!(
                    "[workspace]\nmembers=[]\n[{override_table}]\n{key}={{path='apps/catalog'}}\n"
                ),
            )
            .unwrap();
            fs::write(
                root.path().join("crates/product/core/Cargo.toml"),
                "[dependencies]\nrenamed={package='library',version='1'}\n",
            )
            .unwrap();
            assert!(
                run(root.path())
                    .unwrap_err()
                    .contains("points from crates to apps")
            );
        }
    }
    #[test]
    fn rejects_package_path_includes_into_apps() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/product/core")).unwrap();
        fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.path().join("crates/product/core/Cargo.toml"),
            "[lib]\npath='../../../apps/catalog/lib.rs'\n",
        )
        .unwrap();
        fs::write(root.path().join("apps/catalog/lib.rs"), "").unwrap();
        assert!(
            run(root.path())
                .unwrap_err()
                .contains("points from crates to apps")
        );
    }
    #[test]
    fn resolves_inherited_dependencies_from_the_workspace_root() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/product/core")).unwrap();
        fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
        fs::write(
            root.path().join("Cargo.toml"),
            "[workspace.dependencies]\napp={path='apps/catalog'}\n",
        )
        .unwrap();
        fs::write(
            root.path().join("crates/product/core/Cargo.toml"),
            "[dependencies]\napp.workspace=true\n",
        )
        .unwrap();
        assert!(
            run(root.path())
                .unwrap_err()
                .contains("points from crates to apps")
        );
    }
    #[test]
    fn standalone_workspace_inheritance_does_not_fall_back_to_root() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/product/standalone/member")).unwrap();
        fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.path().join("crates/product/standalone/Cargo.toml"),
            "[workspace.dependencies]\napp={path='../../../apps/catalog'}\n",
        )
        .unwrap();
        fs::write(
            root.path()
                .join("crates/product/standalone/member/Cargo.toml"),
            "[build-dependencies]\napp.workspace=true\n",
        )
        .unwrap();
        assert!(
            run(root.path())
                .unwrap_err()
                .contains("points from crates to apps")
        );
    }
    #[test]
    fn collects_bad_paths_and_reverse_dependencies_in_the_same_manifest() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/p/lib")).unwrap();
        fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.path().join("crates/p/lib/Cargo.toml"),
            "[dependencies]\na={path='missing'}\nz={path='../../../apps/catalog'}\n",
        )
        .unwrap();
        let errors = run(root.path()).unwrap_err();
        assert!(errors.contains(": a:"));
        assert!(errors.contains("`z` points from crates to apps"));
    }
    #[cfg(unix)]
    #[test]
    fn follows_in_repository_symlink_directories_without_looping() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/p")).unwrap();
        fs::create_dir_all(root.path().join("shared")).unwrap();
        fs::create_dir_all(root.path().join("apps/catalog")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.path().join("shared/Cargo.toml"),
            "[dependencies]\napp={path='../apps/catalog'}\n",
        )
        .unwrap();
        std::os::unix::fs::symlink("../../shared", root.path().join("crates/p/link")).unwrap();
        std::os::unix::fs::symlink("../crates", root.path().join("shared/loop")).unwrap();
        assert!(
            run(root.path())
                .unwrap_err()
                .contains("points from crates to apps")
        );
    }
    #[cfg(unix)]
    #[test]
    fn tracked_links_are_scanned_as_text_even_when_targets_are_missing_or_local() {
        use std::{os::unix::fs::symlink, process::Command};

        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(root.path())
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(&["init", "-q"]);
        fs::create_dir(root.path().join("local")).unwrap();
        fs::write(root.path().join("local/ignored"), "dsh_gateway").unwrap();
        symlink("local", root.path().join("directory")).unwrap();
        symlink("local/ignored", root.path().join("file")).unwrap();
        symlink("missing", root.path().join("absent")).unwrap();
        let retired = root.path().join("retired-dsh.md");
        fs::write(&retired, "dsh").unwrap();
        git(&["add", "--", "directory", "file", "absent", "retired-dsh.md"]);
        fs::remove_file(retired).unwrap();
        let mut errors = Vec::new();
        check_external_coupling(root.path(), &mut errors).unwrap();
        assert!(errors.is_empty(), "{errors:?}");

        symlink("bad/dsh_gateway", root.path().join("bad-link")).unwrap();
        git(&["add", "--", "bad-link"]);
        check_external_coupling(root.path(), &mut errors).unwrap();
        assert_eq!(
            errors,
            ["bad-link:1: unallowlisted external coupling token `dsh`"]
        );
    }

    #[test]
    fn coupling_exceptions_have_closed_membership() {
        assert_eq!(
            COUPLING_ALLOWLIST,
            &[
                "apps/web/THIRD_PARTY_NOTICES.md",
                "fixtures/rsi/parity-bench/run.py",
                "fixtures/rsi/parity-bench/shell-process.mjs",
            ]
        );
        for path in [
            "Cargo.lock",
            "crates/tools/rsi-xtask/src/architecture.rs",
            ".agents/notes/topic.md",
        ] {
            assert!(is_coupling_exempt(path), "{path}");
        }
        for path in [
            ".github/workflows/rsi-integration.yml",
            "crates/rsi-agent/store-sqlite/tests/fixtures/persistence/example",
            "crates/rsi-meta/README.md",
            "vendor/pulldown-cmark/src/conversation.rs",
            "vendor/pulldown-cmark/LICENSE-DSH",
            "vendor/pulldown-cmark/README.md",
            ".agents/notes.md",
            "other/Cargo.lock",
            "fixtures/rsi/parity-bench/process_family.py",
            "fixtures/rsi/parity-bench/session-storage.mjs",
        ] {
            assert!(!is_coupling_exempt(path), "{path}");
        }
    }

    #[test]
    fn rejects_unallowlisted_dsh_or_cordis_coupling_and_permits_allowlist() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/product/core/src")).unwrap();
        fs::create_dir_all(root.path().join("apps/web")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        // Allowlisted file + normal English word containing `dsh` substring ("handshake") pass.
        fs::write(
            root.path().join("apps/web/THIRD_PARTY_NOTICES.md"),
            "DeepSeek Harness attribution.\n",
        )
        .unwrap();
        fs::write(
            root.path().join("crates/product/core/src/lib.rs"),
            "pub fn tcp_handshake() {}\n",
        )
        .unwrap();
        run(root.path()).unwrap();

        // Unallowlisted coupling token fails.
        fs::write(
            root.path().join("apps/web/leak.ts"),
            "export const legacy = 'dsh_gateway';\n",
        )
        .unwrap();
        let err = run(root.path()).unwrap_err();
        assert!(err.contains("apps/web/leak.ts:1: unallowlisted external coupling token `dsh`"));
    }

    #[test]
    fn subword_tokenizer_catches_all_identifier_cases_without_false_positives() {
        for bad in [
            "parseDshFrame",
            "dshGateway",
            "myDSHConfig",
            "DSH2",
            "foo2dsh",
            "--dsh-color",
            "useCordisContext",
            "cordisPlugin",
            "deepseek-harness",
            "deepseek_harness",
            "DeepSeekHarness",
            "DeepSeek Harness",
        ] {
            assert!(
                contains_forbidden_coupling_token(bad).is_some(),
                "expected forbidden coupling match for `{bad}`"
            );
        }
        for safe in [
            "handshake",
            "tcp_handshake",
            "spreadsheet",
            "SpreadsheetViewer",
            "ldsh",
            "rdsh",
            "lurdshar",
            "https://api.deepseek.com",
            "DEEPSEEK_API_KEY",
            "rsi-acl-locks",
        ] {
            assert!(
                contains_forbidden_coupling_token(safe).is_none(),
                "unexpected false positive on `{safe}`"
            );
        }
    }

    #[test]
    fn bundle_dir_scanner_rejects_css_and_js_coupling_identifiers() {
        let bundle = tempfile::tempdir().unwrap();
        fs::write(
            bundle.path().join("workbench.css"),
            ":root { --rsi-bg: #fff; }\n",
        )
        .unwrap();
        fs::write(
            bundle.path().join("THIRD_PARTY_NOTICES.md"),
            "Copyright (c) 2026 DeepSeek\n",
        )
        .unwrap();
        let mut errors = Vec::new();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert!(errors.is_empty(), "{errors:?}");

        fs::write(
            bundle.path().join("workbench.css"),
            ":root { --dsh-surface: #fff; }\n",
        )
        .unwrap();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("workbench.css:1"));
    }

    #[test]
    fn published_names_and_notices_do_not_inherit_source_exceptions() {
        let bundle = tempfile::tempdir().unwrap();
        fs::write(
            bundle.path().join("THIRD_PARTY_NOTICES.md"),
            "DeepSeek Harness",
        )
        .unwrap();
        fs::write(bundle.path().join("other-THIRD_PARTY_NOTICES.md"), "dsh").unwrap();
        fs::write(bundle.path().join("dsh.png"), [0]).unwrap();
        let mut errors = Vec::new();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert_eq!(errors.len(), 3, "{errors:?}");
    }

    #[test]
    fn bundle_dir_scanner_skips_sourcemap_vlq_mappings_but_rejects_identifiers() {
        let bundle = tempfile::tempdir().unwrap();
        fs::write(
            bundle.path().join("workbench.js.map"),
            r#"{"version":3,"file":"workbench.js","sources":["src/main.ts"],"names":["bootWorkbench"],"sourcesContent":["export const ok = 1;\n"],"mappings":"AAAA,EACjDshB,CAAC"}"#,
        )
        .unwrap();
        let mut errors = Vec::new();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert!(errors.is_empty(), "{errors:?}");

        fs::write(
            bundle.path().join("workbench.js.map"),
            r#"{"version":3,"file":"workbench.js","sources":["src/main.ts"],"names":["dshHelper"],"sourcesContent":["export const ok = 1;\n"],"mappings":"AAAA"}"#,
        )
        .unwrap();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("workbench.js.map"));
        assert!(errors[0].contains("`dsh`"));

        errors.clear();
        fs::write(
            bundle.path().join("workbench.js.map"),
            r#"{"version":3,"file":"workbench.js","sources":["src/main.ts"],"names":["ok"],"sourcesContent":["const cordis = 1;\n"],"mappings":"AAAA"}"#,
        )
        .unwrap();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("workbench.js.map"));
        assert!(errors[0].contains("`cordis`"));
    }

    #[test]
    fn launcher_interpolations_are_code_but_literal_paths_are_not() {
        for (name, source) in [
            (
                "run.py",
                r#"label = f"{{.dsh-build}} {runner['dsh']}" # dsh
value = fr'''{render(f"{dshRoot.name}")}'''
"#,
            ),
            (
                "shell-process.mjs",
                "const key = `dsh ${paths['dsh']}`; // dsh\nconst who = `${render({name: `${dshRoot}`})}`;",
            ),
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let dir = fixture.path().join("fixtures/rsi/parity-bench");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(name), source).unwrap();
            let mut failures = Vec::new();
            check_external_coupling(fixture.path(), &mut failures).unwrap();
            assert_eq!(failures.len(), 1, "{name}: {failures:?}");
            assert!(
                failures[0].contains(":2:") && failures[0].contains("`dsh`"),
                "{failures:?}"
            );
        }
    }

    #[test]
    fn indexed_maps_exempt_only_real_mapping_coordinates() {
        let bundle = tempfile::tempdir().unwrap();
        let file = bundle.path().join("app.MAP");
        let mut errors = Vec::new();
        fs::write(
            &file,
            r#"{"version":3,"sections":[{"map":{"version":3,"mappings":"DSH"}}]}"#,
        )
        .unwrap();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        fs::write(
            &file,
            r#"{"version":3,"other":{"version":3,"mappings":"DSH"}}"#,
        )
        .unwrap();
        check_bundle_dir(bundle.path(), &mut errors).unwrap();
        assert_eq!(errors.len(), 1, "{errors:?}");
    }

    #[test]
    fn allowlisted_runner_scripts_may_contain_external_strings_but_never_dsh_identifiers() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("apps")).unwrap();
        fs::create_dir_all(root.path().join("crates")).unwrap();
        fs::create_dir_all(root.path().join("fixtures/rsi/parity-bench")).unwrap();
        fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.path().join("fixtures/rsi/parity-bench/shell-process.mjs"),
            "const manifest = JSON.parse('{}');\nconst { profile } = manifest['dsh'];\nenv['DSH_HOME'] = home;\n",
        )
        .unwrap();
        fs::write(
            root.path().join("fixtures/rsi/parity-bench/run.py"),
            "RECORD = '.dsh-build/env.json'\n",
        )
        .unwrap();
        run(root.path()).unwrap();

        fs::write(
            root.path()
                .join("fixtures/rsi/parity-bench/shell-process.mjs"),
            "const { dsh: { profile } } = JSON.parse('{}');\n",
        )
        .unwrap();
        let err = run(root.path()).unwrap_err();
        assert!(
            err.contains("allowlisted source declares forbidden identifier token `dsh`"),
            "{err}"
        );
    }
}

#[test]
fn product_protocol_tokens_are_rejected_in_schema_and_markup() {
    for path in [
        "schemas/view.json",
        "apps/web/main.css",
        "docs/sample.md",
        "crates/test.rs",
    ] {
        for token in [
            "--dsw-",
            "x-dsh-",
            "dsh-resource://",
            "/api/remote.mux",
            "typert",
        ] {
            assert_eq!(
                contains_retired_shipped_token(path, &mut token.to_ascii_uppercase()),
                Some((1, token))
            );
        }
    }
}
