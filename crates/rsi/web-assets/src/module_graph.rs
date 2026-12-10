//! `HostProfile`- and `PackageLease`-governed `WebModuleGraph` (`1 current + up to 2 retiring + 1 candidate`).

use crate::{AssetError, AssetResult, SharedAssetEntry, SharedAssetPool, kind};
use rsi_api_http::{AssetType, DocumentPolicy, HttpAsset};
use rsi_api_protocol::{ApiError, ByteBudget, ProtocolDescriptor};
use rsi_packages::{ExportKind, PackageLease, PackageStore};
pub use rsi_ui_protocol::{WebBootManifest, WebBootModuleEntry, WebModuleAbi};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{
        Arc, Mutex, Weak,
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
    /// Client module ABI (`rsi-esm-v1` or `rsi-cjs-v1`).
    pub abi: WebModuleAbi,
    /// Relative JavaScript entry path inside the `web_assets` export directory.
    pub entry: String,
    /// Optional relative CSS stylesheet paths inside the `web_assets` export directory.
    #[serde(default)]
    pub styles: Vec<String>,
    /// Optional bounded JSON configuration injected into the client module.
    #[serde(default)]
    pub config: Option<Value>,
}

/// Workbench input source staged into [`WebModuleGraph`].
#[derive(Clone, Copy, Debug)]
pub enum WorkbenchSource<'a> {
    /// Unpacked workbench directory (`index.html`, `assets/*.js`, `assets/*.css`, etc.) served directly.
    Directory(&'a Path),
    /// Complete `RSITREE1` archive bytes from an explicit `--assets` directory.
    Archive(&'a [u8]),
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
    abi: WebModuleAbi,
    entry_rel: String,
    entry_sha256: String,
    module_digest: String,
    style_rels: Vec<String>,
    config: Option<Value>,
    files: BTreeMap<String, HttpAsset>,
    _shared_atoms: Vec<Arc<SharedAssetEntry>>,
    lease_digest: String,
}

type EnabledModules = BTreeMap<String, Arc<LoadedModule>>;

#[derive(Debug)]
struct WorkbenchCore {
    files: BTreeMap<String, HttpAsset>,
    _shared_atoms: Vec<Arc<SharedAssetEntry>>,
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
    revision: String,
    core: Arc<WorkbenchCore>,
    reload_required: bool,
    modules: EnabledModules,
    desktop_bridge: ProtocolDescriptor,
    rendered_html: HttpAsset,
    retained_leases: Mutex<RetainedGraphLeases>,
    leases: AtomicUsize,
}

impl ModuleGraphGeneration {
    /// Generation SHA-256 revision.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// SHA-256 of `trusted_inline_styles` and core workbench files.
    #[must_use]
    pub fn core_sha256(&self) -> &str {
        &self.core.sha256
    }

    /// Whether browsers transitioning from the predecessor generation must reload the page.
    #[must_use]
    pub const fn reload_required(&self) -> bool {
        self.reload_required
    }

    /// Enabled module identifiers in deterministic order.
    #[must_use]
    pub fn enabled_module_ids(&self) -> Vec<String> {
        self.modules.keys().cloned().collect()
    }

    /// Builds the deterministic `WebBootManifest` from this single immutable generation snapshot.
    #[must_use]
    pub fn boot_manifest(&self) -> WebBootManifest {
        build_boot_manifest_from_parts(
            &self.revision,
            &self.core.sha256,
            self.core.trusted_inline_styles,
            &self.desktop_bridge,
            &self.modules,
        )
    }
}

fn build_boot_manifest_from_parts(
    revision: &str,
    core_sha256: &str,
    trusted_inline_styles: bool,
    desktop_bridge: &ProtocolDescriptor,
    loaded_modules: &EnabledModules,
) -> WebBootManifest {
    let mut modules = Vec::with_capacity(loaded_modules.len());
    for (id, m) in loaded_modules {
        let mod_digest = &m.module_digest;
        modules.push(WebBootModuleEntry {
            id: id.clone(),
            abi: m.abi,
            entry_url: format!("/document/modules/{mod_digest}/{id}/{}", m.entry_rel),
            entry_sha256: m.entry_sha256.clone(),
            module_digest: m.module_digest.clone(),
            style_urls: m
                .style_rels
                .iter()
                .map(|s| format!("/document/modules/{mod_digest}/{id}/{s}"))
                .collect(),
            config: m.config.clone(),
        });
    }
    WebBootManifest {
        revision: revision.to_owned(),
        core_sha256: core_sha256.to_owned(),
        reload_required: false,
        trusted_inline_styles,
        desktop_bridge: desktop_bridge.clone(),
        modules,
    }
}

fn render_and_reserve_bootstrap_html(
    budget: &ByteBudget,
    index_asset: &HttpAsset,
    manifest: &WebBootManifest,
) -> AssetResult<HttpAsset> {
    const OPEN: &str = r#"<script id="rsi-web-boot" type="application/json">"#;
    const CLOSE: &str = "</script>";
    let mut json = Vec::new();
    manifest
        .write_json(&mut json)
        .map_err(|e| AssetError::Invalid(format!("invalid WebBootManifest: {e}")))?;
    let json = String::from_utf8(json).expect("serde_json writes UTF-8");
    let json = if json.contains('<') {
        json.replace('<', "\\u003c")
    } else {
        json
    };
    let raw_html = std::str::from_utf8(index_asset.bytes.as_bytes())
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
    budget: ByteBudget,
    shared_pool: Option<SharedAssetPool>,
    state: Mutex<GraphState>,
    changed: watch::Sender<Option<PublishedModuleGraph>>,
    lease_released: Arc<Notify>,
}

fn document_policy(trusted_inline_styles: bool) -> DocumentPolicy {
    let frame_paths = vec![
        "/preview-local.html".into(),
        "/preview-online.html".into(),
        "/plugin-sandbox.html".into(),
        "/downloads/".into(),
    ];
    if trusted_inline_styles {
        DocumentPolicy::TrustedExtensionApplication {
            frame_paths,
            remote_images: true,
            remote_frames: true,
        }
    } else {
        DocumentPolicy::Application {
            frame_paths,
            remote_images: true,
            remote_frames: true,
        }
    }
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

fn admit_bytes(
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    raw: &[u8],
    sha256: [u8; 32],
    asset_kind: AssetType,
    policy: &DocumentPolicy,
    previous: Option<&HttpAsset>,
) -> AssetResult<(HttpAsset, Option<Arc<SharedAssetEntry>>)> {
    let (retained, atom) = if let Some(prev) = previous.filter(|asset| asset.bytes.as_bytes() == raw)
    {
        let atom = shared_pool.map(|pool| {
            pool.find_by_ptr(&prev.bytes)
                .unwrap_or_else(|| pool.register(prev.bytes.clone(), sha256))
        });
        (prev.bytes.clone(), atom)
    } else if let Some(pool) = shared_pool {
        if let Some(existing) = pool.find_by_digest_and_slice(&sha256, raw) {
            (existing.bytes.clone(), Some(existing))
        } else {
            let retained = budget.copy(raw).map_err(|_| AssetError::Capacity)?;
            let entry = pool.register(retained.clone(), sha256);
            (retained, Some(entry))
        }
    } else {
        (budget.copy(raw).map_err(|_| AssetError::Capacity)?, None)
    };
    Ok((
        HttpAsset {
            kind: asset_kind,
            bytes: retained,
            policy: policy.clone(),
        },
        atom,
    ))
}

fn parse_tree_index(index_bytes: &[u8]) -> AssetResult<(TreeHeader, usize)> {
    if index_bytes.len() < 12 || &index_bytes[..8] != WORKBENCH_TREE_MAGIC {
        return Err(AssetError::Invalid("invalid workbench.tree magic".into()));
    }
    let header_len =
        u32::from_le_bytes(index_bytes[8..12].try_into().expect("4-byte slice")) as usize;
    let index_end = 12usize
        .checked_add(header_len)
        .filter(|end| *end <= index_bytes.len())
        .ok_or_else(|| AssetError::Invalid("truncated workbench.tree header".into()))?;
    let header: TreeHeader = serde_json::from_slice(&index_bytes[12..index_end])
        .map_err(|_| AssetError::Invalid("malformed workbench.tree JSON header".into()))?;
    if header.format != 1 || header.files.is_empty() || header.files.len() > MAXIMUM_WORKBENCH_FILES
    {
        return Err(AssetError::Invalid(
            "workbench.tree file count or format out of bounds".into(),
        ));
    }
    Ok((header, index_end))
}

fn parse_workbench_tree(
    tree_bytes: &[u8],
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    policy: &DocumentPolicy,
    previous: Option<&BTreeMap<String, HttpAsset>>,
) -> AssetResult<(BTreeMap<String, HttpAsset>, Vec<Arc<SharedAssetEntry>>)> {
    let (header, mut offset) = parse_tree_index(tree_bytes)?;
    let mut out = BTreeMap::new();
    let mut shared_atoms = Vec::new();
    for entry in &header.files {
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
        let end = offset
            .checked_add(entry.bytes)
            .filter(|end| *end <= tree_bytes.len())
            .ok_or_else(|| {
                AssetError::Invalid("workbench.tree payload slice out of bounds".into())
            })?;
        let slice = &tree_bytes[offset..end];
        offset = end;
        let digest_bytes: [u8; 32] = Sha256::digest(slice).into();
        if hex::encode(digest_bytes) != entry.digest {
            return Err(AssetError::Invalid(format!(
                "workbench.tree SHA-256 digest mismatch for {}",
                entry.path
            )));
        }
        let (asset, atom) = admit_bytes(
            budget,
            shared_pool,
            slice,
            digest_bytes,
            asset_kind,
            policy,
            previous.and_then(|map| map.get(&entry.path)),
        )?;
        if let Some(atom) = atom {
            shared_atoms.push(atom);
        }
        if out.insert(entry.path.clone(), asset).is_some() {
            return Err(AssetError::Invalid(
                "duplicate path in workbench.tree".into(),
            ));
        }
    }
    if offset != tree_bytes.len() {
        return Err(AssetError::Invalid(
            "trailing bytes in workbench.tree".into(),
        ));
    }
    if !out.contains_key("index.html") {
        return Err(AssetError::Invalid(
            "workbench.tree must contain index.html".into(),
        ));
    }
    Ok((out, shared_atoms))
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
fn collect_directory_assets(
    dir_handle: &super::AssetDirectory,
    current_path: &Path,
    prefix: &str,
    depth: usize,
    visited: &mut usize,
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    policy: &DocumentPolicy,
    previous: Option<&BTreeMap<String, HttpAsset>>,
    out: &mut BTreeMap<String, HttpAsset>,
    shared_atoms: &mut Vec<Arc<SharedAssetEntry>>,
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
            collect_directory_assets(
                &child_handle,
                &child_path,
                &rel,
                depth + 1,
                visited,
                budget,
                shared_pool,
                policy,
                previous,
                out,
                shared_atoms,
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
        if out.len() >= MAXIMUM_WORKBENCH_FILES {
            return Err(AssetError::Invalid(
                "web asset directory file count exceeds ceiling".into(),
            ));
        }
        let file =
            super::open_file(dir_handle, current_path, file_name).map_err(super::io_error)?;
        let (retained, atom) = super::read_asset_bytes(
            file,
            previous.and_then(|map| map.get(&rel)),
            shared_pool,
            budget,
            None,
        )?;
        if let Some(atom) = atom {
            shared_atoms.push(atom);
        }
        out.insert(
            rel,
            HttpAsset {
                kind: asset_kind,
                bytes: retained,
                policy: policy.clone(),
            },
        );
    }
    Ok(())
}

fn load_directory_workbench(
    root: &Path,
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    policy: &DocumentPolicy,
    previous: Option<&BTreeMap<String, HttpAsset>>,
) -> AssetResult<(BTreeMap<String, HttpAsset>, Vec<Arc<SharedAssetEntry>>)> {
    let dir_handle = super::open_directory(root).map_err(|_| {
        AssetError::Invalid("workbench directory must be a non-symlink directory".into())
    })?;
    let mut visited = 0usize;
    let mut out = BTreeMap::new();
    let mut shared_atoms = Vec::new();
    collect_directory_assets(
        &dir_handle,
        root,
        "",
        0,
        &mut visited,
        budget,
        shared_pool,
        policy,
        previous,
        &mut out,
        &mut shared_atoms,
    )?;
    if !out.contains_key("index.html") {
        return Err(AssetError::Invalid(
            "workbench directory must contain index.html".into(),
        ));
    }
    Ok((out, shared_atoms))
}

fn load_workbench(
    source: WorkbenchSource<'_>,
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    policy: &DocumentPolicy,
    trusted_inline_styles: bool,
    previous: Option<&Arc<WorkbenchCore>>,
) -> AssetResult<(Arc<WorkbenchCore>, Option<Arc<PackageLease>>)> {
    let previous_files = previous.map(|core| &core.files);
    let ((files, shared_atoms), lease) = match source {
        WorkbenchSource::Directory(dir) => (
            load_directory_workbench(dir, budget, shared_pool, policy, previous_files)?,
            None,
        ),
        WorkbenchSource::Archive(bytes) => (
            parse_workbench_tree(bytes, budget, shared_pool, policy, previous_files)?,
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
            (
                load_directory_workbench(&directory, budget, shared_pool, policy, previous_files)?,
                Some(Arc::clone(lease)),
            )
        }
    };
    let core = WorkbenchCore {
        sha256: compute_core_sha256(trusted_inline_styles, &files),
        package_digest: lease.as_ref().map(|package| package.digest().to_owned()),
        files,
        _shared_atoms: shared_atoms,
        trusted_inline_styles,
    };
    Ok((Arc::new(core), lease))
}

fn compute_module_digest(
    abi: WebModuleAbi,
    entry_rel: &str,
    style_rels: &[String],
    files: &BTreeMap<String, HttpAsset>,
    config_bytes: Option<&[u8]>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-module-entry-v1\0");
    let abi_tag = match abi {
        WebModuleAbi::RsiEsmV1 => b"rsi-esm-v1".as_slice(),
        WebModuleAbi::SyncCjsV1 => b"rsi-cjs-v1".as_slice(),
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
        hasher.update((rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update((asset.bytes.len() as u64).to_le_bytes());
        hasher.update(asset.bytes.as_bytes());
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
    workbench_files: &BTreeMap<String, HttpAsset>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-core-v1\0");
    hasher.update([u8::from(trusted_inline_styles)]);
    hasher.update((workbench_files.len() as u64).to_le_bytes());
    for (path, asset) in workbench_files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((asset.bytes.len() as u64).to_le_bytes());
        hasher.update(asset.bytes.as_bytes());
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
            let encoded = serde_json::to_vec(cfg)
                .map_err(|_| AssetError::Invalid("invalid web_module config".into()))?;
            if encoded.len() > 256 * 1024 {
                return Err(AssetError::Invalid(
                    "web_module config exceeds 256 KiB".into(),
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
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    policy: &DocumentPolicy,
    previous_files: Option<&BTreeMap<String, HttpAsset>>,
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
    let mut shared_atoms = Vec::new();
    collect_directory_assets(
        &dir_handle,
        &export_dir,
        "",
        0,
        &mut visited,
        budget,
        shared_pool,
        policy,
        previous_files,
        &mut files,
        &mut shared_atoms,
    )?;
    let entry_asset = files.get(&spec.entry).ok_or_else(|| {
        AssetError::Invalid(format!(
            "web_module entry not found in {}: {}",
            spec.package, spec.entry
        ))
    })?;
    let entry_sha256 = hex::encode(Sha256::digest(entry_asset.bytes.as_bytes()));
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
    Ok(LoadedModule {
        export: spec.export.clone(),
        abi: spec.abi,
        entry_rel: spec.entry.clone(),
        entry_sha256,
        module_digest,
        style_rels: spec.styles.clone(),
        config: spec.config.clone(),
        files,
        _shared_atoms: shared_atoms,
        lease_digest: lease.digest().to_owned(),
    })
}

fn load_enabled_modules(
    store: Option<&PackageStore>,
    specs: &[EnabledWebModuleSpec],
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    policy: &DocumentPolicy,
    trusted_inline_styles: bool,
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
        let prev_mod = previous_gen.and_then(|g| g.modules.get(&spec.package));
        if let Some(pm) = prev_mod
            && previous_gen.is_some_and(|g| g.core.trusted_inline_styles == trusted_inline_styles)
            && pm.lease_digest == lease.digest()
            && pm.export == spec.export
            && pm.abi == spec.abi
            && pm.entry_rel == spec.entry
            && pm.style_rels == spec.styles
            && pm.config == spec.config
        {
            modules.insert(spec.package.clone(), Arc::clone(pm));
            module_leases.push(lease);
            continue;
        }

        let module = load_module(
            spec,
            &lease,
            budget,
            shared_pool,
            policy,
            prev_mod.map(|module| &module.files),
        )?;
        modules.insert(spec.package.clone(), Arc::new(module));
        module_leases.push(lease);
    }
    Ok((modules, module_leases))
}

fn compute_generation_revision(core_sha256: &str, modules: &EnabledModules) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-module-graph-v3\0");
    hasher.update(core_sha256.as_bytes());
    hasher.update((modules.len() as u64).to_le_bytes());
    for (pkg, module) in modules {
        hasher.update((pkg.len() as u64).to_le_bytes());
        hasher.update(pkg.as_bytes());
        hasher.update(module.module_digest.as_bytes());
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
        desktop_bridge
            .validate()
            .map_err(|e| AssetError::Invalid(format!("invalid desktop bridge descriptor: {e}")))?;
        Ok(Self {
            desktop_bridge,
            budget,
            shared_pool: None,
            state: Mutex::new(GraphState::default()),
            changed: watch::channel(None).0,
            lease_released: Arc::new(Notify::new()),
        })
    }

    /// Creates a `WebModuleGraph` sharing a `SharedAssetPool` (`ByteBudget` + deduplicated buffers) with `WebAssetControl`.
    pub fn with_shared_pool(
        pool: SharedAssetPool,
        desktop_bridge: ProtocolDescriptor,
    ) -> AssetResult<Self> {
        desktop_bridge
            .validate()
            .map_err(|e| AssetError::Invalid(format!("invalid desktop bridge descriptor: {e}")))?;
        let budget = pool.budget().clone();
        Ok(Self {
            desktop_bridge,
            budget,
            shared_pool: Some(pool),
            state: Mutex::new(GraphState::default()),
            changed: watch::channel(None).0,
            lease_released: Arc::new(Notify::new()),
        })
    }

    /// Current retained bytes across `current`, `retiring`, `candidate`, and escaped responses.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.budget.used()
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
            .is_some_and(|c| c.revision == revision)
        {
            return true;
        }
        guard
            .retiring
            .iter()
            .filter_map(Weak::upgrade)
            .any(|g| g.revision == revision && g.leases.load(Ordering::Acquire) > 0)
    }

    /// Stages a validated candidate generation from an archive slice without mutating `current`.
    pub fn stage_candidate(
        self: &Arc<Self>,
        workbench_tree_bytes: &[u8],
        store: Option<&PackageStore>,
        enabled_specs: &[EnabledWebModuleSpec],
        trusted_inline_styles: bool,
    ) -> AssetResult<ModuleGraphCandidate> {
        self.stage_workbench(
            WorkbenchSource::Archive(workbench_tree_bytes),
            store,
            enabled_specs,
            trusted_inline_styles,
        )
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

        let policy = document_policy(trusted_inline_styles);
        let (core, workbench_lease) = load_workbench(
            source,
            &self.budget,
            self.shared_pool.as_ref(),
            &policy,
            trusted_inline_styles,
            previous.as_ref().map(|generation| &generation.core),
        )?;
        let (modules, module_leases) = load_enabled_modules(
            store,
            enabled_specs,
            &self.budget,
            self.shared_pool.as_ref(),
            &policy,
            trusted_inline_styles,
            previous.as_deref(),
        )?;
        let revision = compute_generation_revision(&core.sha256, &modules);

        let rendered_index = if let Some(generation) = previous
            .as_ref()
            .filter(|generation| generation.revision == revision)
        {
            generation.rendered_html.clone()
        } else {
            let index_asset = core
                .files
                .get("index.html")
                .ok_or_else(|| AssetError::Invalid("workbench must contain index.html".into()))?;
            let manifest = build_boot_manifest_from_parts(
                &revision,
                &core.sha256,
                trusted_inline_styles,
                &self.desktop_bridge,
                &modules,
            );
            render_and_reserve_bootstrap_html(&self.budget, index_asset, &manifest)?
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
            revision,
            core,
            reload_required: false,
            modules,
            desktop_bridge: self.desktop_bridge.clone(),
            rendered_html: rendered_index,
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

    /// Acquires a generation lease on `expected_revision` (`current`), pinning its assets and `PackageLease`s.
    pub fn acquire_lease(
        self: &Arc<Self>,
        expected_revision: &str,
    ) -> AssetResult<ModuleGraphLease> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = guard.current.as_ref().ok_or(AssetError::Closed)?;
        if current.revision != expected_revision {
            return Err(AssetError::Conflict);
        }
        current
            .leases
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| AssetError::Capacity)?;
        Ok(ModuleGraphLease {
            generation: Arc::clone(current),
            lease_released: Arc::clone(&self.lease_released),
        })
    }

    /// Acquires a lease on `expected_revision` if it is `current` or an already leased `retiring` generation.
    pub fn acquire_retained_lease(
        self: &Arc<Self>,
        expected_revision: &str,
    ) -> AssetResult<ModuleGraphLease> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_unleased_retiring(&mut guard.retiring);
        let current = guard.current.as_ref().ok_or(AssetError::Closed)?;
        let target = if current.revision == expected_revision {
            Arc::clone(current)
        } else {
            guard
                .retiring
                .iter()
                .filter_map(Weak::upgrade)
                .find(|g| g.revision == expected_revision && g.leases.load(Ordering::Acquire) > 0)
                .ok_or(AssetError::Conflict)?
        };
        target
            .leases
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| AssetError::Capacity)?;
        Ok(ModuleGraphLease {
            generation: target,
            lease_released: Arc::clone(&self.lease_released),
        })
    }

    /// Atomically snapshots and leases `current` without a lookup race.
    pub fn acquire_current_lease(
        self: &Arc<Self>,
    ) -> AssetResult<(Arc<ModuleGraphGeneration>, ModuleGraphLease)> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = guard.current.as_ref().ok_or(AssetError::Closed)?;
        current
            .leases
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| AssetError::Capacity)?;
        let gen_arc = Arc::clone(current);
        let lease = ModuleGraphLease {
            generation: Arc::clone(current),
            lease_released: Arc::clone(&self.lease_released),
        };
        Ok((gen_arc, lease))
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
    pub fn get_asset(&self, path: &str) -> rsi_api_protocol::Result<Option<HttpAsset>> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_unleased_retiring(&mut guard.retiring);
        let current = guard.current.as_ref().ok_or(ApiError::Unavailable)?;
        if let Some(rest) = path.strip_prefix("/document/modules/") {
            let Some((mod_digest, pkg_and_rel)) = rest.split_once('/') else {
                return Ok(None);
            };
            let Some((pkg, rel)) = pkg_and_rel.split_once('/') else {
                return Ok(None);
            };
            if let Some(m) = current
                .modules
                .get(pkg)
                .filter(|m| m.module_digest == mod_digest)
            {
                return Ok(m.files.get(rel).cloned());
            }
            for retiring_gen in guard
                .retiring
                .iter()
                .filter_map(Weak::upgrade)
                .filter(|g| g.leases.load(Ordering::Acquire) > 0)
            {
                if let Some(m) = retiring_gen
                    .modules
                    .get(pkg)
                    .filter(|m| m.module_digest == mod_digest)
                {
                    return Ok(m.files.get(rel).cloned());
                }
            }
            return Ok(None);
        }
        if let Some(rel) = path.strip_prefix("/document/") {
            if rel.is_empty() || rel == "index.html" {
                return Ok(current.core.files.get("index.html").cloned());
            }
            return Ok(current.core.files.get(rel).cloned());
        }
        Ok(None)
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
        let current_rev = guard.current.as_ref().map(|c| c.revision.as_str());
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
            && prev_current.revision == cand_arc.revision
        {
            let fresh_leases = std::mem::take(
                &mut *cand_arc
                    .retained_leases
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            *prev_current
                .retained_leases
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = fresh_leases;
            self.published = true;
            return Ok(PublishedModuleGraph {
                revision: prev_current.revision.clone(),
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

        let published_gen = if reload_required {
            let Some(mut generation) = Arc::into_inner(cand_arc) else {
                return Err(AssetError::Conflict);
            };
            generation.reload_required = true;
            Arc::new(generation)
        } else {
            cand_arc
        };

        if let Some(old_current) = guard.current.replace(Arc::clone(&published_gen))
            && old_current.leases.load(Ordering::Acquire) > 0
        {
            guard.retiring.push(Arc::downgrade(&old_current));
        }

        let outcome = PublishedModuleGraph {
            revision: published_gen.revision.clone(),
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
        &self.generation.revision
    }

    /// Pinned generation's `core_sha256`.
    #[must_use]
    pub fn core_sha256(&self) -> &str {
        self.generation.core_sha256()
    }
}

impl Clone for ModuleGraphLease {
    fn clone(&self) -> Self {
        self.generation.leases.fetch_add(1, Ordering::AcqRel);
        Self {
            generation: Arc::clone(&self.generation),
            lease_released: Arc::clone(&self.lease_released),
        }
    }
}

impl Drop for ModuleGraphLease {
    fn drop(&mut self) {
        if self.generation.leases.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.lease_released.notify_waiters();
        }
    }
}
