//! `HostProfile`- and `PackageLease`-governed `WebModuleGraph` (`1 current + up to 2 retiring + 1 candidate`).

use crate::{AssetError, AssetResult, SharedAssetPool, StoredAsset, kind};
use rsi_api_http::{AssetType, HttpAsset};
use rsi_api_protocol::{ApiError, ByteBudget, ProtocolDescriptor};
use rsi_counters::Mutex;
use rsi_packages::{ExportKind, PackageLease, PackageStore};
pub use rsi_ui_protocol::{WebBootManifest, WebBootModuleEntry, WebModuleAbi};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{Notify, watch};

const WORKBENCH_TREE_MAGIC: &[u8; 8] = b"RSITREE1";
const MAXIMUM_WORKBENCH_FILES: usize = 4096;
const MAXIMUM_TRAVERSED_ENTRIES: usize = 8192;
const MAXIMUM_DIRECTORY_DEPTH: usize = 32;
const MAXIMUM_ENABLED_MODULES: usize = 512;
const MAXIMUM_MODULE_STYLES: usize = 64;
/// Maximum encoded UTF-8 JSON bytes for a browser `web_public_config` payload (`16 KiB`).
pub const MAXIMUM_WEB_PUBLIC_CONFIG_BYTES: usize = 16 * 1024;
const MAXIMUM_WEB_PUBLIC_CONFIG_DEPTH: usize = 8;

