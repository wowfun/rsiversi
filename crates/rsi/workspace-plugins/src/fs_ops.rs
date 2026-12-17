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
    borrow::Cow,
    collections::VecDeque,
    ffi::OsStr,
    io::{Read as _, Write as _},
    path::Path,
    sync::{Arc, Mutex},
};

const MAXIMUM_VERIFIED_CLOSURE_ENTRIES: usize = 64;
const MAXIMUM_VERIFIED_CLOSURE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct VerifiedDiskPlugin {
    pub title: String,
    pub slot: SurfaceSlot,
    pub kind: WorkspacePluginKind,
    pub capabilities: Vec<SandboxCapability>,
    pub content_sha256: String,
    pub payload: Arc<SurfacePayload>,
}

#[derive(Debug)]
struct VerifiedClosure {
    id: String,
    manifest: Vec<u8>,
    view_json: Vec<u8>,
    plugin: VerifiedDiskPlugin,
}

impl VerifiedClosure {
    fn files(&self) -> (&[u8], Option<&[u8]>) {
        match &*self.plugin.payload {
            SurfacePayload::Declarative { .. } => (&self.view_json, None),
            SurfacePayload::SandboxEsm {
                module_js,
                style_css,
                ..
            } => (
                module_js.as_bytes(),
                style_css.as_deref().map(str::as_bytes),
            ),
        }
    }

    fn source_bytes(&self) -> usize {
        let (source, style) = self.files();
        self.manifest.len() + source.len() + style.map_or(0, <[u8]>::len)
    }
}

#[derive(Debug, Default)]
struct VerifiedClosureCacheState {
    entries: VecDeque<Arc<VerifiedClosure>>,
    total_bytes: usize,
}

impl VerifiedClosureCacheState {
    fn select(
        &mut self,
        matches: impl Fn(&VerifiedClosure) -> bool,
    ) -> Option<Arc<VerifiedClosure>> {
        let index = self.entries.iter().rposition(|entry| matches(entry))?;
        let selected = self.entries.remove(index)?;
        self.entries.push_back(Arc::clone(&selected));
        Some(selected)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct VerifiedClosureCache(Arc<Mutex<VerifiedClosureCacheState>>);

impl VerifiedClosureCache {
    fn find(&self, id: &str, manifest: &[u8]) -> Option<Arc<VerifiedClosure>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .select(|e| e.id == id && e.manifest == manifest)
    }

    fn insert(&self, entry: VerifiedClosure) -> Arc<VerifiedClosure> {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A prior version or a concurrent reader can already have this exact closure.
        if let Some(existing) =
            state.select(|e| e.plugin.content_sha256 == entry.plugin.content_sha256)
        {
            return existing;
        }
        let bytes = entry.source_bytes();
        while state.entries.len() >= MAXIMUM_VERIFIED_CLOSURE_ENTRIES
            || state.total_bytes + bytes > MAXIMUM_VERIFIED_CLOSURE_BYTES
        {
            let removed = state
                .entries
                .pop_front()
                .expect("a single bounded plugin fits");
            state.total_bytes -= removed.source_bytes();
        }
        state.total_bytes += bytes;
        let entry = Arc::new(entry);
        state.entries.push_back(Arc::clone(&entry));
        entry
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
    let open = || open_relative_directory_no_follow(plugins_dir, Path::new(plugin_id));
    let directory = open()
        .or_else(|error| {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error);
            }
            let backup = format!(".backup-{plugin_id}");
            if !matches!(
                plugins_dir.child_kind(Path::new(&backup)),
                Ok(EntryKind::Directory)
            ) {
                return Err(error);
            }
            match rename_directory_in_parent(plugins_dir, &backup, plugin_id) {
                Ok(()) => plugins_dir.sync_all()?,
                // Another reader or the publisher may already have filled this name.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
                    ) => {}
                Err(e) => return Err(e),
            }
            open()
        })
        .map_err(|e| {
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

fn plugin_filenames(
    plugin_dir: &Directory,
    plugin_id: &str,
) -> Result<Vec<String>, WorkspacePluginDomainError> {
    let mut observed_files = Vec::new();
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
        observed_files.push(name);
    }

    if !observed_files.iter().any(|name| name == "plugin.json") {
        return Err(domain_err(
            "missing_manifest",
            format!("plugin `{plugin_id}` is missing plugin.json"),
            None,
        ));
    }

    observed_files.sort_unstable();
    Ok(observed_files)
}

fn parse_manifest(
    plugin_id: &str,
    bytes: &[u8],
) -> Result<WorkspacePluginManifest<'static>, WorkspacePluginDomainError> {
    let manifest: WorkspacePluginManifest<'_> = serde_json::from_slice(bytes).map_err(|e| {
        domain_err(
            "invalid_manifest",
            format!("malformed plugin.json in `{plugin_id}`: {e}"),
            None,
        )
    })?;
    manifest
        .validate(plugin_id)
        .map_err(|e| domain_err("invalid_manifest", e.0, None))?;
    Ok(manifest)
}

