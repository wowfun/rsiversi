//! `HostProfile`- and `PackageLease`-governed `WebModuleGraph` (`1 current + 1 retiring + 1 candidate`).

use crate::{AssetError, AssetResult, kind};
use rsi_api_http::{AssetType, DocumentPolicy, HttpAsset};
use rsi_api_protocol::{ApiError, ByteBudget, ProtocolDescriptor};
use rsi_packages::{ExportKind, PackageLease, PackageStore};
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
use tokio::sync::watch;

const WORKBENCH_TREE_MAGIC: &[u8; 8] = b"RSITREE1";
const MAXIMUM_WORKBENCH_FILES: usize = 128;
const MAXIMUM_ENABLED_MODULES: usize = 64;
const MAXIMUM_WORKBENCH_INDEX_BYTES: u64 = 2 * 1024 * 1024;

/// Supported client module ABIs governed by `WebModuleGraph`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WebModuleAbi {
    /// Native `RSIversi` ES module (`abi: "rsi-esm-v1"`).
    #[serde(rename = "rsi-esm-v1")]
    RsiEsmV1,
    /// Synchronous `CommonJS` shim for external client modules (`abi: "rsi-cjs-v1"`).
    #[serde(rename = "rsi-cjs-v1")]
    SyncCjsV1,
}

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
    /// Complete `RSITREE1` archive bytes from an explicit `--assets` directory.
    Archive(&'a [u8]),
    /// Admitted `PackageLease` whose `workbench` `PayloadTree` was expanded at install.
    LeasedPackage(&'a Arc<PackageLease>),
}

/// Serialized boot entry inside `<script id="rsi-web-boot" type="application/json">`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebBootModuleEntry {
    /// Package / module identifier.
    pub id: String,
    /// Declared client module ABI.
    pub abi: WebModuleAbi,
    /// Versioned immutable entry script URL under `/document/modules/<revision>/...`.
    pub entry_url: String,
    /// Exact SHA-256 of the entry script bytes.
    pub entry_sha256: String,
    /// Versioned immutable stylesheet URLs under `/document/modules/<revision>/...`.
    #[serde(default)]
    pub style_urls: Vec<String>,
    /// Optional JSON module configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
}

/// Non-executing JSON boot manifest embedded in `<script id="rsi-web-boot" type="application/json">`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebBootManifest {
    /// Exact generation SHA-256 revision.
    pub revision: String,
    /// Always `false` in freshly served HTML; transition-only reload hints travel via [`PublishedModuleGraph`].
    pub reload_required: bool,
    /// Active root document inline-style policy.
    pub trusted_inline_styles: bool,
    /// Required Desktop native bridge descriptor (`rsi.desktop.bridge` v6).
    pub desktop_bridge: ProtocolDescriptor,
    /// Ordered enabled `web_module` entries.
    pub modules: Vec<WebBootModuleEntry>,
}

/// Outcome returned when a staged candidate becomes the active `current` generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedModuleGraph {
    /// Newly published generation revision.
    pub revision: String,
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
    abi: WebModuleAbi,
    entry_rel: String,
    entry_sha256: String,
    style_rels: Vec<String>,
    config: Option<Value>,
    files: BTreeMap<String, HttpAsset>,
    _lease: Arc<PackageLease>,
}

/// Immutable generation owning verified workbench assets, enabled module assets, and `PackageLease`s.
#[derive(Debug)]
pub struct ModuleGraphGeneration {
    revision: String,
    trusted_inline_styles: bool,
    reload_required: bool,
    workbench_files: BTreeMap<String, HttpAsset>,
    _workbench_lease: Option<Arc<PackageLease>>,
    modules: BTreeMap<String, LoadedModule>,
    rendered_html: Mutex<Option<(ProtocolDescriptor, HttpAsset)>>,
    leases: AtomicUsize,
}

impl ModuleGraphGeneration {
    /// Generation SHA-256 revision.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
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
}

#[derive(Debug, Default)]
struct GraphState {
    current: Option<Arc<ModuleGraphGeneration>>,
    retiring: Option<Weak<ModuleGraphGeneration>>,
    candidate: Option<(u64, Arc<ModuleGraphGeneration>)>,
    next_id: u64,
}