fn validate_json_depth(value: &Value, depth: usize) -> AssetResult<()> {
    if depth > MAXIMUM_WEB_PUBLIC_CONFIG_DEPTH {
        return Err(AssetError::Invalid(
            "web_public_config exceeds maximum nesting depth".into(),
        ));
    }
    match value {
        Value::Array(items) => {
            for item in items {
                validate_json_depth(item, depth + 1)?;
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                validate_json_depth(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Maximum leased predecessor generations retained simultaneously alongside `current`.
pub const MAX_RETIRING_GENERATIONS: usize = 2;

/// Declarative specification of one `HostProfile`-enabled `web_module` package export.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnabledWebModuleSpec {
    /// Installed package identifier in `PackageStore`.
    pub package: String,
    /// Named `web_assets` export inside the package manifest.
    pub export: String,
    /// Client module ABI (`rsi-esm-v1`).
    pub abi: WebModuleAbi,
    /// Relative JavaScript entry path inside the `web_assets` export directory.
    pub entry: String,
    /// Optional relative CSS stylesheet paths inside the `web_assets` export directory.
    #[serde(default)]
    pub styles: Vec<String>,
    /// Optional bounded public JSON configuration injected into the client module (`<= 16 KiB`, depth `<= 8`).
    #[serde(default)]
    pub config: Option<Value>,
    /// Optional SHA-256 package digest pinned by the outer runtime resolver (fail-closed mismatch guard).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_digest: Option<String>,
}

/// Workbench input source staged into [`WebModuleGraph`].
#[derive(Clone, Copy, Debug)]
pub enum WorkbenchSource<'a> {
    /// Unpacked workbench directory (`index.html`, `assets/*.js`, `assets/*.css`, etc.) served directly.
    Directory(&'a Path),
    /// Regular `RSITREE1` archive file from an explicit `--assets` directory.
    Archive(&'a Path),
    /// Admitted `PackageLease` whose `workbench` `PayloadTree` was expanded at install.
    LeasedPackage(&'a Arc<PackageLease>),
}

/// Outcome returned when a staged candidate becomes the active `current` generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedModuleGraph {
    /// Newly published generation revision.
    pub revision: String,
    /// SHA-256 of `trusted_inline_styles` and core workbench files.
    pub core_sha256: String,
    /// Whether existing browser documents at the predecessor generation must reload cleanly.
    pub reload_required: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeHeader {
    format: u32,
    files: Vec<TreeFileEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeFileEntry {
    path: String,
    bytes: usize,
    digest: String,
    executable: bool,
}

#[derive(Debug)]
struct LoadedModule {
    export: String,
    entry_rel: String,
    style_rels: Vec<String>,
    boot: Arc<WebBootModuleEntry>,
    files: BTreeMap<String, StoredAsset>,
    lease_digest: String,
}

type EnabledModules = BTreeMap<String, Arc<LoadedModule>>;
type WorkbenchFiles = BTreeMap<String, StoredAsset>;

#[derive(Debug)]
struct WorkbenchCore {
    files: BTreeMap<String, StoredAsset>,
    sha256: String,
    package_digest: Option<String>,
    trusted_inline_styles: bool,
}

#[derive(Debug, Default)]
struct RetainedGraphLeases {
    _workbench_lease: Option<Arc<PackageLease>>,
    _module_leases: Vec<Arc<PackageLease>>,
}

/// Immutable generation owning verified workbench assets, enabled module assets, and `PackageLease`s.
#[derive(Debug)]
pub struct ModuleGraphGeneration {
    core: Arc<WorkbenchCore>,
    modules: EnabledModules,
    manifest: Arc<WebBootManifest>,
    rendered_html: HttpAsset,
    retained_leases: Mutex<RetainedGraphLeases>,
    leases: AtomicUsize,
}

impl ModuleGraphGeneration {
    /// Generation SHA-256 revision.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.manifest.revision
    }

    /// SHA-256 of `trusted_inline_styles` and core workbench files.
    #[must_use]
    pub fn core_sha256(&self) -> &str {
        &self.core.sha256
    }

    /// Whether this package contributes a module to the generation.
    #[must_use]
    pub fn has_module(&self, package: &str) -> bool {
        self.modules.contains_key(package)
    }

    /// The validated manifest embedded in this generation's document.
    #[must_use]
    pub fn boot_manifest(&self) -> &WebBootManifest {
        &self.manifest
    }
}

fn render_and_reserve_bootstrap_html(
    budget: &ByteBudget,
    index_asset: &StoredAsset,
    manifest: &WebBootManifest,
) -> AssetResult<HttpAsset> {
    const OPEN: &str = r#"<script id="rsi-web-boot" type="application/json">"#;
    const CLOSE: &str = "</script>";
    let mut json = Vec::new();
    manifest
        .write_json(&mut json)
        .map_err(|e| AssetError::Invalid(format!("invalid WebBootManifest: {e}")))?;
    rsi_counters::observe!(Encoding);
    let json = String::from_utf8(json).expect("serde_json writes UTF-8");
    let json = if json.contains('<') {
        json.replace('<', "\\u003c")
    } else {
        json
    };
    rsi_counters::observe!(Encoding);
    let raw_html = std::str::from_utf8(index_asset.file.resident().as_bytes())
        .map_err(|_| AssetError::Invalid("workbench index.html must be UTF-8".into()))?;
    let bytes = raw_html.len() + OPEN.len() + json.len() + CLOSE.len();
    let reservation = budget.reserve(bytes).map_err(|_| AssetError::Capacity)?;
    let (before, after) = raw_html.split_at(raw_html.find("</head>").unwrap_or(0));
    let mut rendered = String::with_capacity(bytes);
    for part in [before, OPEN, json.as_str(), CLOSE, after] {
        rendered.push_str(part);
    }
    let retained = reservation
        .retain_vec(rendered.into_bytes())
        .map_err(|_| AssetError::Capacity)?;
    Ok(HttpAsset {
        kind: AssetType::Html,
        bytes: retained,
        policy: index_asset.policy.clone(),
    })
}

#[derive(Debug, Default)]
struct GraphState {
    current: Option<Arc<ModuleGraphGeneration>>,
    retiring: Vec<Weak<ModuleGraphGeneration>>,
    candidate: Option<(u64, Arc<ModuleGraphGeneration>)>,
    next_id: u64,
}

fn prune_unleased_retiring(retiring: &mut Vec<Weak<ModuleGraphGeneration>>) {
    retiring.retain(|weak| {
        weak.upgrade()
            .is_some_and(|generation| generation.leases.load(Ordering::Acquire) > 0)
    });
}

/// `HostProfile`-governed `WebModuleGraph` sharing a `64 MiB` `ByteBudget` across `current`, up to 2 `retiring` generations, and `candidate`.
#[derive(Debug)]
pub struct WebModuleGraph {
    desktop_bridge: ProtocolDescriptor,
    shared_pool: SharedAssetPool,
    state: Mutex<GraphState>,
    changed: watch::Sender<Option<PublishedModuleGraph>>,
    lease_released: Arc<Notify>,
}

fn validate_portable_rel(path: &str) -> AssetResult<()> {
    if path.is_empty()
        || path.len() > 512
        || !path.is_ascii()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.split('/').any(|seg| {
            seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.starts_with('.')
                || seg
                    .bytes()
                    .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
        })
    {
        return Err(AssetError::Invalid(format!(
            "invalid module graph relative asset path: {path}"
        )));
    }
    Ok(())
}

fn parse_tree_index(cursor: &mut &fs::File) -> AssetResult<(TreeHeader, u64)> {
    let mut prefix = [0u8; 12];
    cursor.read_exact(&mut prefix).map_err(super::io_error)?;
    if &prefix[..8] != WORKBENCH_TREE_MAGIC {
        return Err(AssetError::Invalid("invalid workbench.tree magic".into()));
    }
    let header_len = u32::from_le_bytes(prefix[8..].try_into().expect("4-byte slice"));
    if header_len > 16 * 1024 * 1024 {
        return Err(AssetError::Invalid(
            "workbench.tree header exceeds 16 MiB".into(),
        ));
    }
    let mut bytes = vec![0; header_len as usize];
    cursor.read_exact(&mut bytes).map_err(super::io_error)?;
    rsi_counters::observe!(Serialization);
    let header: TreeHeader = serde_json::from_slice(&bytes)
        .map_err(|_| AssetError::Invalid("malformed workbench.tree JSON header".into()))?;
    if header.format != 1 || header.files.is_empty() || header.files.len() > MAXIMUM_WORKBENCH_FILES
    {
        return Err(AssetError::Invalid(
            "workbench.tree file count or format out of bounds".into(),
        ));
    }
    Ok((header, u64::from(header_len) + 12))
}

fn parse_workbench_tree(
    path: &Path,
    shared_pool: &SharedAssetPool,
    trusted_inline_styles: bool,
) -> AssetResult<WorkbenchFiles> {
    let parent = path
        .parent()
        .ok_or_else(|| AssetError::Invalid("missing archive directory".into()))?;
    let dir = super::open_directory(parent).map_err(super::io_error)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| AssetError::Invalid("invalid archive name".into()))?;
    let tree = Arc::new(super::open_file(&dir, parent, name).map_err(super::io_error)?);
    if !tree.metadata().map_err(super::io_error)?.is_file() {
        return Err(AssetError::Invalid(
            "workbench.tree must be a regular file".into(),
        ));
    }
    let mut cursor = tree.as_ref();
    let (header, mut offset) = parse_tree_index(&mut cursor)?;
    let mut out = BTreeMap::new();
    for entry in header.files {
        if entry.executable {
            return Err(AssetError::Invalid(
                "workbench.tree cannot contain executables".into(),
            ));
        }
        validate_portable_rel(&entry.path)?;
        let asset_kind = kind(&entry.path).ok_or_else(|| {
            AssetError::Invalid(format!(
                "unsupported workbench asset extension: {}",
                entry.path
            ))
        })?;
        if entry.bytes > rsi_api_protocol::MAXIMUM_API_BYTES {
            return Err(AssetError::Invalid(
                "workbench.tree entry exceeds 64 MiB".into(),
            ));
        }
        let source = super::deferred::cold(&entry.path).then(|| super::deferred::Source::Tree {
            file: Arc::clone(&tree),
            offset,
        });
        let file = super::AssetFile::admit(
            cursor.by_ref().take(entry.bytes as u64),
            entry.bytes,
            source,
            shared_pool,
            None,
        )?;
        offset += entry.bytes as u64;
        if hex::encode(file.digest()) != entry.digest {
            return Err(AssetError::Invalid(format!(
                "workbench.tree SHA-256 digest mismatch for {}",
                entry.path
            )));
        }
        let asset = StoredAsset {
            kind: asset_kind,
            policy: super::workbench_policy(&entry.path, trusted_inline_styles),
            file,
        };
        if out.insert(entry.path, asset).is_some() {
            return Err(AssetError::Invalid(
                "duplicate path in workbench.tree".into(),
            ));
        }
    }
    super::check_eof(&mut cursor)?;
    Ok(out)
}

fn validate_dir_segment(seg: &str) -> AssetResult<()> {
    if seg.is_empty()
        || seg.len() > 255
        || !seg.is_ascii()
        || seg == "."
        || seg == ".."
        || seg.starts_with('.')
        || seg
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
    {
        return Err(AssetError::Invalid(format!(
            "invalid module graph directory segment: {seg}"
        )));
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "Directory handle, depth, and visited counters remain explicit across recursion."
)]
struct PendingDirectoryAsset {
    dir_handle: Arc<super::AssetDirectory>,
    dir_path: std::path::PathBuf,
    file_name: String,
    rel: String,
    kind: rsi_api_http::AssetType,
}

fn collect_directory_entries(
    dir_handle: &Arc<super::AssetDirectory>,
    current_path: &Path,
    prefix: &str,
    depth: usize,
    visited: &mut usize,
    entries: &mut Vec<PendingDirectoryAsset>,
) -> AssetResult<()> {
    if depth > MAXIMUM_DIRECTORY_DEPTH {
        return Err(AssetError::Invalid(
            "web asset directory depth exceeds ceiling".into(),
        ));
    }
    for entry in fs::read_dir(current_path).map_err(|e| {
        AssetError::Invalid(format!("read directory {}: {e}", current_path.display()))
    })? {
        *visited = visited.saturating_add(1);
        if *visited > MAXIMUM_TRAVERSED_ENTRIES {
            return Err(AssetError::Invalid(
                "web asset directory entry count exceeds ceiling".into(),
            ));
        }
        let entry = entry.map_err(|e| AssetError::Invalid(format!("dir entry: {e}")))?;
        let file_type = entry
            .file_type()
            .map_err(|e| AssetError::Invalid(format!("stat entry: {e}")))?;
        if file_type.is_symlink() {
            return Err(AssetError::Invalid(
                "symlinks are not permitted in web asset directories".into(),
            ));
        }
        let raw_name = entry.file_name();
        let Some(file_name) = raw_name.to_str() else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() {
            file_name.to_owned()
        } else {
            format!("{prefix}/{file_name}")
        };
        if file_type.is_dir() {
            validate_dir_segment(file_name)?;
            if rel.len() > 512 {
                return Err(AssetError::Invalid(format!(
                    "invalid module graph relative asset path: {rel}"
                )));
            }
            let child_handle = super::open_subdirectory(dir_handle, current_path, file_name)
                .map_err(super::io_error)?;
            let child_path = current_path.join(file_name);
            collect_directory_entries(
                &Arc::new(child_handle),
                &child_path,
                &rel,
                depth + 1,
                visited,
                entries,
            )?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        validate_portable_rel(&rel)?;
        let Some(asset_kind) = kind(&rel) else {
            continue;
        };
        if entries.len() >= MAXIMUM_WORKBENCH_FILES {
            return Err(AssetError::Invalid(
                "web asset directory file count exceeds ceiling".into(),
            ));
        }
        entries.push(PendingDirectoryAsset {
            dir_handle: Arc::clone(dir_handle),
            dir_path: current_path.to_path_buf(),
            file_name: file_name.to_owned(),
            rel,
            kind: asset_kind,
        });
    }
    Ok(())
}

fn collect_directory_assets(
    dir_handle: &Arc<super::AssetDirectory>,
    current_path: &Path,
    prefix: &str,
    depth: usize,
    visited: &mut usize,
    shared_pool: &SharedAssetPool,
    workbench_inline_styles: Option<bool>,
    out: &mut BTreeMap<String, StoredAsset>,
) -> AssetResult<()> {
    let mut entries = Vec::new();
    collect_directory_entries(
        dir_handle,
        current_path,
        prefix,
        depth,
        visited,
        &mut entries,
    )?;
    let open_one = |item: &PendingDirectoryAsset| -> AssetResult<(String, StoredAsset)> {
        let file = super::AssetFile::open(
            &item.dir_handle,
            &item.dir_path,
            &item.file_name,
            workbench_inline_styles.is_some() && super::deferred::cold(&item.rel),
            shared_pool,
            None,
        )?;
        let policy = workbench_inline_styles
            .map(|inline| super::workbench_policy(&item.rel, inline))
            .unwrap_or_default();
        Ok((
            item.rel.clone(),
            StoredAsset {
                kind: item.kind,
                file,
                policy,
            },
        ))
    };
    if entries.len() < 16 {
        for item in &entries {
            let (rel, asset) = open_one(item)?;
            out.insert(rel, asset);
        }
        return Ok(());
    }
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get().clamp(2, 4))
        .min(entries.len());
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicBool::new(false);
    let results = std::sync::Mutex::new(Vec::with_capacity(entries.len()));
    let first_err: std::sync::Mutex<Option<AssetError>> = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    if failed.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = entries.get(idx) else {
                        break;
                    };
                    match open_one(item) {
                        Ok(pair) => local.push(pair),
                        Err(err) => {
                            failed.store(true, std::sync::atomic::Ordering::Relaxed);
                            let mut slot = first_err
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if slot.is_none() {
                                *slot = Some(err);
                            }
                            break;
                        }
                    }
                }
                if !local.is_empty() {
                    results
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .extend(local);
                }
            });
        }
    });
    if let Some(err) = first_err
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(err);
    }
    for (rel, asset) in results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        out.insert(rel, asset);
    }
    Ok(())
}