fn read_plugin_from_dir_handle(
    plugin_dir: &Directory,
    plugin_id: &str,
    scan_budget_remaining: &mut usize,
    cache: &VerifiedClosureCache,
) -> Result<VerifiedDiskPlugin, WorkspacePluginDomainError> {
    let observed = plugin_filenames(plugin_dir, plugin_id)?;
    let raw_plugin_json = read_bounded_regular_file(
        plugin_dir,
        "plugin.json",
        MAXIMUM_PLUGIN_JSON_BYTES,
        scan_budget_remaining,
    )?;
    let cached = cache.find(plugin_id, &raw_plugin_json);
    let (kind, styled, parsed) = if let Some(entry) = &cached {
        (entry.plugin.kind, entry.files().1.is_some(), None)
    } else {
        let manifest = parse_manifest(plugin_id, &raw_plugin_json)?;
        (manifest.kind, manifest.style.is_some(), Some(manifest))
    };
    let expected: &[&str] = match kind {
        WorkspacePluginKind::Declarative => &["plugin.json", "view.json"],
        WorkspacePluginKind::SandboxEsm if styled => &["index.js", "plugin.json", "style.css"],
        WorkspacePluginKind::SandboxEsm => &["index.js", "plugin.json"],
    };
    if observed != expected {
        return Err(domain_err(
            "undeclared_files",
            format!(
                "plugin `{plugin_id}` file set {observed:?} does not match declared {expected:?}"
            ),
            None,
        ));
    }

    let (name, limit) = match kind {
        WorkspacePluginKind::Declarative => ("view.json", MAXIMUM_PLUGIN_VIEW_BYTES),
        WorkspacePluginKind::SandboxEsm => ("index.js", MAXIMUM_PLUGIN_MODULE_JS_BYTES),
    };
    let source = read_bounded_regular_file(plugin_dir, name, limit, scan_budget_remaining)?;
    let style = styled
        .then(|| {
            read_bounded_regular_file(
                plugin_dir,
                "style.css",
                MAXIMUM_PLUGIN_STYLE_CSS_BYTES,
                scan_budget_remaining,
            )
        })
        .transpose()?;
    if let Some(entry) = cached
        && entry.files() == (source.as_slice(), style.as_deref())
    {
        return Ok(entry.plugin.clone());
    }
    let manifest = match parsed {
        Some(manifest) => manifest,
        None => parse_manifest(plugin_id, &raw_plugin_json)?,
    };
    verify_closure(manifest, raw_plugin_json, source, style, cache)
}