/// `HostProfile`-governed `WebModuleGraph` sharing a `64 MiB` `ByteBudget` across `current`, `retiring`, and `candidate`.
#[derive(Debug)]
pub struct WebModuleGraph {
    budget: ByteBudget,
    state: Mutex<GraphState>,
    changed: watch::Sender<Option<PublishedModuleGraph>>,
}

impl Default for WebModuleGraph {
    fn default() -> Self {
        Self::new()
    }
}

fn document_policy(trusted_inline_styles: bool) -> DocumentPolicy {
    let frame_paths = vec![
        "/preview-local.html".into(),
        "/preview-online.html".into(),
        "/downloads/".into(),
    ];
    if trusted_inline_styles {
        DocumentPolicy::TrustedExtensionApplication {
            frame_paths,
            remote_images: true,
        }
    } else {
        DocumentPolicy::Application {
            frame_paths,
            remote_images: true,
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
    raw: &[u8],
    asset_kind: AssetType,
    policy: &DocumentPolicy,
    previous: Option<&HttpAsset>,
) -> AssetResult<HttpAsset> {
    if let Some(prev) = previous
        && prev.kind == asset_kind
        && &prev.policy == policy
        && prev.bytes.as_bytes() == raw
    {
        return Ok(prev.clone());
    }
    let retained = budget.copy(raw).map_err(|_| AssetError::Capacity)?;
    Ok(HttpAsset {
        kind: asset_kind,
        bytes: retained,
        policy: policy.clone(),
    })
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
    policy: &DocumentPolicy,
    previous: Option<&BTreeMap<String, HttpAsset>>,
) -> AssetResult<BTreeMap<String, HttpAsset>> {
    let (header, mut offset) = parse_tree_index(tree_bytes)?;
    let mut out = BTreeMap::new();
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
        if hex::encode(Sha256::digest(slice)) != entry.digest {
            return Err(AssetError::Invalid(format!(
                "workbench.tree SHA-256 digest mismatch for {}",
                entry.path
            )));
        }
        let asset = admit_bytes(
            budget,
            slice,
            asset_kind,
            policy,
            previous.and_then(|map| map.get(&entry.path)),
        )?;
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
    Ok(out)
}

fn load_leased_workbench(
    lease: &Arc<PackageLease>,
    budget: &ByteBudget,
    policy: &DocumentPolicy,
    previous: Option<&BTreeMap<String, HttpAsset>>,
) -> AssetResult<BTreeMap<String, HttpAsset>> {
    let payload = lease
        .payload("workbench")
        .map_err(|e| AssetError::Invalid(format!("resolve workbench payload: {e}")))?;
    let export = lease
        .manifest()
        .exports
        .get("workbench")
        .filter(|exp| exp.kind == ExportKind::PayloadTree)
        .ok_or_else(|| AssetError::Invalid("missing workbench payload_tree export".into()))?;
    let expected_index_digest = export
        .index_digest
        .as_deref()
        .ok_or_else(|| AssetError::Invalid("workbench export lacks index_digest".into()))?;

    let payload_root = payload.path();
    let object_root = payload_root
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| AssetError::Invalid("invalid package payload parent layout".into()))?;
    let index_path = object_root.join("content").join(&export.path);
    let idx_meta = fs::symlink_metadata(&index_path)
        .map_err(|e| AssetError::Invalid(format!("stat workbench index: {e}")))?;
    if !idx_meta.is_file()
        || idx_meta.file_type().is_symlink()
        || idx_meta.len() > MAXIMUM_WORKBENCH_INDEX_BYTES
    {
        return Err(AssetError::Invalid(
            "invalid or oversized retained workbench index".into(),
        ));
    }
    let index_bytes =
        fs::read(&index_path).map_err(|e| AssetError::Invalid(format!("read index: {e}")))?;
    if hex::encode(Sha256::digest(&index_bytes)) != expected_index_digest {
        return Err(AssetError::Invalid(
            "retained workbench index SHA-256 mismatch".into(),
        ));
    }
    let (header, index_end) = parse_tree_index(&index_bytes)?;
    if index_end != index_bytes.len() {
        return Err(AssetError::Invalid(
            "retained workbench index contains unexpected trailing bytes".into(),
        ));
    }

    let mut out = BTreeMap::new();
    for entry in &header.files {
        if entry.executable {
            return Err(AssetError::Invalid(
                "workbench payload cannot contain executables".into(),
            ));
        }
        validate_portable_rel(&entry.path)?;
        let asset_kind = kind(&entry.path).ok_or_else(|| {
            AssetError::Invalid(format!(
                "unsupported workbench asset extension: {}",
                entry.path
            ))
        })?;
        let file_path = payload_root.join(&entry.path);
        let meta = fs::symlink_metadata(&file_path)
            .map_err(|e| AssetError::Invalid(format!("stat workbench {}: {e}", entry.path)))?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != entry.bytes as u64 {
            return Err(AssetError::Invalid(format!(
                "workbench payload metadata mismatch for {}",
                entry.path
            )));
        }
        let raw = fs::read(&file_path)
            .map_err(|e| AssetError::Invalid(format!("read workbench {}: {e}", entry.path)))?;
        if raw.len() != entry.bytes || hex::encode(Sha256::digest(&raw)) != entry.digest {
            return Err(AssetError::Invalid(format!(
                "workbench payload SHA-256 mismatch for {}",
                entry.path
            )));
        }
        let asset = admit_bytes(
            budget,
            &raw,
            asset_kind,
            policy,
            previous.and_then(|map| map.get(&entry.path)),
        )?;
        if out.insert(entry.path.clone(), asset).is_some() {
            return Err(AssetError::Invalid(
                "duplicate path in leased workbench".into(),
            ));
        }
    }
    if !out.contains_key("index.html") {
        return Err(AssetError::Invalid(
            "workbench payload must contain index.html".into(),
        ));
    }
    Ok(out)
}

fn load_enabled_modules(
    store: Option<&PackageStore>,
    specs: &[EnabledWebModuleSpec],
    budget: &ByteBudget,
    policy: &DocumentPolicy,
    previous: Option<&BTreeMap<String, LoadedModule>>,
) -> AssetResult<BTreeMap<String, LoadedModule>> {
    if specs.len() > MAXIMUM_ENABLED_MODULES {
        return Err(AssetError::Invalid(
            "enabled web_module count exceeds 64".into(),
        ));
    }
    if specs.is_empty() {
        return Ok(BTreeMap::new());
    }
    let store = store.ok_or_else(|| {
        AssetError::Invalid("enabled web_module specs require an active PackageStore".into())
    })?;
    let mut modules = BTreeMap::new();
    for spec in specs {
        rsi_packages::validate_identifier(&spec.package)
            .map_err(|e| AssetError::Invalid(e.to_string()))?;
        rsi_packages::validate_identifier(&spec.export)
            .map_err(|e| AssetError::Invalid(e.to_string()))?;
        if modules.contains_key(&spec.package) {
            return Err(AssetError::Invalid(format!(
                "duplicate enabled web_module package: {}",
                spec.package
            )));
        }
        validate_portable_rel(&spec.entry)?;
        if kind(&spec.entry) != Some(AssetType::JavaScript) {
            return Err(AssetError::Invalid(format!(
                "web_module entry must be .js: {}",
                spec.entry
            )));
        }
        for style in &spec.styles {
            validate_portable_rel(style)?;
            if kind(style) != Some(AssetType::Css) {
                return Err(AssetError::Invalid(format!(
                    "web_module style must be .css: {style}"
                )));
            }
        }
        if let Some(cfg) = &spec.config {
            let encoded = serde_json::to_vec(cfg)
                .map_err(|_| AssetError::Invalid("invalid web_module config".into()))?;
            if encoded.len() > 64 * 1024 {
                return Err(AssetError::Invalid(
                    "web_module config exceeds 64 KiB".into(),
                ));
            }
        }

        let lease = Arc::new(
            store
                .acquire(&spec.package)
                .map_err(|e| AssetError::Invalid(format!("acquire {}: {e}", spec.package)))?,
        );
        let export_dir = lease
            .export(&spec.export, ExportKind::WebAssets)
            .map_err(|e| {
                AssetError::Invalid(format!("export {}.{}: {e}", spec.package, spec.export))
            })?;

        let prev_mod = previous.and_then(|m| m.get(&spec.package));
        let mut files = BTreeMap::new();
        let entry_bytes =
            read_verified_export_file(&lease, &spec.export, &export_dir, &spec.entry)?;
        let entry_sha256 = hex::encode(Sha256::digest(&entry_bytes));
        let entry_asset = admit_bytes(
            budget,
            &entry_bytes,
            AssetType::JavaScript,
            policy,
            prev_mod.and_then(|m| m.files.get(&spec.entry)),
        )?;
        files.insert(spec.entry.clone(), entry_asset);

        for style in &spec.styles {
            let style_bytes = read_verified_export_file(&lease, &spec.export, &export_dir, style)?;
            let style_asset = admit_bytes(
                budget,
                &style_bytes,
                AssetType::Css,
                policy,
                prev_mod.and_then(|m| m.files.get(style)),
            )?;
            if files.insert(style.clone(), style_asset).is_some() {
                return Err(AssetError::Invalid(format!(
                    "duplicate style path: {style}"
                )));
            }
        }

        modules.insert(
            spec.package.clone(),
            LoadedModule {
                abi: spec.abi,
                entry_rel: spec.entry.clone(),
                entry_sha256,
                style_rels: spec.styles.clone(),
                config: spec.config.clone(),
                files,
                _lease: lease,
            },
        );
    }
    Ok(modules)
}

fn read_verified_export_file(
    lease: &PackageLease,
    export_name: &str,
    export_dir: &Path,
    rel_path: &str,
) -> AssetResult<Vec<u8>> {
    let manifest_export = lease
        .manifest()
        .exports
        .get(export_name)
        .ok_or_else(|| AssetError::Invalid("missing manifest export".into()))?;
    let expected_manifest_path = format!("{}/{rel_path}", manifest_export.path);
    let record = lease
        .manifest()
        .files
        .iter()
        .find(|f| f.path == expected_manifest_path)
        .ok_or_else(|| {
            AssetError::Invalid(format!(
                "web_module file not declared in package manifest: {expected_manifest_path}"
            ))
        })?;
    let disk_path = export_dir.join(rel_path);
    let meta = fs::symlink_metadata(&disk_path)
        .map_err(|e| AssetError::Invalid(format!("stat {expected_manifest_path}: {e}")))?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != record.bytes {
        return Err(AssetError::Invalid(format!(
            "web_module file metadata mismatch: {expected_manifest_path}"
        )));
    }
    let bytes = fs::read(&disk_path)
        .map_err(|e| AssetError::Invalid(format!("read {expected_manifest_path}: {e}")))?;
    if bytes.len() as u64 != record.bytes || hex::encode(Sha256::digest(&bytes)) != record.digest {
        return Err(AssetError::Invalid(format!(
            "web_module SHA-256 mismatch: {expected_manifest_path}"
        )));
    }
    Ok(bytes)
}

fn compute_generation_revision(
    trusted_inline_styles: bool,
    workbench_files: &BTreeMap<String, HttpAsset>,
    modules: &BTreeMap<String, LoadedModule>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rsi-web-module-graph-v2\0");
    hasher.update([u8::from(trusted_inline_styles)]);
    hasher.update((workbench_files.len() as u64).to_le_bytes());
    for (path, asset) in workbench_files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((asset.bytes.len() as u64).to_le_bytes());
        hasher.update(asset.bytes.as_bytes());
    }
    hasher.update((modules.len() as u64).to_le_bytes());
    for (pkg, module) in modules {
        hasher.update((pkg.len() as u64).to_le_bytes());
        hasher.update(pkg.as_bytes());
        let abi_bytes = serde_json::to_vec(&module.abi).expect("closed abi");
        hasher.update((abi_bytes.len() as u64).to_le_bytes());
        hasher.update(&abi_bytes);
        hasher.update((module.entry_rel.len() as u64).to_le_bytes());
        hasher.update(module.entry_rel.as_bytes());
        hasher.update(module.entry_sha256.as_bytes());
        // Ordered stylesheet declarations determine CSS cascade precedence!
        hasher.update((module.style_rels.len() as u64).to_le_bytes());
        for style_rel in &module.style_rels {
            hasher.update((style_rel.len() as u64).to_le_bytes());
            hasher.update(style_rel.as_bytes());
        }
        hasher.update((module.files.len() as u64).to_le_bytes());
        for (rel, asset) in &module.files {
            hasher.update((rel.len() as u64).to_le_bytes());
            hasher.update(rel.as_bytes());
            hasher.update((asset.bytes.len() as u64).to_le_bytes());
            hasher.update(asset.bytes.as_bytes());
        }
        match &module.config {
            Some(cfg) => {
                hasher.update([1]);
                let bytes = serde_json::to_vec(cfg).expect("validated config");
                hasher.update((bytes.len() as u64).to_le_bytes());
                hasher.update(&bytes);
            }
            None => hasher.update([0]),
        }
    }
    hex::encode(hasher.finalize())
}