fn load_directory_workbench(
    root: &Path,
    shared_pool: &SharedAssetPool,
    trusted_inline_styles: bool,
) -> AssetResult<WorkbenchFiles> {
    let dir_handle = super::open_directory(root).map_err(|_| {
        AssetError::Invalid("workbench directory must be a non-symlink directory".into())
    })?;
    let mut visited = 0usize;
    let mut out = BTreeMap::new();
    collect_directory_assets(
        &Arc::new(dir_handle),
        root,
        "",
        0,
        &mut visited,
        shared_pool,
        Some(trusted_inline_styles),
        &mut out,
    )?;
    Ok(out)
}

fn load_package_workbench(
    lease: &PackageLease,
    root: &Path,
    pool: &SharedAssetPool,
    trusted_inline_styles: bool,
) -> AssetResult<WorkbenchFiles> {
    let dir = Arc::new(super::open_directory(root).map_err(super::io_error)?);
    let prefix = format!("{}/", lease.manifest().exports["workbench"].path);
    let mut files = BTreeMap::new();
    for record in &lease.manifest().files {
        let Some(rel) = record.path.strip_prefix(&prefix) else {
            continue;
        };
        let Some(kind) = kind(rel) else { continue };
        validate_portable_rel(rel)?;
        if files.len() == MAXIMUM_WORKBENCH_FILES
            || record.bytes > rsi_api_protocol::MAXIMUM_API_BYTES as u64
        {
            return Err(AssetError::Invalid(
                "workbench package exceeds asset limits".into(),
            ));
        }
        let size = usize::try_from(record.bytes).expect("bounded asset size");
        let mut digest = [0; 32];
        hex::decode_to_slice(&record.digest, &mut digest).expect("verified package SHA-256");
        let file = if super::deferred::cold(rel) {
            super::AssetFile::deferred(
                super::deferred::Source::Directory {
                    directory: Arc::clone(&dir),
                    root: root.to_owned(),
                    name: rel.to_owned(),
                },
                size,
                digest,
                pool,
            )
        } else {
            let file = super::open_file(&dir, root, rel).map_err(super::io_error)?;
            let loaded = super::read_asset_bytes(file, size, pool, None)?;
            if loaded.digest != digest {
                return Err(AssetError::Invalid("changed package asset".into()));
            }
            super::AssetFile::Resident(loaded)
        };
        files.insert(
            rel.to_owned(),
            StoredAsset {
                kind,
                policy: super::workbench_policy(rel, trusted_inline_styles),
                file,
            },
        );
    }
    Ok(files)
}