fn verify_closure(
    manifest: WorkspacePluginManifest<'_>,
    raw_plugin_json: Vec<u8>,
    source: Vec<u8>,
    style: Option<Vec<u8>>,
    cache: &VerifiedClosureCache,
) -> Result<VerifiedDiskPlugin, WorkspacePluginDomainError> {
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
    let mut view_json = Vec::new();
    let error = match manifest.kind {
        WorkspacePluginKind::Declarative => "invalid_view",
        WorkspacePluginKind::SandboxEsm => "invalid_sandbox_esm",
    };
    let payload = match manifest.kind {
        WorkspacePluginKind::Declarative => {
            view_json = source;
            SurfacePayload::Declarative {
                view: serde_json::from_slice::<UiView>(&view_json).map_err(|e| {
                    domain_err(
                        "invalid_view",
                        format!("malformed view.json in `{}`: {e}", manifest.id),
                        None,
                    )
                })?,
                actions: manifest.actions.into_owned(),
            }
        }
        WorkspacePluginKind::SandboxEsm => SurfacePayload::SandboxEsm {
            title: manifest.title.clone(),
            module_js: String::from_utf8(source)
                .map_err(|_| domain_err("invalid_utf8", "index.js must be valid UTF-8", None))?,
            style_css: style
                .map(String::from_utf8)
                .transpose()
                .map_err(|_| domain_err("invalid_utf8", "style.css must be valid UTF-8", None))?,
            props: manifest.props.into_owned(),
            capabilities: manifest.capabilities.clone(),
        },
    };
    let mount = MountSurfaceRequest {
        surface_id: manifest.id,
        slot: manifest.slot,
        payload,
    };
    mount.validate().map_err(|e| domain_err(error, e.0, None))?;
    Ok(cache
        .insert(VerifiedClosure {
            id: mount.surface_id,
            manifest: raw_plugin_json,
            view_json,
            plugin: VerifiedDiskPlugin {
                title: manifest.title,
                slot: manifest.slot,
                kind: manifest.kind,
                capabilities: manifest.capabilities,
                content_sha256,
                payload: Arc::new(mount.payload),
            },
        })
        .plugin
        .clone())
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

fn recover_before_publication(plugins_dir: &Directory) -> Result<(), WorkspacePluginDomainError> {
    let mut backups = Vec::new();
    let mut abandoned = Vec::new();
    let entries = plugins_dir
        .entries()
        .map_err(|e| domain_err("io_error", format!("enumerate .rsi/plugins: {e}"), None))?;
    for entry in entries.take(MAXIMUM_VISITED_PLUGIN_DENTRIES) {
        let entry = entry
            .map_err(|e| domain_err("io_error", format!("dir entry .rsi/plugins: {e}"), None))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some(id) = name.strip_prefix(".backup-")
            && plugin_id_valid(id)
            && matches!(entry.file_type(), Ok(EntryKind::Directory))
        {
            backups.push(name);
        } else if name.starts_with(".tmp-stage-") || name.starts_with(".stage-") {
            abandoned.push(name);
        }
    }
    let mut mutated = false;
    for backup_name in backups {
        let target_id = &backup_name[".backup-".len()..];
        match plugins_dir.child_kind(Path::new(target_id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                rename_directory_in_parent(plugins_dir, &backup_name, target_id).map_err(|re| {
                    domain_err(
                        "io_error",
                        format!(
                            "restore interrupted backup `{backup_name}` -> `{target_id}`: {re}"
                        ),
                        None,
                    )
                })?;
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
    for stage in abandoned {
        let _ = remove_child_tree_no_follow(plugins_dir, OsStr::new(&stage));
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
    let mut interrupted = Vec::new();
    let mut truncated = false;
    let entries = plugins_dir
        .entries()
        .map_err(|e| domain_err("io_error", format!("enumerate .rsi/plugins: {e}"), None))?;
    for (visited, entry) in entries.enumerate() {
        if visited == MAXIMUM_VISITED_PLUGIN_DENTRIES {
            truncated = true;
            break;
        }
        let entry = entry
            .map_err(|e| domain_err("io_error", format!("dir entry .rsi/plugins: {e}"), None))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            if let Some(id) = name.strip_prefix(".backup-")
                && plugin_id_valid(id)
                && matches!(entry.file_type(), Ok(EntryKind::Directory))
            {
                interrupted.push((id.to_owned(), EntryKind::Directory));
            }
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| domain_err("io_error", format!("stat `{name}`: {e}"), None))?;
        items.push((name, kind));
    }
    // Keep the actual entry (including a rejected link) ahead of any backup.
    items.extend(interrupted);
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items.dedup_by(|a, b| a.0 == b.0);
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

fn write_surface(
    stage_dir: &Directory,
    plugin_id: &str,
    surface: &PublishedSurface,
) -> Result<(), WorkspacePluginDomainError> {
    let write = |name: &str, bytes: &[u8]| {
        let mut f = create_relative_private_file_no_follow(stage_dir, Path::new(name))
            .map_err(|e| domain_err("io_error", format!("create `{name}`: {e}"), None))?;
        f.write_all(bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| domain_err("io_error", format!("write `{name}`: {e}"), None))
    };
    let serialize_error = |e: serde_json::Error| domain_err("serialize_error", e.to_string(), None);
    let manifest = match &surface.payload {
        SurfacePayload::Declarative { view, actions } => {
            write(
                "view.json",
                &serde_json::to_vec(view).map_err(serialize_error)?,
            )?;
            WorkspacePluginManifest {
                format_version: 1,
                id: plugin_id.to_owned(),
                title: if view.title.trim().is_empty() {
                    plugin_id.to_owned()
                } else {
                    view.title.clone()
                },
                slot: surface.slot,
                kind: WorkspacePluginKind::Declarative,
                actions: Cow::Borrowed(actions),
                style: None,
                props: Cow::default(),
                capabilities: Vec::new(),
            }
        }
        SurfacePayload::SandboxEsm {
            title,
            module_js,
            style_css,
            props,
            capabilities,
        } => {
            write("index.js", module_js.as_bytes())?;
            let style = if let Some(css) = style_css.as_ref().filter(|s| !s.is_empty()) {
                write("style.css", css.as_bytes())?;
                Some("style.css".into())
            } else {
                None
            };
            WorkspacePluginManifest {
                format_version: 1,
                id: plugin_id.to_owned(),
                title: title.clone(),
                slot: surface.slot,
                kind: WorkspacePluginKind::SandboxEsm,
                actions: Cow::default(),
                style,
                props: Cow::Borrowed(props),
                capabilities: capabilities.clone(),
            }
        }
    };
    write(
        "plugin.json",
        &serde_json::to_vec(&manifest).map_err(serialize_error)?,
    )
}

/// Stage private files, check them through the delivery reader and publish the directory.
pub(crate) fn stage_and_publish_graduated_plugin(
    workspace_root: &Path,
    plugin_id: &str,
    surface: &PublishedSurface,
    overwrite: bool,
    cache: &VerifiedClosureCache,
) -> Result<(String, Vec<SandboxCapability>), WorkspacePluginDomainError> {
    let root = open_absolute_directory_no_follow(workspace_root).map_err(|e| {
        domain_err(
            "workspace_unavailable",
            format!("open workspace root: {e}"),
            None,
        )
    })?;
    let rsi_dir = ensure_child_directory_no_follow(&root, ".rsi")?;
    let plugins_dir = ensure_child_directory_no_follow(&rsi_dir, "plugins")?;

    recover_before_publication(&plugins_dir)?;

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

    let write_and_verify_res = (|| {
        write_surface(&stage_dir, plugin_id, surface)?;
        stage_dir
            .sync_all()
            .map_err(|e| domain_err("io_error", format!("sync stage dir: {e}"), None))?;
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
    publish_stage(&plugins_dir, &stage_name, plugin_id, exists)?;
    Ok((verified.content_sha256, verified.capabilities))
}

fn publish_stage(
    plugins_dir: &Directory,
    stage_name: &str,
    plugin_id: &str,
    exists: bool,
) -> Result<(), WorkspacePluginDomainError> {
    let backup = exists.then(|| format!(".backup-{plugin_id}"));
    let discard_stage = || {
        let _ = remove_child_tree_no_follow(plugins_dir, OsStr::new(stage_name));
    };
    if let Some(name) = &backup {
        rename_directory_in_parent(plugins_dir, plugin_id, name).map_err(|e| {
            discard_stage();
            domain_err(
                "io_error",
                format!("move previous `{plugin_id}` aside: {e}"),
                None,
            )
        })?;
    }
    if let Err(e) = rename_directory_in_parent(plugins_dir, stage_name, plugin_id) {
        if let Some(name) = &backup {
            let _ = rename_directory_in_parent(plugins_dir, name, plugin_id);
            let _ = plugins_dir.sync_all();
        }
        discard_stage();
        let code = if !exists && e.kind() == std::io::ErrorKind::AlreadyExists {
            "already_exists"
        } else {
            "io_error"
        };
        return Err(domain_err(
            code,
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
    if let Some(name) = backup {
        remove_child_tree_no_follow(plugins_dir, OsStr::new(&name)).map_err(|e| {
            domain_err(
                "io_error",
                format!("remove superseded backup `{name}`: {e}"),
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
    }
    Ok(())
}

#[cfg(test)]
fn plugin_fixture() -> (tempfile::TempDir, Directory) {
    let root = tempfile::tempdir().unwrap();
    let path = rsi_workspace_protocol::canonical_native_path(root.path().canonicalize().unwrap());
    let dir = open_absolute_directory_no_follow(&path).unwrap();
    (root, dir)
}

#[test]
fn publication_cannot_remove_a_backup_that_appeared_after_recovery() {
    let (root, plugins) = plugin_fixture();
    let path = root.path();
    std::fs::create_dir(path.join("chart")).unwrap();
    std::fs::write(path.join("chart/index.js"), b"original").unwrap();
    recover_before_publication(&plugins).unwrap();
    std::fs::create_dir(path.join(".tmp-stage-new")).unwrap();
    std::fs::create_dir(path.join(".backup-chart")).unwrap();
    std::fs::write(path.join(".backup-chart/keep"), b"later").unwrap();

    let result = publish_stage(&plugins, ".tmp-stage-new", "chart", true);
    assert!(result.is_err());
    assert_eq!(
        std::fs::read(path.join(".backup-chart/keep")).unwrap(),
        b"later"
    );
    assert_eq!(
        std::fs::read(path.join("chart/index.js")).unwrap(),
        b"original"
    );
    assert!(!path.join(".tmp-stage-new").exists());
}

#[test]
fn cached_view_requires_the_same_directory_file_set_and_exact_json_bytes() {
    let (root, dir) = plugin_fixture();
    let path = root.path();
    let cache = VerifiedClosureCache::default();
    let manifest = br#"{"format_version":1,"id":"card","title":"Card","kind":"declarative"}"#;
    let view = br#"{"title":"Card","elements":[{"kind":"text","text":"ok"}]}"#;
    std::fs::write(path.join("plugin.json"), manifest).unwrap();
    std::fs::write(path.join("view.json"), view).unwrap();
    let size = manifest.len() + view.len();
    let read = |id: &str, mut available: usize| {
        read_plugin_from_dir_handle(&dir, id, &mut available, &cache)
    };
    let first = read("card", size).unwrap();
    let next = read("card", size).unwrap();
    assert!(Arc::ptr_eq(&first.payload, &next.payload));
    assert_eq!(
        read("card", size - 1).unwrap_err().code,
        "scan_budget_exceeded"
    );
    assert_eq!(read("alias", size).unwrap_err().code, "invalid_manifest");
    std::fs::write(path.join("extra"), b"").unwrap();
    assert_eq!(read("card", size).unwrap_err().code, "undeclared_files");
    std::fs::remove_file(path.join("extra")).unwrap();

    for (name, original) in [
        ("view.json", view.as_slice()),
        ("plugin.json", manifest.as_slice()),
    ] {
        std::fs::write(path.join(name), [original, b" "].concat()).unwrap();
        let changed = read("card", size + 1).unwrap();
        assert_eq!(first.payload, changed.payload);
        assert_ne!(first.content_sha256, changed.content_sha256);
        std::fs::write(path.join(name), original).unwrap();
        let restored = read("card", size).unwrap();
        assert!(Arc::ptr_eq(&first.payload, &restored.payload));
    }
}

#[test]
fn closure_cache_counts_json_script_and_style_once_and_evicts_by_both_limits() {
    let (root, dir) = plugin_fixture();
    let path = root.path();
    let manifest = br#"{"format_version":1,"id":"chart","title":"Chart","kind":"sandbox_esm","style":"style.css"}"#;
    let style = b"chart {}";
    std::fs::write(path.join("plugin.json"), manifest).unwrap();
    std::fs::write(path.join("style.css"), style).unwrap();

    for len in [10, MAXIMUM_PLUGIN_MODULE_JS_BYTES] {
        let cache = VerifiedClosureCache::default();
        let mut module = vec![b'x'; len];
        let size = manifest.len() + style.len() + len;
        let capacity = MAXIMUM_VERIFIED_CLOSURE_ENTRIES.min(MAXIMUM_VERIFIED_CLOSURE_BYTES / size);
        for revision in 0..=capacity {
            module[0] = u8::try_from(revision + 33).unwrap();
            std::fs::write(path.join("index.js"), &module).unwrap();
            let mut available = size;
            read_plugin_from_dir_handle(&dir, "chart", &mut available, &cache).unwrap();
            assert_eq!(available, 0);
        }
        let state = cache.0.lock().unwrap();
        assert_eq!(state.entries.len(), capacity);
        assert_eq!(state.total_bytes, capacity * size);
        assert_eq!(state.entries[0].files().0[0], 34);
    }
}
