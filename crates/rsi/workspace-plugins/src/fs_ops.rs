use rsi_files_native_fs::{
    Directory, DirectoryCreationError, EntryKind, create_directory_no_follow,
    create_relative_private_file_no_follow, is_link_rejection, open_absolute_directory_no_follow,
    open_relative_directory_no_follow, open_relative_file_no_follow, remove_child_tree_no_follow,
};
use rsi_session_surfaces_api::{
    MountSurfaceRequest, PublishedSurface, SandboxCapability, SurfacePayload, SurfaceSlot,
};
use rsi_ui_protocol::UiView;
use rsi_workspace_plugins_api::{
    MAXIMUM_DISCOVERED_PLUGINS, MAXIMUM_FILES_PER_PLUGIN, MAXIMUM_PLUGIN_JSON_BYTES,
    MAXIMUM_PLUGIN_MODULE_JS_BYTES, MAXIMUM_PLUGIN_STYLE_CSS_BYTES, MAXIMUM_PLUGIN_VIEW_BYTES,
    MAXIMUM_SCAN_TOTAL_BYTES, MAXIMUM_VISITED_PLUGIN_DENTRIES, WorkspacePluginDomainError,
    WorkspacePluginKind, WorkspacePluginManifest, compute_closure_sha256, plugin_id_valid,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsStr,
    io::{Read as _, Write as _},
    path::Path,
    sync::{Arc, Mutex},
};

const MAXIMUM_VERIFIED_CLOSURE_ENTRIES: usize = 64;
const MAXIMUM_VERIFIED_CLOSURE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct VerifiedDiskPlugin {
    pub title: String,
    pub slot: SurfaceSlot,
    pub kind: WorkspacePluginKind,
    pub capabilities: Vec<SandboxCapability>,
    pub content_sha256: String,
    pub payload: Arc<SurfacePayload>,
}

#[derive(Debug, Default)]
struct VerifiedClosureCacheState {
    entries: VecDeque<(String, Arc<SurfacePayload>, usize)>,
    total_bytes: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct VerifiedClosureCache(Arc<Mutex<VerifiedClosureCacheState>>);

impl VerifiedClosureCache {
    fn get(&self, digest: &str) -> Option<Arc<SurfacePayload>> {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let idx = state.entries.iter().position(|(sha, _, _)| sha == digest)?;
        let entry = state.entries.remove(idx)?;
        let payload = Arc::clone(&entry.1);
        state.entries.push_back(entry);
        Some(payload)
    }