fn load_workbench(
    source: WorkbenchSource<'_>,
    shared_pool: &SharedAssetPool,
    trusted_inline_styles: bool,
    previous: Option<&Arc<WorkbenchCore>>,
) -> AssetResult<(Arc<WorkbenchCore>, Option<Arc<PackageLease>>)> {
    let (files, lease) = match source {
        WorkbenchSource::Directory(dir) => (
            load_directory_workbench(dir, shared_pool, trusted_inline_styles)?,
            None,
        ),
        WorkbenchSource::Archive(path) => (
            parse_workbench_tree(path, shared_pool, trusted_inline_styles)?,
            None,
        ),
        WorkbenchSource::LeasedPackage(lease) => {
            if let Some(core) = previous
                && core.package_digest.as_deref() == Some(lease.digest())
                && core.trusted_inline_styles == trusted_inline_styles
            {
                return Ok((Arc::clone(core), Some(Arc::clone(lease))));
            }
            let kind = if lease
                .manifest()
                .exports
                .get("workbench")
                .is_some_and(|export| export.kind == ExportKind::WebAssets)
            {
                ExportKind::WebAssets
            } else {
                ExportKind::PayloadTree
            };
            let directory = lease
                .export("workbench", kind)
                .map_err(|e| AssetError::Invalid(format!("resolve workbench export: {e}")))?;
            let files = if kind == ExportKind::WebAssets {
                load_package_workbench(lease, &directory, shared_pool, trusted_inline_styles)?
            } else {
                load_directory_workbench(&directory, shared_pool, trusted_inline_styles)?
            };
            (files, Some(Arc::clone(lease)))
        }
    };
    if !files.contains_key("index.html") {
        return Err(AssetError::Invalid(
            "workbench must contain index.html".into(),
        ));
    }
    let core = WorkbenchCore {
        sha256: compute_core_sha256(trusted_inline_styles, &files),
        package_digest: lease.as_ref().map(|package| package.digest().to_owned()),
        files,
        trusted_inline_styles,
    };
    Ok((Arc::new(core), lease))
}