impl WebModuleGraph {
    /// Creates an empty `WebModuleGraph` owning a dedicated `64 MiB` `ByteBudget`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_budget(ByteBudget::default())
    }

    /// Creates a `WebModuleGraph` sharing an existing `64 MiB` `ByteBudget` (e.g. with `WebAssetControl`).
    #[must_use]
    pub fn with_budget(budget: ByteBudget) -> Self {
        Self {
            budget,
            state: Mutex::new(GraphState::default()),
            changed: watch::channel(None).0,
        }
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

    /// Current generation snapshot, if initialized.
    #[must_use]
    pub fn current(&self) -> Option<Arc<ModuleGraphGeneration>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
            .clone()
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

    /// Stages a validated candidate generation from either a leased package payload or a bounded archive.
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
        let (workbench_files, workbench_lease) = match source {
            WorkbenchSource::Archive(tree_bytes) => (
                parse_workbench_tree(
                    tree_bytes,
                    &self.budget,
                    &policy,
                    previous.as_ref().map(|g| &g.workbench_files),
                )?,
                None,
            ),
            WorkbenchSource::LeasedPackage(lease) => (
                load_leased_workbench(
                    lease,
                    &self.budget,
                    &policy,
                    previous.as_ref().map(|g| &g.workbench_files),
                )?,
                Some(Arc::clone(lease)),
            ),
        };
        let modules = load_enabled_modules(
            store,
            enabled_specs,
            &self.budget,
            &policy,
            previous.as_ref().map(|g| &g.modules),
        )?;
        let revision =
            compute_generation_revision(trusted_inline_styles, &workbench_files, &modules);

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
            trusted_inline_styles,
            reload_required: false,
            workbench_files,
            _workbench_lease: workbench_lease,
            modules,
            rendered_html: Mutex::new(None),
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
        })
    }

    /// Builds the deterministic JSON `WebBootManifest` for `current` (fresh documents always boot with `reload_required: false`).
    pub fn boot_manifest(
        &self,
        desktop_bridge: &ProtocolDescriptor,
    ) -> AssetResult<WebBootManifest> {
        let current = self.current().ok_or(AssetError::Closed)?;
        let rev = &current.revision;
        let mut modules = Vec::with_capacity(current.modules.len());
        for (id, m) in &current.modules {
            modules.push(WebBootModuleEntry {
                id: id.clone(),
                abi: m.abi,
                entry_url: format!("/document/modules/{rev}/{id}/{}", m.entry_rel),
                entry_sha256: m.entry_sha256.clone(),
                style_urls: m
                    .style_rels
                    .iter()
                    .map(|s| format!("/document/modules/{rev}/{id}/{s}"))
                    .collect(),
                config: m.config.clone(),
            });
        }
        Ok(WebBootManifest {
            revision: current.revision.clone(),
            reload_required: false,
            trusted_inline_styles: current.trusted_inline_styles,
            desktop_bridge: desktop_bridge.clone(),
            modules,
        })
    }

    /// Renders `/document/` HTML with `<script id="rsi-web-boot" type="application/json">` injected safely,
    /// caching the single admitted `HttpAsset` per generation so repeated document loads are zero-allocation.
    pub fn render_document_html(
        &self,
        desktop_bridge: &ProtocolDescriptor,
    ) -> rsi_api_protocol::Result<HttpAsset> {
        let current = self.current().ok_or(ApiError::Unavailable)?;
        {
            let cached = current
                .rendered_html
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((desc, asset)) = cached.as_ref()
                && desc == desktop_bridge
            {
                return Ok(asset.clone());
            }
        }
        let index_asset = current
            .workbench_files
            .get("index.html")
            .ok_or(ApiError::Unavailable)?;
        let manifest = self
            .boot_manifest(desktop_bridge)
            .map_err(|_| ApiError::Unavailable)?;
        let json_str = serde_json::to_string(&manifest)
            .map_err(|_| ApiError::Backend("boot manifest serialize".into()))?
            .replace("</", "<\\/");
        let boot_tag =
            format!(r#"<script id="rsi-web-boot" type="application/json">{json_str}</script>"#);
        let raw_html = std::str::from_utf8(index_asset.bytes.as_bytes())
            .map_err(|_| ApiError::Backend("workbench index.html must be UTF-8".into()))?;
        let rendered = if let Some((before, after)) = raw_html.split_once("</head>") {
            format!("{before}{boot_tag}</head>{after}")
        } else {
            format!("{boot_tag}{raw_html}")
        };
        let retained = self.budget.copy(rendered.as_bytes())?;
        let asset = HttpAsset {
            kind: AssetType::Html,
            bytes: retained,
            policy: index_asset.policy.clone(),
        };
        *current
            .rendered_html
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((desktop_bridge.clone(), asset.clone()));
        Ok(asset)
    }

    /// Resolves workbench assets (`/document/<file>`) or version-leased module assets (`/document/modules/<rev>/<pkg>/<file>`).
    pub fn get_asset(&self, path: &str) -> rsi_api_protocol::Result<Option<HttpAsset>> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = guard.current.as_ref().ok_or(ApiError::Unavailable)?;
        if let Some(rest) = path.strip_prefix("/document/modules/") {
            let Some((rev, pkg_and_rel)) = rest.split_once('/') else {
                return Ok(None);
            };
            let Some((pkg, rel)) = pkg_and_rel.split_once('/') else {
                return Ok(None);
            };
            let target_gen = if current.revision == rev {
                Some(Arc::clone(current))
            } else {
                guard
                    .retiring
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .filter(|g| g.revision == rev && g.leases.load(Ordering::Acquire) > 0)
            };
            let Some(gen_ref) = target_gen else {
                return Ok(None);
            };
            return Ok(gen_ref
                .modules
                .get(pkg)
                .and_then(|m| m.files.get(rel))
                .cloned());
        }
        if let Some(rel) = path.strip_prefix("/document/") {
            if rel.is_empty() || rel == "index.html" {
                return Ok(current.workbench_files.get("index.html").cloned());
            }
            return Ok(current.workbench_files.get(rel).cloned());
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

        // Check `1 retiring` slot rule before replacing a leased `current` generation.
        if let Some(prev_current) = &guard.current
            && prev_current.leases.load(Ordering::Acquire) > 0
            && guard
                .retiring
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|ret| ret.leases.load(Ordering::Acquire) > 0)
        {
            guard.candidate = Some((cand_id, cand_arc));
            return Err(AssetError::Capacity);
        }

        let mut reload_required = false;
        if let Some(prev_current) = &guard.current {
            if prev_current.trusted_inline_styles != cand_arc.trusted_inline_styles {
                reload_required = true;
            }
            if prev_current.workbench_files.len() != cand_arc.workbench_files.len()
                || prev_current
                    .workbench_files
                    .iter()
                    .zip(cand_arc.workbench_files.iter())
                    .any(|((lk, lv), (rk, rv))| {
                        lk != rk || lv.kind != rv.kind || lv.bytes.as_bytes() != rv.bytes.as_bytes()
                    })
            {
                reload_required = true;
            }
            for (prev_id, prev_mod) in &prev_current.modules {
                match cand_arc.modules.get(prev_id) {
                    None => reload_required = true,
                    Some(next_mod)
                        if next_mod.abi != prev_mod.abi
                            || next_mod.entry_sha256 != prev_mod.entry_sha256
                            || next_mod.style_rels != prev_mod.style_rels =>
                    {
                        reload_required = true;
                    }
                    Some(_) => {}
                }
            }
        }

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
            guard.retiring = Some(Arc::downgrade(&old_current));
        }

        let outcome = PublishedModuleGraph {
            revision: published_gen.revision.clone(),
            reload_required,
        };
        self.published = true;
        drop(guard);
        let _ = owner.changed.send(Some(outcome.clone()));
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
}

impl ModuleGraphLease {
    /// Pinned generation revision.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.generation.revision
    }
}

impl Clone for ModuleGraphLease {
    fn clone(&self) -> Self {
        self.generation.leases.fetch_add(1, Ordering::AcqRel);
        Self {
            generation: Arc::clone(&self.generation),
        }
    }
}

impl Drop for ModuleGraphLease {
    fn drop(&mut self) {
        self.generation.leases.fetch_sub(1, Ordering::AcqRel);
    }
}