    fn insert(&self, digest: &str, payload: SurfacePayload, bytes: usize) -> Arc<SurfacePayload> {
        let payload = Arc::new(payload);
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Another reader can finish validation while this one is decoding the same files.
        if let Some((_, existing, _)) = state.entries.iter().find(|(sha, _, _)| sha == digest) {
            return Arc::clone(existing);
        }
        while state.entries.len() >= MAXIMUM_VERIFIED_CLOSURE_ENTRIES
            || state.total_bytes + bytes > MAXIMUM_VERIFIED_CLOSURE_BYTES
        {
            let (_, _, removed) = state
                .entries
                .pop_front()
                .expect("a single bounded plugin fits");
            state.total_bytes -= removed;
        }
        state.total_bytes += bytes;
        state
            .entries
            .push_back((digest.to_owned(), Arc::clone(&payload), bytes));
        payload
    }
}

fn domain_err(
    code: &'static str,
    message: impl Into<String>,
    content_sha256: Option<String>,
) -> WorkspacePluginDomainError {
    WorkspacePluginDomainError {
        code: code.into(),
        message: message.into(),
        content_sha256,
    }
}

fn read_bounded_regular_file(
    dir: &Directory,
    rel_name: &str,
    max_bytes: usize,
    scan_budget_remaining: &mut usize,
) -> Result<Vec<u8>, WorkspacePluginDomainError> {
    let file = open_relative_file_no_follow(dir, Path::new(rel_name)).map_err(|e| {
        if is_link_rejection(&e) {
            domain_err(
                "symlink_rejected",
                format!("symlink or non-directory rejected for `{rel_name}`: {e}"),
                None,
            )
        } else if e.kind() == std::io::ErrorKind::NotFound {
            domain_err("missing_file", format!("missing `{rel_name}`: {e}"), None)
        } else {
            domain_err("io_error", format!("cannot open `{rel_name}`: {e}"), None)
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|e| domain_err("io_error", format!("stat `{rel_name}`: {e}"), None))?;
    if !meta.is_file() {
        return Err(domain_err(
            "not_regular_file",
            format!("`{rel_name}` must be a regular file"),
            None,
        ));
    }
    let cap = max_bytes.min(*scan_budget_remaining);
    if meta.len() > max_bytes as u64 {
        return Err(domain_err(
            "file_too_large",
            format!("`{rel_name}` exceeds {max_bytes}-byte limit"),
            None,
        ));
    }
    if meta.len() > *scan_budget_remaining as u64 {
        return Err(domain_err(
            "scan_budget_exceeded",
            "workspace plugin scan exceeded 4 MiB aggregate byte ceiling",
            None,
        ));
    }
    let mut buf =
        Vec::with_capacity(usize::try_from(meta.len()).expect("length bounded by max_bytes"));
    file.take((cap + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| domain_err("io_error", format!("read `{rel_name}`: {e}"), None))?;
    if buf.len() > max_bytes {
        return Err(domain_err(
            "file_too_large",
            format!("`{rel_name}` grew past {max_bytes}-byte limit while reading"),
            None,
        ));
    }
    if buf.len() > *scan_budget_remaining {
        return Err(domain_err(
            "scan_budget_exceeded",
            "workspace plugin scan exceeded 4 MiB aggregate byte ceiling",
            None,
        ));
    }
    *scan_budget_remaining -= buf.len();
    Ok(buf)
}

/// Single-read no-follow reader for `<plugin_id>` inside an already opened `.rsi/plugins` directory.
pub(crate) fn read_single_plugin_from_handle(
    plugins_dir: &Directory,
    plugin_id: &str,
    scan_budget_remaining: &mut usize,
    cache: &VerifiedClosureCache,
) -> Result<VerifiedDiskPlugin, WorkspacePluginDomainError> {
    if !plugin_id_valid(plugin_id) {
        return Err(domain_err("invalid_plugin_id", "invalid plugin_id", None));
    }
    let directory =
        open_relative_directory_no_follow(plugins_dir, Path::new(plugin_id)).map_err(|e| {
            if is_link_rejection(&e) {
                domain_err(
                    "symlink_rejected",
                    format!("plugin directory `{plugin_id}` cannot be a symlink: {e}"),
                    None,
                )
            } else if e.kind() == std::io::ErrorKind::NotFound {
                domain_err(
                    "not_found",
                    format!("plugin `{plugin_id}` not found in .rsi/plugins"),
                    None,
                )
            } else {
                domain_err(
                    "io_error",
                    format!("cannot open plugin `{plugin_id}`: {e}"),
                    None,
                )
            }
        })?;
    read_plugin_from_dir_handle(&directory, plugin_id, scan_budget_remaining, cache)
}

fn read_manifest(
    plugin_dir: &Directory,
    plugin_id: &str,
    scan_budget_remaining: &mut usize,
) -> Result<(WorkspacePluginManifest, Vec<u8>), WorkspacePluginDomainError> {
    let mut observed_files = BTreeSet::new();
    for entry_res in plugin_dir
        .entries()
        .map_err(|e| domain_err("io_error", format!("enumerate `{plugin_id}`: {e}"), None))?
    {
        let entry = entry_res
            .map_err(|e| domain_err("io_error", format!("dir entry `{plugin_id}`: {e}"), None))?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err(domain_err(
                "invalid_filename",
                "non-UTF-8 filename in plugin directory",
                None,
            ));
        };
        if matches!(name.as_str(), "." | "..") {
            continue;
        }
        if name.starts_with('.') {
            return Err(domain_err(
                "dot_file_rejected",
                format!("dot-prefixed entry `{name}` is forbidden inside `{plugin_id}`"),
                None,
            ));
        }
        let kind = entry
            .file_type()
            .map_err(|e| domain_err("io_error", format!("stat `{name}`: {e}"), None))?;
        match kind {
            EntryKind::File => {}
            EntryKind::Link => {
                return Err(domain_err(
                    "symlink_rejected",
                    format!("symlink or reparse point `{name}` rejected in `{plugin_id}`"),
                    None,
                ));
            }
            EntryKind::Directory => {
                return Err(domain_err(
                    "subdirectory_rejected",
                    format!("nested directory `{name}` is forbidden in `{plugin_id}`"),
                    None,
                ));
            }
            EntryKind::Other => {
                return Err(domain_err(
                    "special_entry_rejected",
                    format!("non-regular entry `{name}` rejected in `{plugin_id}`"),
                    None,
                ));
            }
        }
        if observed_files.len() >= MAXIMUM_FILES_PER_PLUGIN {
            return Err(domain_err(
                "too_many_files",
                format!("plugin `{plugin_id}` exceeds {MAXIMUM_FILES_PER_PLUGIN} files"),
                None,
            ));
        }
        observed_files.insert(name);
    }

    if !observed_files.contains("plugin.json") {
        return Err(domain_err(
            "missing_manifest",
            format!("plugin `{plugin_id}` is missing plugin.json"),
            None,
        ));
    }

    let raw_plugin_json = read_bounded_regular_file(
        plugin_dir,
        "plugin.json",
        MAXIMUM_PLUGIN_JSON_BYTES,
        scan_budget_remaining,
    )?;
    let manifest: WorkspacePluginManifest =
        serde_json::from_slice(&raw_plugin_json).map_err(|e| {
            domain_err(
                "invalid_manifest",
                format!("malformed plugin.json in `{plugin_id}`: {e}"),
                None,
            )
        })?;
    manifest
        .validate(plugin_id)
        .map_err(|e| domain_err("invalid_manifest", e.0, None))?;

    let expected = manifest.expected_filenames();
    if observed_files
        .iter()
        .map(String::as_str)
        .ne(expected.iter().copied())
    {
        return Err(domain_err(
            "undeclared_files",
            format!(
                "plugin `{plugin_id}` file set {observed_files:?} does not match declared {expected:?}"
            ),
            None,
        ));
    }

    Ok((manifest, raw_plugin_json))
}

fn read_plugin_from_dir_handle(
    plugin_dir: &Directory,
    plugin_id: &str,
    scan_budget_remaining: &mut usize,
    cache: &VerifiedClosureCache,
) -> Result<VerifiedDiskPlugin, WorkspacePluginDomainError> {
    let (manifest, raw_plugin_json) = read_manifest(plugin_dir, plugin_id, scan_budget_remaining)?;
    let (name, limit, error) = match manifest.kind {
        WorkspacePluginKind::Declarative => {
            ("view.json", MAXIMUM_PLUGIN_VIEW_BYTES, "invalid_view")
        }
        WorkspacePluginKind::SandboxEsm => (
            "index.js",
            MAXIMUM_PLUGIN_MODULE_JS_BYTES,
            "invalid_sandbox_esm",
        ),
    };
    let source = read_bounded_regular_file(plugin_dir, name, limit, scan_budget_remaining)?;
    let style = manifest
        .style
        .as_deref()
        .map(|file| {
            read_bounded_regular_file(
                plugin_dir,
                file,
                MAXIMUM_PLUGIN_STYLE_CSS_BYTES,
                scan_budget_remaining,
            )
        })
        .transpose()?;
    let files: &[(&str, &[u8])] = match manifest.kind {
        WorkspacePluginKind::Declarative => {
            &[("plugin.json", &raw_plugin_json), ("view.json", &source)]
        }
        WorkspacePluginKind::SandboxEsm => match &style {
            Some(css) => &[
                ("index.js", &source),
                ("plugin.json", &raw_plugin_json),
                ("style.css", css),
            ],
            None => &[("index.js", &source), ("plugin.json", &raw_plugin_json)],
        },
    };
    let content_sha256 = compute_closure_sha256(&raw_plugin_json, manifest.kind, files);
    let payload = if let Some(hit) = cache.get(&content_sha256) {
        hit
    } else {
        let bytes = raw_plugin_json.len() + source.len() + style.as_ref().map_or(0, Vec::len);
        let payload = match manifest.kind {
            WorkspacePluginKind::Declarative => SurfacePayload::Declarative {
                view: serde_json::from_slice::<UiView>(&source).map_err(|e| {
                    domain_err(
                        "invalid_view",
                        format!("malformed view.json in `{plugin_id}`: {e}"),
                        None,
                    )
                })?,
                actions: manifest.actions,
            },
            WorkspacePluginKind::SandboxEsm => SurfacePayload::SandboxEsm {
                title: manifest.title.clone(),
                module_js: String::from_utf8(source).map_err(|_| {
                    domain_err("invalid_utf8", "index.js must be valid UTF-8", None)
                })?,
                style_css: style.map(String::from_utf8).transpose().map_err(|_| {
                    domain_err("invalid_utf8", "style.css must be valid UTF-8", None)
                })?,
                props: manifest.props,
                capabilities: manifest.capabilities.clone(),
            },
        };
        let mount = MountSurfaceRequest {
            surface_id: manifest.id,
            slot: manifest.slot,
            payload,
        };
        mount.validate().map_err(|e| domain_err(error, e.0, None))?;
        cache.insert(&content_sha256, mount.payload, bytes)
    };
    Ok(VerifiedDiskPlugin {
        title: manifest.title,
        slot: manifest.slot,
        kind: manifest.kind,
        capabilities: manifest.capabilities,
        content_sha256,
        payload,
    })
}

/// Opens `<workspace_root>/.rsi/plugins` no-follow if it exists (`Ok(None)` when `.rsi` or `.rsi/plugins` is absent).
pub(crate) fn open_existing_plugins_dir(
    workspace_root: &Path,
) -> Result<Option<Directory>, WorkspacePluginDomainError> {
    let root = open_absolute_directory_no_follow(workspace_root).map_err(|e| {
        if is_link_rejection(&e) {
            domain_err(
                "symlink_rejected",
                format!("workspace root rejected link traversal: {e}"),
                None,
            )
        } else {
            domain_err(
                "workspace_unavailable",
                format!("cannot open workspace root: {e}"),
                None,
            )
        }
    })?;
    let rsi_dir = match open_relative_directory_no_follow(&root, Path::new(".rsi")) {
        Ok(dir) => dir,
        Err(e) if is_link_rejection(&e) => {
            return Err(domain_err(
                "symlink_rejected",
                format!("`.rsi` cannot be a symlink or non-directory: {e}"),
                None,
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(domain_err("io_error", format!("open `.rsi`: {e}"), None)),
    };
    match open_relative_directory_no_follow(&rsi_dir, Path::new("plugins")) {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if is_link_rejection(&e) => Err(domain_err(
            "symlink_rejected",
            format!("`.rsi/plugins` cannot be a symlink or non-directory: {e}"),
            None,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(domain_err(
            "io_error",
            format!("open `.rsi/plugins`: {e}"),
            None,
        )),
    }
}

/// Restores any `.backup-<plugin_id>` left behind if a prior overwrite crashed between
/// moving `<plugin_id>` aside and renaming `.tmp-stage-<nonce>` into place (`R3`).
pub(crate) fn recover_interrupted_backups(
    plugins_dir: &Directory,
) -> Result<(), WorkspacePluginDomainError> {
    let mut backups = Vec::new();
    let mut visited = 0_usize;
    for entry_res in plugins_dir
        .entries()
        .map_err(|e| domain_err("io_error", format!("enumerate .rsi/plugins: {e}"), None))?
    {
        visited += 1;
        if visited > MAXIMUM_VISITED_PLUGIN_DENTRIES {
            break;
        }
        let entry = entry_res
            .map_err(|e| domain_err("io_error", format!("dir entry .rsi/plugins: {e}"), None))?;
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        if let Some(target_id) = name.strip_prefix(".backup-")
            && plugin_id_valid(target_id)
        {
            backups.push((name.to_owned(), target_id.to_owned()));
        }
    }
    if backups.is_empty() {
        return Ok(());
    }
    let mut mutated = false;
    for (backup_name, target_id) in backups {
        match plugins_dir.child_kind(Path::new(&target_id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                rename_directory_in_parent(plugins_dir, &backup_name, &target_id).map_err(
                    |re| {
                        domain_err(
                            "io_error",
                            format!(
                                "restore interrupted backup `{backup_name}` -> `{target_id}`: {re}"
                            ),
                            None,
                        )
                    },
                )?;
                mutated = true;
            }
            Ok(EntryKind::Directory) => {
                remove_child_tree_no_follow(plugins_dir, OsStr::new(&backup_name)).map_err(
                    |re| {
                        domain_err(
                            "io_error",
                            format!("clean completed backup `{backup_name}`: {re}"),
                            None,
                        )
                    },
                )?;
                mutated = true;
            }
            _ => {}
        }
    }
    if mutated {
        plugins_dir.sync_all().map_err(|e| {
            domain_err("io_error", format!("sync .rsi/plugins recovery: {e}"), None)
        })?;
    }
    Ok(())
}

/// Lists candidate `<plugin_id>` directory names inside `.rsi/plugins`, ignoring dot-prefixed entries
/// and bounding visited dentries to `MAXIMUM_VISITED_PLUGIN_DENTRIES` (`R36`).
pub(crate) fn list_plugin_dir_candidates(
    plugins_dir: &Directory,
) -> Result<(Vec<(String, EntryKind)>, bool), WorkspacePluginDomainError> {
    let mut items = Vec::new();
    let mut visited = 0_usize;
    let mut truncated = false;
    for entry_res in plugins_dir
        .entries()
        .map_err(|e| domain_err("io_error", format!("enumerate .rsi/plugins: {e}"), None))?
    {
        let entry = entry_res
            .map_err(|e| domain_err("io_error", format!("dir entry .rsi/plugins: {e}"), None))?;
        let os_name = entry.file_name();
        let Some(name_ref) = os_name.to_str() else {
            visited += 1;
            if visited > MAXIMUM_VISITED_PLUGIN_DENTRIES {
                truncated = true;
                break;
            }
            continue;
        };
        if matches!(name_ref, "." | "..") {
            continue;
        }
        visited += 1;
        if visited > MAXIMUM_VISITED_PLUGIN_DENTRIES {
            truncated = true;
            break;
        }
        // Ignore `.tmp-stage-<nonce>`, `.backup-<id>`, `.git`, etc.!
        if name_ref.starts_with('.') {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| domain_err("io_error", format!("stat `{name_ref}`: {e}"), None))?;
        items.push((name_ref.to_owned(), kind));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    if items.len() > MAXIMUM_DISCOVERED_PLUGINS {
        truncated = true;
        items.truncate(MAXIMUM_DISCOVERED_PLUGINS);
    }
    Ok((items, truncated))
}

fn ensure_child_directory_no_follow(
    parent: &Directory,
    name: &str,
) -> Result<Directory, WorkspacePluginDomainError> {
    match open_relative_directory_no_follow(parent, Path::new(name)) {
        Ok(dir) => Ok(dir),
        Err(e) if is_link_rejection(&e) => Err(domain_err(
            "symlink_rejected",
            format!("`{name}` cannot be a symlink or non-directory: {e}"),
            None,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match create_directory_no_follow(parent, OsStr::new(name)) {
                Ok(dir) => {
                    parent.sync_all().map_err(|se| {
                        domain_err(
                            "io_error",
                            format!("sync parent after mkdir `{name}`: {se}"),
                            None,
                        )
                    })?;
                    Ok(dir)
                }
                Err(DirectoryCreationError::NotCreated(err))
                    if err.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    open_relative_directory_no_follow(parent, Path::new(name))
                        .map_err(|e2| domain_err("io_error", format!("open `{name}`: {e2}"), None))
                }
                Err(err) => Err(domain_err(
                    "io_error",
                    format!("create `{name}`: {err}"),
                    None,
                )),
            }
        }
        Err(e) => Err(domain_err("io_error", format!("open `{name}`: {e}"), None)),
    }
}

fn rename_directory_in_parent(
    parent: &Directory,
    source: &str,
    destination: &str,
) -> std::io::Result<()> {
    parent.publish_child(
        Path::new(source),
        Path::new(destination),
        EntryKind::Directory,
        false,
    )
}

/// Phase 1 of two-phase graduation: reclaims stale `.stage-*` directories, stages files into
/// `.rsi/plugins/.stage-<nonce>`, `sync_all`s files and directories, and atomically publishes
/// `<plugin_id>`, returning the exact `ContentSha256` and declared capabilities.
pub(crate) fn stage_and_publish_graduated_plugin(
    workspace_root: &Path,
    plugin_id: &str,
    surface: &PublishedSurface,
    overwrite: bool,
    cache: &VerifiedClosureCache,
) -> Result<(String, Vec<rsi_session_surfaces_api::SandboxCapability>), WorkspacePluginDomainError>
{
    if !plugin_id_valid(plugin_id) {
        return Err(domain_err("invalid_plugin_id", "invalid plugin_id", None));
    }
    let root = open_absolute_directory_no_follow(workspace_root).map_err(|e| {
        domain_err(
            "workspace_unavailable",
            format!("open workspace root: {e}"),
            None,
        )
    })?;
    let rsi_dir = ensure_child_directory_no_follow(&root, ".rsi")?;
    let plugins_dir = ensure_child_directory_no_follow(&rsi_dir, "plugins")?;

    // R3: First restore any interrupted `.backup-<id>` before sweeping abandoned `.tmp-stage-*` / `.stage-*` dirs!
    recover_interrupted_backups(&plugins_dir)?;

    let mut visited_sweep = 0_usize;
    for entry_res in plugins_dir
        .entries()
        .map_err(|e| domain_err("io_error", format!("enumerate .rsi/plugins: {e}"), None))?
    {
        visited_sweep += 1;
        if visited_sweep > MAXIMUM_VISITED_PLUGIN_DENTRIES {
            break;
        }
        let entry =
            entry_res.map_err(|e| domain_err("io_error", format!("dir entry: {e}"), None))?;
        let os_name = entry.file_name();
        if let Some(name) = os_name.to_str()
            && (name.starts_with(".tmp-stage-") || name.starts_with(".stage-"))
        {
            let _ = remove_child_tree_no_follow(&plugins_dir, OsStr::new(name));
        }
    }

    let exists = match plugins_dir.child_kind(Path::new(plugin_id)) {
        Ok(EntryKind::Directory) => true,
        Ok(_) => {
            return Err(domain_err(
                "invalid_existing_entry",
                format!("existing `.rsi/plugins/{plugin_id}` is not a regular directory"),
                None,
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(domain_err(
                "io_error",
                format!("stat `.rsi/plugins/{plugin_id}`: {e}"),
                None,
            ));
        }
    };
    if exists && !overwrite {
        return Err(domain_err(
            "already_exists",
            format!(
                "workspace plugin `{plugin_id}` already exists (pass overwrite: true to replace)"
            ),
            None,
        ));
    }

    let mut nonce_bytes = [0_u8; 16];
    getrandom::fill(&mut nonce_bytes)
        .map_err(|e| domain_err("io_error", format!("entropy failed: {e}"), None))?;
    let nonce_hex = hex::encode(nonce_bytes);
    let stage_name = format!(".tmp-stage-{nonce_hex}");

    let stage_dir = create_directory_no_follow(&plugins_dir, OsStr::new(&stage_name))
        .map_err(|e| domain_err("io_error", format!("create `{stage_name}`: {e}"), None))?;

    let write_stage_file = |name: &str, bytes: &[u8]| -> Result<(), WorkspacePluginDomainError> {
        let mut f = create_relative_private_file_no_follow(&stage_dir, Path::new(name))
            .map_err(|e| domain_err("io_error", format!("create `{name}`: {e}"), None))?;
        f.write_all(bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| domain_err("io_error", format!("write `{name}`: {e}"), None))
    };

    let (manifest, files_to_write): (WorkspacePluginManifest, Vec<(&'static str, Vec<u8>)>) =
        match &surface.payload {
            SurfacePayload::Declarative { view, actions } => {
                let view_bytes = serde_json::to_vec_pretty(view)
                    .map_err(|e| domain_err("serialize_error", e.to_string(), None))?;
                let manifest = WorkspacePluginManifest {
                    format_version: 1,
                    id: plugin_id.to_owned(),
                    title: if view.title.trim().is_empty() {
                        plugin_id.to_owned()
                    } else {
                        view.title.clone()
                    },
                    slot: surface.slot,
                    kind: WorkspacePluginKind::Declarative,
                    actions: actions.clone(),
                    style: None,
                    props: serde_json::Value::Null,
                    capabilities: Vec::new(),
                };
                (manifest, vec![("view.json", view_bytes)])
            }
            SurfacePayload::SandboxEsm {
                title,
                module_js,
                style_css,
                props,
                capabilities,
            } => {
                let has_css = style_css.as_ref().is_some_and(|s| !s.is_empty());
                let manifest = WorkspacePluginManifest {
                    format_version: 1,
                    id: plugin_id.to_owned(),
                    title: title.clone(),
                    slot: surface.slot,
                    kind: WorkspacePluginKind::SandboxEsm,
                    actions: BTreeMap::new(),
                    style: has_css.then(|| "style.css".into()),
                    props: props.clone(),
                    capabilities: capabilities.clone(),
                };
                let mut payload_files = vec![("index.js", module_js.as_bytes().to_vec())];
                if let Some(css) = style_css
                    && !css.is_empty()
                {
                    payload_files.push(("style.css", css.as_bytes().to_vec()));
                }
                (manifest, payload_files)
            }
        };

    manifest
        .validate(plugin_id)
        .map_err(|e| domain_err("invalid_manifest", e.0, None))?;
    let plugin_json_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| domain_err("serialize_error", e.to_string(), None))?;

    let mut all_files: BTreeMap<&'static str, Vec<u8>> = BTreeMap::new();
    all_files.insert("plugin.json", plugin_json_bytes.clone());
    for (name, bytes) in files_to_write {
        all_files.insert(name, bytes);
    }

    let write_and_verify_res = (|| -> Result<VerifiedDiskPlugin, WorkspacePluginDomainError> {
        for (name, bytes) in &all_files {
            write_stage_file(name, bytes)?;
        }
        stage_dir
            .sync_all()
            .map_err(|e| domain_err("io_error", format!("sync stage dir: {e}"), None))?;
        // R21: Validate staged directory through the exact reader path BEFORE renaming into `<plugin_id>`!
        let mut verify_budget = MAXIMUM_SCAN_TOTAL_BYTES;
        read_plugin_from_dir_handle(&stage_dir, plugin_id, &mut verify_budget, cache)
    })();
    drop(stage_dir);
    let verified = match write_and_verify_res {
        Ok(v) => v,
        Err(err) => {
            let _ = remove_child_tree_no_follow(&plugins_dir, OsStr::new(&stage_name));
            return Err(err);
        }
    };
    let content_sha256 = verified.content_sha256;

    if exists {
        // R3: `.backup-<plugin_id>` is never swept blindly; if interrupted before `<plugin_id>` is renamed in,
        // `recover_interrupted_backups` restores `.backup-<plugin_id>` -> `<plugin_id>`!
        let backup_name = format!(".backup-{plugin_id}");
        let _ = remove_child_tree_no_follow(&plugins_dir, OsStr::new(&backup_name));
        rename_directory_in_parent(&plugins_dir, plugin_id, &backup_name).map_err(|e| {
            let _ = remove_child_tree_no_follow(&plugins_dir, OsStr::new(&stage_name));
            domain_err(
                "io_error",
                format!("move previous `{plugin_id}` aside: {e}"),
                None,
            )
        })?;
        if let Err(e) = rename_directory_in_parent(&plugins_dir, &stage_name, plugin_id) {
            let _ = rename_directory_in_parent(&plugins_dir, &backup_name, plugin_id);
            let _ = plugins_dir.sync_all();
            let _ = remove_child_tree_no_follow(&plugins_dir, OsStr::new(&stage_name));
            return Err(domain_err(
                "io_error",
                format!("publish `{plugin_id}` failed: {e}"),
                None,
            ));
        }
        plugins_dir.sync_all().map_err(|e| {
            domain_err(
                "io_error",
                format!("sync `.rsi/plugins` after publish: {e}"),
                None,
            )
        })?;
        remove_child_tree_no_follow(&plugins_dir, OsStr::new(&backup_name)).map_err(|e| {
            domain_err(
                "io_error",
                format!("remove superseded backup `{backup_name}`: {e}"),
                None,
            )
        })?;
        plugins_dir.sync_all().map_err(|e| {
            domain_err(
                "io_error",
                format!("sync `.rsi/plugins` after backup cleanup: {e}"),
                None,
            )
        })?;
    } else if let Err(e) = rename_directory_in_parent(&plugins_dir, &stage_name, plugin_id) {
        let _ = remove_child_tree_no_follow(&plugins_dir, OsStr::new(&stage_name));
        let code = if e.kind() == std::io::ErrorKind::AlreadyExists {
            "already_exists"
        } else {
            "io_error"
        };
        return Err(domain_err(
            code,
            format!("publish `{plugin_id}` failed: {e}"),
            None,
        ));
    } else {
        plugins_dir.sync_all().map_err(|e| {
            domain_err(
                "io_error",
                format!("sync `.rsi/plugins` after publish: {e}"),
                None,
            )
        })?;
    }

    Ok((content_sha256, verified.capabilities))
}