fn compute_module_digest(
    abi: WebModuleAbi,
    entry_rel: &str,
    style_rels: &[String],
    files: &BTreeMap<String, StoredAsset>,
    config_bytes: Option<&[u8]>,
) -> String {
    rsi_counters::observe!(Fingerprinting);
    rsi_counters::observe!(Hashing);
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-module-entry-v2\0");
    let abi_tag = match abi {
        WebModuleAbi::RsiEsmV1 => b"rsi-esm-v1".as_slice(),
    };
    hasher.update((abi_tag.len() as u64).to_le_bytes());
    hasher.update(abi_tag);
    hasher.update((entry_rel.len() as u64).to_le_bytes());
    hasher.update(entry_rel.as_bytes());
    hasher.update((style_rels.len() as u64).to_le_bytes());
    for style_rel in style_rels {
        hasher.update((style_rel.len() as u64).to_le_bytes());
        hasher.update(style_rel.as_bytes());
    }
    hasher.update((files.len() as u64).to_le_bytes());
    for (rel, asset) in files {
        asset.file.update(&mut hasher, rel);
    }
    match config_bytes {
        Some(bytes) => {
            hasher.update([1]);
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        None => hasher.update([0]),
    }
    hex::encode(hasher.finalize())
}

fn compute_core_sha256(
    trusted_inline_styles: bool,
    workbench_files: &BTreeMap<String, StoredAsset>,
) -> String {
    rsi_counters::observe!(Hashing);
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-core-v2\0");
    hasher.update([u8::from(trusted_inline_styles)]);
    hasher.update((workbench_files.len() as u64).to_le_bytes());
    for (path, asset) in workbench_files {
        asset.file.update(&mut hasher, path);
    }
    hex::encode(hasher.finalize())
}

fn validate_module_spec(spec: &EnabledWebModuleSpec) -> AssetResult<Option<Vec<u8>>> {
    rsi_packages::validate_identifier(&spec.export)
        .map_err(|e| AssetError::Invalid(e.to_string()))?;
    validate_portable_rel(&spec.entry)?;
    if kind(&spec.entry) != Some(AssetType::JavaScript) {
        return Err(AssetError::Invalid(format!(
            "web_module entry must be .js or .mjs: {}",
            spec.entry
        )));
    }
    if spec.styles.len() > MAXIMUM_MODULE_STYLES {
        return Err(AssetError::Invalid(
            "web_module stylesheet count exceeds ceiling".into(),
        ));
    }
    let mut seen_styles = std::collections::BTreeSet::new();
    for style in &spec.styles {
        validate_portable_rel(style)?;
        if kind(style) != Some(AssetType::Css) {
            return Err(AssetError::Invalid(format!(
                "web_module style must be .css: {style}"
            )));
        }
        if !seen_styles.insert(style.as_str()) {
            return Err(AssetError::Invalid(format!(
                "duplicate style path: {style}"
            )));
        }
    }
    match &spec.config {
        Some(cfg) => {
            validate_json_depth(cfg, 1)?;
            rsi_counters::observe!(Serialization);
            let encoded = serde_json::to_vec(cfg)
                .map_err(|_| AssetError::Invalid("invalid web_public_config".into()))?;
            if encoded.len() > MAXIMUM_WEB_PUBLIC_CONFIG_BYTES {
                return Err(AssetError::Invalid(
                    "web_public_config exceeds 16 KiB ceiling".into(),
                ));
            }
            Ok(Some(encoded))
        }
        None => Ok(None),
    }
}

fn load_module(
    spec: &EnabledWebModuleSpec,
    lease: &PackageLease,
    shared_pool: &SharedAssetPool,
) -> AssetResult<LoadedModule> {
    let encoded_cfg = validate_module_spec(spec)?;
    let export_dir = lease
        .export(&spec.export, ExportKind::WebAssets)
        .map_err(|e| {
            AssetError::Invalid(format!("export {}.{}: {e}", spec.package, spec.export))
        })?;

    let dir_handle = super::open_directory(&export_dir).map_err(|_| {
        AssetError::Invalid(format!(
            "web_module export directory must be a non-symlink directory: {}.{}",
            spec.package, spec.export
        ))
    })?;
    let mut visited = 0usize;
    let mut files = BTreeMap::new();
    collect_directory_assets(
        &Arc::new(dir_handle),
        &export_dir,
        "",
        0,
        &mut visited,
        shared_pool,
        None,
        &mut files,
    )?;
    let entry_asset = files.get(&spec.entry).ok_or_else(|| {
        AssetError::Invalid(format!(
            "web_module entry not found in {}: {}",
            spec.package, spec.entry
        ))
    })?;
    let entry_sha256 = hex::encode(entry_asset.file.digest());
    for style in &spec.styles {
        if !files.contains_key(style) {
            return Err(AssetError::Invalid(format!(
                "web_module style not found in {}: {style}",
                spec.package
            )));
        }
    }
    let module_digest = compute_module_digest(
        spec.abi,
        &spec.entry,
        &spec.styles,
        &files,
        encoded_cfg.as_deref(),
    );
    let url = |path: &str| format!("/document/modules/{module_digest}/{}/{path}", spec.package);
    Ok(LoadedModule {
        export: spec.export.clone(),
        entry_rel: spec.entry.clone(),
        style_rels: spec.styles.clone(),
        boot: Arc::new(WebBootModuleEntry {
            id: spec.package.clone(),
            abi: spec.abi,
            entry_url: url(&spec.entry),
            entry_sha256,
            style_urls: spec.styles.iter().map(|path| url(path)).collect(),
            module_digest,
            config: spec.config.clone(),
        }),
        files,
        lease_digest: lease.digest().to_owned(),
    })
}

fn load_enabled_modules(
    store: Option<&PackageStore>,
    specs: &[EnabledWebModuleSpec],
    shared_pool: &SharedAssetPool,
    previous_gen: Option<&ModuleGraphGeneration>,
) -> AssetResult<(EnabledModules, Vec<Arc<PackageLease>>)> {
    if specs.len() > MAXIMUM_ENABLED_MODULES {
        return Err(AssetError::Invalid(
            "enabled web_module count exceeds ceiling".into(),
        ));
    }
    if specs.is_empty() {
        return Ok((BTreeMap::new(), Vec::new()));
    }
    let store = store.ok_or_else(|| {
        AssetError::Invalid("enabled web_module specs require an active PackageStore".into())
    })?;
    let mut modules = BTreeMap::new();
    let mut module_leases = Vec::with_capacity(specs.len());
    for spec in specs {
        rsi_packages::validate_identifier(&spec.package)
            .map_err(|e| AssetError::Invalid(e.to_string()))?;
        if modules.contains_key(&spec.package) {
            return Err(AssetError::Invalid(format!(
                "duplicate enabled web_module package: {}",
                spec.package
            )));
        }
        let lease = Arc::new(
            store
                .acquire(&spec.package)
                .map_err(|e| AssetError::Invalid(format!("acquire {}: {e}", spec.package)))?,
        );
        if let Some(pinned) = &spec.pinned_digest
            && lease.digest() != pinned.as_str()
        {
            return Err(AssetError::Invalid(format!(
                "web_module package {} digest mismatch: pinned {}, active {}",
                spec.package,
                pinned,
                lease.digest()
            )));
        }
        let prev_mod = previous_gen.and_then(|g| g.modules.get(&spec.package));
        if let Some(pm) = prev_mod
            && pm.lease_digest == lease.digest()
            && pm.export == spec.export
            && pm.boot.abi == spec.abi
            && pm.entry_rel == spec.entry
            && pm.style_rels == spec.styles
            && pm.boot.config == spec.config
        {
            modules.insert(spec.package.clone(), Arc::clone(pm));
            module_leases.push(lease);
            continue;
        }

        let module = load_module(spec, &lease, shared_pool)?;
        modules.insert(spec.package.clone(), Arc::new(module));
        module_leases.push(lease);
    }
    Ok((modules, module_leases))
}

fn compute_generation_revision(core_sha256: &str, modules: &EnabledModules) -> String {
    rsi_counters::observe!(Hashing);
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-module-graph-v3\0");
    hasher.update(core_sha256.as_bytes());
    hasher.update((modules.len() as u64).to_le_bytes());
    for (pkg, module) in modules {
        hasher.update((pkg.len() as u64).to_le_bytes());
        hasher.update(pkg.as_bytes());
        hasher.update(module.boot.module_digest.as_bytes());
    }
    hex::encode(hasher.finalize())
}

impl WebModuleGraph {
    /// Creates an empty `WebModuleGraph` owning a dedicated `64 MiB` `ByteBudget`.
    pub fn new(desktop_bridge: ProtocolDescriptor) -> AssetResult<Self> {
        Self::with_budget(ByteBudget::default(), desktop_bridge)
    }

    /// Creates a `WebModuleGraph` sharing an existing `64 MiB` `ByteBudget` (e.g. with `WebAssetControl`).
    pub fn with_budget(
        budget: ByteBudget,
        desktop_bridge: ProtocolDescriptor,
    ) -> AssetResult<Self> {
        Self::with_shared_pool(SharedAssetPool::with_budget(budget), desktop_bridge)
    }

    /// Creates a `WebModuleGraph` sharing a `SharedAssetPool` (`ByteBudget` + deduplicated buffers) with `WebAssetControl`.
    pub fn with_shared_pool(
        pool: SharedAssetPool,
        desktop_bridge: ProtocolDescriptor,
    ) -> AssetResult<Self> {
        desktop_bridge
            .validate()
            .map_err(|e| AssetError::Invalid(format!("invalid desktop bridge descriptor: {e}")))?;
        Ok(Self {
            desktop_bridge,
            shared_pool: pool,
            state: Mutex::new(GraphState::default()),
            changed: watch::channel(None).0,
            lease_released: Arc::new(Notify::new()),
        })
    }

    /// Current retained bytes across `current`, `retiring`, `candidate`, and escaped responses.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.shared_pool.used()
    }

    /// Subscribes to published generation transitions (including `reload_required`).
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<Option<PublishedModuleGraph>> {
        self.changed.subscribe()
    }

    /// Notification fired whenever the last active `ModuleGraphLease` on a generation drops.
    #[must_use]
    pub fn lease_released(&self) -> Arc<Notify> {
        Arc::clone(&self.lease_released)
    }

    /// Current generation snapshot, if initialized.
    #[must_use]
    pub fn current(&self) -> Option<Arc<ModuleGraphGeneration>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
            .clone()
    }

    /// Total active lease count across retiring generations (`> 0` means dropping retiring leases can reclaim capacity).
    #[must_use]
    pub fn retiring_lease_count(&self) -> usize {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_unleased_retiring(&mut guard.retiring);
        guard
            .retiring
            .iter()
            .filter_map(Weak::upgrade)
            .map(|g| g.leases.load(Ordering::Acquire))
            .sum()
    }

    /// Returns `true` if `revision` is currently addressable (`current` or a leased `retiring` generation).
    #[must_use]
    pub fn has_retained_revision(&self, revision: &str) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_unleased_retiring(&mut guard.retiring);
        if guard
            .current
            .as_ref()
            .is_some_and(|c| c.revision() == revision)
        {
            return true;
        }
        guard
            .retiring
            .iter()
            .filter_map(Weak::upgrade)
            .any(|g| g.revision() == revision && g.leases.load(Ordering::Acquire) > 0)
    }

    /// Stages the bounded boot manifest and retained UTF-8 document before publication.
    pub fn stage_workbench(
        self: &Arc<Self>,
        source: WorkbenchSource<'_>,
        store: Option<&PackageStore>,
        enabled_specs: &[EnabledWebModuleSpec],
        trusted_inline_styles: bool,
    ) -> AssetResult<ModuleGraphCandidate> {
        let previous = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.candidate.is_some() {
                return Err(AssetError::Capacity);
            }
            guard.current.clone()
        };

        let (core, workbench_lease) = load_workbench(
            source,
            &self.shared_pool,
            trusted_inline_styles,
            previous.as_ref().map(|generation| &generation.core),
        )?;
        let (modules, module_leases) =
            load_enabled_modules(store, enabled_specs, &self.shared_pool, previous.as_deref())?;
        let revision = compute_generation_revision(&core.sha256, &modules);

        let (manifest, rendered_html) = if let Some(generation) = previous
            .as_ref()
            .filter(|generation| generation.revision() == revision)
        {
            (
                generation.manifest.clone(),
                generation.rendered_html.clone(),
            )
        } else {
            let index_asset = core
                .files
                .get("index.html")
                .ok_or_else(|| AssetError::Invalid("workbench must contain index.html".into()))?;
            let manifest = Arc::new(WebBootManifest {
                revision,
                core_sha256: core.sha256.clone(),
                reload_required: false,
                trusted_inline_styles,
                desktop_bridge: self.desktop_bridge.clone(),
                modules: modules
                    .values()
                    .map(|module| Arc::clone(&module.boot))
                    .collect(),
            });
            let html = render_and_reserve_bootstrap_html(
                self.shared_pool.budget(),
                index_asset,
                &manifest,
            )?;
            (manifest, html)
        };

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.candidate.is_some() {
            return Err(AssetError::Capacity);
        }
        guard.next_id = guard.next_id.checked_add(1).ok_or(AssetError::Capacity)?;
        let id = guard.next_id;
        let generation = Arc::new(ModuleGraphGeneration {
            core,
            modules,
            manifest,
            rendered_html,
            retained_leases: Mutex::new(RetainedGraphLeases {
                _workbench_lease: workbench_lease,
                _module_leases: module_leases,
            }),
            leases: AtomicUsize::new(0),
        });
        guard.candidate = Some((id, generation));
        Ok(ModuleGraphCandidate {
            owner: Arc::downgrade(self),
            id,
            published: false,
        })
    }

    /// Acquires a lease on `expected_revision` if it is `current` or an already leased `retiring` generation.
    pub fn acquire_retained_lease(&self, expected_revision: &str) -> AssetResult<ModuleGraphLease> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = state.current.as_ref().ok_or(AssetError::Closed)?;
        let generation = if current.revision() == expected_revision {
            Arc::clone(current)
        } else {
            state
                .retiring
                .iter()
                .filter_map(Weak::upgrade)
                .find(|g| g.revision() == expected_revision && g.leases.load(Ordering::Acquire) > 0)
                .ok_or(AssetError::Conflict)?
        };
        Ok(self.lease(generation))
    }

    /// Pins the current generation before releasing the graph lock.
    pub fn acquire_current_lease(&self) -> AssetResult<ModuleGraphLease> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = state.current.as_ref().ok_or(AssetError::Closed)?;
        Ok(self.lease(Arc::clone(current)))
    }

    fn lease(&self, generation: Arc<ModuleGraphGeneration>) -> ModuleGraphLease {
        // Each lease owns one strong reference, so the count is bounded by Arc's.
        generation.leases.fetch_add(1, Ordering::AcqRel);
        ModuleGraphLease {
            generation,
            lease_released: self.lease_released.clone(),
        }
    }

    /// Serves the document and policy already admitted together during staging.
    pub fn document_html(&self) -> rsi_api_protocol::Result<HttpAsset> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
            .as_ref()
            .map(|generation| generation.rendered_html.clone())
            .ok_or(ApiError::Unavailable)
    }

    /// Resolves workbench assets (`/document/<file>`) or digest-addressed module assets (`/document/modules/<module_digest>/<pkg>/<file>`).
    pub async fn get_asset(&self, path: &str) -> rsi_api_protocol::Result<Option<HttpAsset>> {
        let Some(rel) = path.strip_prefix("/document/") else {
            return Ok(None);
        };
        if let Some(rest) = rel.strip_prefix("modules/") {
            let mut parts = rest.splitn(3, '/');
            let (Some(digest), Some(package), Some(file)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return Ok(None);
            };
            return StoredAsset::response(self.module_asset(digest, package, file)?).await;
        }
        let current = self.current().ok_or(ApiError::Unavailable)?;
        let rel = if rel.is_empty() { "index.html" } else { rel };
        StoredAsset::response(current.core.files.get(rel).cloned()).await
    }

    fn module_asset(
        &self,
        digest: &str,
        package: &str,
        file: &str,
    ) -> rsi_api_protocol::Result<Option<StoredAsset>> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_unleased_retiring(&mut guard.retiring);
        let current = guard.current.as_ref().ok_or(ApiError::Unavailable)?;
        let lookup = |generation: &ModuleGraphGeneration| {
            generation
                .modules
                .get(package)
                .filter(|m| m.boot.module_digest == digest)
                .and_then(|m| m.files.get(file).cloned())
        };
        Ok(lookup(current).or_else(|| {
            guard
                .retiring
                .iter()
                .filter_map(Weak::upgrade)
                .filter(|g| g.leases.load(Ordering::Acquire) > 0)
                .find_map(|g| lookup(&g))
        }))
    }
}

