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

fn is_binary_asset_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    [
        ".png", ".ico", ".icns", ".webp", ".jpg", ".jpeg", ".gif", ".woff", ".woff2", ".ttf",
        ".otf", ".gz", ".spv", ".bin", ".pdf", ".sqlite3",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn contains_retired_shipped_token(rel_path: &str, text: &str) -> Option<&'static str> {
    if !(rel_path.starts_with("apps/")
        || rel_path.starts_with("crates/")
        || rel_path.starts_with("docs/")
        || rel_path.starts_with("schemas/"))
    {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    [
        "--dsw-",
        "x-dsh-",
        "dsh-resource://",
        "/api/remote.mux",
        "typert",
    ]
    .into_iter()
    .find(|token| lower.contains(token))
}

const MAX_ARCHITECTURE_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUNDLE_SCAN_BYTES: u64 = 32 * 1024 * 1024;

fn is_code_source_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    [".py", ".js", ".mjs", ".cjs", ".ts", ".tsx", ".rs"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn strip_strings_and_comments(rel_path: &str, content: &str) -> String {
    let is_py = rel_path.to_ascii_lowercase().ends_with(".py");
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;
    let mut template_stack: Vec<usize> = Vec::new();

    while i < len {
        let b = bytes[i];
        if is_py {
            if b == b'#' {
                while i < len && bytes[i] != b'\n' {
                    out.push(b' ');
                    i += 1;
                }
                continue;
            }
            if i + 2 < len
                && ((b == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"')
                    || (b == b'\'' && bytes[i + 1] == b'\'' && bytes[i + 2] == b'\''))
            {
                let q = b;
                out.extend_from_slice(b"   ");
                i += 3;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                        out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                        i += 2;
                        continue;
                    }
                    if i + 2 < len && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                        out.extend_from_slice(b"   ");
                        i += 3;
                        break;
                    }
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
                continue;
            }
        } else {
            if i + 1 < len && b == b'/' && bytes[i + 1] == b'/' {
                while i < len && bytes[i] != b'\n' {
                    out.push(b' ');
                    i += 1;
                }
                continue;
            }
            if i + 1 < len && b == b'/' && bytes[i + 1] == b'*' {
                out.extend_from_slice(b"  ");
                i += 2;
                while i < len {
                    if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        out.extend_from_slice(b"  ");
                        i += 2;
                        break;
                    }
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
                continue;
            }
            if let Some(depth) = template_stack.last_mut() {
                if b == b'{' {
                    *depth += 1;
                    out.push(b);
                    i += 1;
                    continue;
                }
                if b == b'}' {
                    *depth -= 1;
                    if *depth == 0 {
                        template_stack.pop();
                        out.push(b' ');
                        i += 1;
                        while i < len {
                            if bytes[i] == b'\\' && i + 1 < len {
                                out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                                out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                                i += 2;
                                continue;
                            }
                            if bytes[i] == b'`' {
                                out.push(b' ');
                                i += 1;
                                break;
                            }
                            if i + 1 < len && bytes[i] == b'$' && bytes[i + 1] == b'{' {
                                template_stack.push(1);
                                out.extend_from_slice(b"  ");
                                i += 2;
                                break;
                            }
                            out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                            i += 1;
                        }
                        continue;
                    }
                }
            }
            if b == b'`' {
                out.push(b' ');
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                        out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'`' {
                        out.push(b' ');
                        i += 1;
                        break;
                    }
                    if i + 1 < len && bytes[i] == b'$' && bytes[i + 1] == b'{' {
                        template_stack.push(1);
                        out.extend_from_slice(b"  ");
                        i += 2;
                        break;
                    }
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
                continue;
            }
        }
        if b == b'"' || b == b'\'' {
            let q = b;
            out.push(b' ');
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    out.push(b' ');
                    i += 1;
                    break;
                }
                out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            continue;
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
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
        let Ok(content) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if allowlisted_code {
            let stripped = strip_strings_and_comments(&rel, content);
            for (idx, line) in stripped.lines().enumerate() {
                if let Some(token) = contains_forbidden_coupling_token(line) {
                    errors.push(format!(
                        "{rel}:{}: allowlisted source declares forbidden identifier token `{token}`",
                        idx + 1
                    ));
                    break;
                }
            }
            continue;
        }
        for (idx, line) in content.lines().enumerate() {
            if let Some(token) = contains_forbidden_coupling_token(line) {
                errors.push(format!(
                    "{rel}:{}: unallowlisted external coupling token `{token}`",
                    idx + 1
                ));
                break;
            }
            if let Some(retired) = contains_retired_shipped_token(&rel, line) {
                errors.push(format!(
                    "{rel}:{}: obsolete retired contract reference `{retired}`",
                    idx + 1
                ));
                break;
            }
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
        if rel.ends_with(".map") {
            match scan_sourcemap_v3(content) {
                Some(Some(token)) => {
                    errors.push(format!(
                        "bundle/{rel}:1: built sourcemap asset contains forbidden coupling token `{token}`"
                    ));
                    continue;
                }
                Some(None) => continue,
                None => {}
            }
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

fn scan_sourcemap_v3(content: &str) -> Option<Option<String>> {
    fn walk_value(value: &serde_json::Value, is_sourcemap_obj: bool) -> Option<String> {
        match value {
            serde_json::Value::String(text) => text
                .lines()
                .find_map(contains_forbidden_coupling_token)
                .map(str::to_owned),
            serde_json::Value::Array(items) => {
                items.iter().find_map(|item| walk_value(item, false))
            }
            serde_json::Value::Object(map) => {
                for (key, val) in map {
                    if let Some(token) = contains_forbidden_coupling_token(key) {
                        return Some(token.to_owned());
                    }
                    if is_sourcemap_obj && key == "mappings" && val.is_string() {
                        continue;
                    }
                    let nested_map = is_sourcemap_obj && key == "sections";
                    if nested_map {
                        if let Some(sections) = val.as_array() {
                            for section in sections {
                                if let Some(obj) = section.as_object() {
                                    for (skey, sval) in obj {
                                        if let Some(token) = contains_forbidden_coupling_token(skey)
                                        {
                                            return Some(token.to_owned());
                                        }
                                        let child_is_map = skey == "map"
                                            && sval
                                                .get("version")
                                                .and_then(serde_json::Value::as_u64)
                                                == Some(3);
                                        if let Some(token) = walk_value(sval, child_is_map) {
                                            return Some(token);
                                        }
                                    }
                                } else if let Some(token) = walk_value(section, false) {
                                    return Some(token);
                                }
                            }
                            continue;
                        }
                    }
                    if let Some(token) = walk_value(val, false) {
                        return Some(token);
                    }
                }
                None
            }
            _ => None,
        }
    }

    let parsed: serde_json::Value = serde_json::from_str(content).ok()?;
    let obj = parsed.as_object()?;
    if obj.get("version").and_then(serde_json::Value::as_u64) != Some(3) {
        return None;
    }
    Some(walk_value(&parsed, true))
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
                contains_retired_shipped_token(path, &token.to_ascii_uppercase()),
                Some(token)
            );
        }
    }
}