/// Handle to one staged candidate generation in [`WebModuleGraph`]. Dropping without publishing discards it cleanly.
#[derive(Debug)]
pub struct ModuleGraphCandidate {
    owner: Weak<WebModuleGraph>,
    id: u64,
    published: bool,
}

impl ModuleGraphCandidate {
    /// Atomically publishes this candidate if `expected_previous` matches `current` (`None` for cold start).
    pub fn publish(mut self, expected_previous: Option<&str>) -> AssetResult<PublishedModuleGraph> {
        let owner = self.owner.upgrade().ok_or(AssetError::Closed)?;
        let mut guard = owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_unleased_retiring(&mut guard.retiring);
        let current_rev = guard.current.as_ref().map(|c| c.revision());
        if current_rev != expected_previous {
            return Err(AssetError::Conflict);
        }

        let Some((cand_id, cand_arc)) = guard.candidate.take() else {
            return Err(AssetError::Conflict);
        };
        if cand_id != self.id {
            guard.candidate = Some((cand_id, cand_arc));
            return Err(AssetError::Conflict);
        }

        // S10: Elide identical generation transitions without burning a retiring slot or firing redundant notifications.
        if let Some(prev_current) = &guard.current
            && prev_current.revision() == cand_arc.revision()
        {
            let fresh_leases = std::mem::take(
                &mut *(cand_arc.retained_leases.lock())
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            *(prev_current.retained_leases.lock())
                .unwrap_or_else(std::sync::PoisonError::into_inner) = fresh_leases;
            self.published = true;
            return Ok(PublishedModuleGraph {
                revision: prev_current.revision().to_owned(),
                core_sha256: prev_current.core.sha256.clone(),
                reload_required: false,
            });
        }

        // R30: Enforce at most MAX_RETIRING_GENERATIONS (2) leased retiring generations with a distinct backpressure error.
        if let Some(prev_current) = &guard.current
            && prev_current.leases.load(Ordering::Acquire) > 0
            && guard.retiring.len() >= MAX_RETIRING_GENERATIONS
        {
            self.published = true;
            return Err(AssetError::RetiringGenerationsFull);
        }

        let reload_required = guard
            .current
            .as_ref()
            .is_some_and(|prev_current| prev_current.core.sha256 != cand_arc.core.sha256);

        let published_gen = cand_arc;
        if let Some(old_current) = guard.current.replace(Arc::clone(&published_gen))
            && old_current.leases.load(Ordering::Acquire) > 0
        {
            guard.retiring.push(Arc::downgrade(&old_current));
        }

        let outcome = PublishedModuleGraph {
            revision: published_gen.revision().to_owned(),
            core_sha256: published_gen.core.sha256.clone(),
            reload_required,
        };
        self.published = true;
        drop(guard);
        let _ = owner.changed.send_replace(Some(outcome.clone()));
        Ok(outcome)
    }
}

impl Drop for ModuleGraphCandidate {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        if let Some(owner) = self.owner.upgrade() {
            let mut guard = owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard
                .candidate
                .as_ref()
                .is_some_and(|(id, _)| *id == self.id)
            {
                guard.candidate.take();
            }
        }
    }
}

/// Active generation lease keeping a `current` or `retiring` [`ModuleGraphGeneration`] and its `PackageLease`s alive.
#[derive(Debug)]
pub struct ModuleGraphLease {
    generation: Arc<ModuleGraphGeneration>,
    lease_released: Arc<Notify>,
}

impl ModuleGraphLease {
    /// Pinned generation revision.
    #[must_use]
    pub fn revision(&self) -> &str {
        self.generation.revision()
    }

    /// The validated manifest for this lease, even if its generation has since retired.
    #[must_use]
    pub fn boot_manifest(&self) -> &WebBootManifest {
        self.generation.boot_manifest()
    }
}

impl Drop for ModuleGraphLease {
    fn drop(&mut self) {
        if self.generation.leases.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.lease_released.notify_waiters();
        }
    }
}
