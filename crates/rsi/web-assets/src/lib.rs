//! Bounded immutable Web bundle provider over the ordinary HTTP asset capability.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_api_http::{AssetType, HttpAsset, HttpAssetsContract};
use rsi_api_protocol::{ByteBudget, MAXIMUM_API_BYTES, RetainedBytes};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(crate) struct SharedAssetEntry {
    pub(crate) bytes: RetainedBytes,
    pub(crate) sha256: [u8; 32],
}

/// Shared `ByteBudget` and content-addressed weak seed table deduplicating identical
/// immutable files across `WebAssetControl` and `WebModuleGraph`.
#[derive(Clone, Debug)]
pub struct SharedAssetPool {
    budget: ByteBudget,
    by_size: Arc<Mutex<BTreeMap<usize, Vec<Weak<SharedAssetEntry>>>>>,
}

impl Default for SharedAssetPool {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedAssetPool {
    /// Creates a shared asset pool with the standard `64 MiB` `ByteBudget`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_budget(ByteBudget::default())
    }

    /// Creates a shared asset pool backed by an explicit `ByteBudget`.
    #[must_use]
    pub fn with_budget(budget: ByteBudget) -> Self {
        Self {
            budget,
            by_size: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Underlying shared byte budget.
    #[must_use]
    pub fn budget(&self) -> &ByteBudget {
        &self.budget
    }

    /// Currently retained bytes across all owners sharing this pool.
    #[must_use]
    pub fn used(&self) -> usize {
        self.budget.used()
    }

    pub(crate) fn candidates_of_size(&self, size: usize) -> Vec<Arc<SharedAssetEntry>> {
        let mut table = self
            .by_size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entries) = table.get_mut(&size) else {
            return Vec::new();
        };
        let mut live = Vec::with_capacity(entries.len().min(8));
        entries.retain(|weak| {
            if let Some(strong) = weak.upgrade() {
                if live.len() < 8 {
                    live.push(strong);
                }
                true
            } else {
                false
            }
        });
        if entries.is_empty() {
            table.remove(&size);
        }
        live
    }

    pub(crate) fn find_by_ptr(&self, bytes: &RetainedBytes) -> Option<Arc<SharedAssetEntry>> {
        let ptr = bytes.as_bytes().as_ptr();
        self.candidates_of_size(bytes.len())
            .into_iter()
            .find(|entry| entry.bytes.as_bytes().as_ptr() == ptr)
    }

    pub(crate) fn find_by_digest_and_slice(
        &self,
        sha256: &[u8; 32],
        raw: &[u8],
    ) -> Option<Arc<SharedAssetEntry>> {
        self.candidates_of_size(raw.len())
            .into_iter()
            .find(|entry| &entry.sha256 == sha256 && entry.bytes.as_bytes() == raw)
    }

    pub(crate) fn register(
        &self,
        bytes: RetainedBytes,
        sha256: [u8; 32],
    ) -> Arc<SharedAssetEntry> {
        let size = bytes.len();
        let mut table = self
            .by_size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.len() > 4096 {
            table.retain(|_, entries| {
                entries.retain(|weak| weak.strong_count() > 0);
                !entries.is_empty()
            });
        }
        let entries = table.entry(size).or_default();
        let mut existing = None;
        entries.retain(|weak| {
            if let Some(strong) = weak.upgrade() {
                if existing.is_none()
                    && strong.sha256 == sha256
                    && strong.bytes.as_bytes() == bytes.as_bytes()
                {
                    existing = Some(strong);
                }
                true
            } else {
                false
            }
        });
        if let Some(strong) = existing {
            return strong;
        }
        let entry = Arc::new(SharedAssetEntry { bytes, sha256 });
        entries.push(Arc::downgrade(&entry));
        entry
    }
}

/// Optional local contract allowing `WebAssetsFactory` and `WebModuleGraph` to share one `SharedAssetPool`.
#[derive(Debug)]
pub struct SharedAssetPoolContract;
impl LocalContract for SharedAssetPoolContract {
    const KEY: &'static str = "rsi.web.assets.shared_pool";
    type Service = SharedAssetPool;
}

#[cfg(unix)]
type AssetDirectory = File;
#[cfg(not(unix))]
type AssetDirectory = PathBuf;

mod module_graph;
pub use module_graph::{
    EnabledWebModuleSpec, MAX_RETIRING_GENERATIONS, ModuleGraphCandidate, ModuleGraphGeneration,
    ModuleGraphLease, PublishedModuleGraph, WebBootManifest, WebBootModuleEntry, WebModuleAbi,
    WebModuleGraph, WorkbenchSource,
};
mod pairing;
pub use pairing::{
    PairedWebAssetsFactory, VerifiedWebAssetsFactory, application_document_receipt,
    pairing_receipt, pairing_receipt_with_document,
};
mod publication;
mod manifest {
    include!(concat!(env!("OUT_DIR"), "/bundle.rs"));
}
pub use publication::{
    AssetCandidate, AssetError, AssetResult, BOOTSTRAP as BOOTSTRAP_FILES, BundleLease,
    StageTicket, WebAssetControl, WebAssetControlContract,
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    directory: PathBuf,
    #[serde(default = "default_files")]
    files: Vec<String>,
    #[serde(default)]
    watch: bool,
    #[serde(default)]
    trusted_inline_styles: bool,
    #[serde(skip)]
    pairing: Option<pairing::Identity>,
    #[serde(skip)]
    discover_renderers: bool,
}
fn default_files() -> Vec<String> {
    manifest::DEFAULT_FILES
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
}
fn kind(name: &str) -> Option<AssetType> {
    match name.rsplit('.').next()? {
        "html" => Some(AssetType::Html),
        "js" | "mjs" => Some(AssetType::JavaScript),
        "css" => Some(AssetType::Css),
        "wasm" => Some(AssetType::Wasm),
        "json" | "map" | "webmanifest" => Some(AssetType::Json),
        "txt" | "md" => Some(AssetType::Text),
        "png" => Some(AssetType::Png),
        "webp" => Some(AssetType::Webp),
        "jpg" | "jpeg" => Some(AssetType::Jpeg),
        "gif" => Some(AssetType::Gif),
        "ico" => Some(AssetType::Ico),
        "svg" => Some(AssetType::Svg),
        "woff" => Some(AssetType::Woff),
        "woff2" => Some(AssetType::Woff2),
        "ttf" => Some(AssetType::Ttf),
        _ => None,
    }
}
impl Config {
    fn validate(&self) -> rsi_meta::Result<()> {
        let mut unique = BTreeSet::new();
        if !self.directory.is_absolute()
            || self.directory.as_os_str().len() > 16 * 1024
            || self.files.is_empty()
            || self.files.len() > 4096
            || !self.files.iter().any(|file| file == "index.html")
            || self.files.iter().any(|file| {
                file.is_empty()
                    || file.len() > 512
                    || file.starts_with('/')
                    || file.ends_with('/')
                    || file.split('/').any(|seg| {
                        seg.is_empty()
                            || seg == "."
                            || seg == ".."
                            || seg.starts_with('.')
                            || !seg.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
                            })
                    })
                    || kind(file).is_none()
                    || !unique.insert(file)
            })
        {
            return Err(MetaError::InvalidInput(
                "invalid bounded Web asset directory or file list".into(),
            ));
        }
        Ok(())
    }
}

/// Ordinary owner of one complete, bounded immutable asset generation.
#[derive(Clone, Debug, Default)]
pub struct WebAssetsFactory;
#[async_trait]
impl PluginFactory for WebAssetsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: Config = serde_json::from_value(desired.clone())
            .map_err(|_| MetaError::InvalidInput("invalid Web assets configuration".into()))?;
        config.validate()?;
        Ok(PreparedActivation::with_state(
            ConfigValue::Null,
            config,
            32 * 1024,
        ))
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<Config>()?;
        let execution = plan.context().runtime().execution().clone();
        let owner = match plan.context().lookup_local::<SharedAssetPoolContract>() {
            Some(pool) => WebAssetControl::with_shared_pool(execution, (*pool).clone()),
            None => WebAssetControl::new(execution),
        };
        let cleanup = owner.clone();
        plan.defer(
            "retire Web assets and join bundle readers",
            Box::new(move || {
                Box::pin(async move {
                    cleanup.close().await;
                    Ok(())
                })
            }),
        )?;
        owner
            .initialize(config.clone())
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let assets = plan
            .context()
            .provide_local::<HttpAssetsContract>(owner.clone())?;
        let control = plan
            .context()
            .provide_local::<WebAssetControlContract>(owner)?;
        plan.defer(
            "withdraw Web asset capabilities",
            Box::new(move || {
                Box::pin(async move {
                    drop((assets, control));
                    Ok(())
                })
            }),
        )
    }
}

struct LoadedAssets {
    files: BTreeMap<String, HttpAsset>,
    shared_atoms: Vec<Arc<SharedAssetEntry>>,
    desktop_bridge: Option<rsi_api_protocol::ProtocolDescriptor>,
}
fn load(
    mut config: Config,
    stop: Option<&CancellationToken>,
    budget: &ByteBudget,
    shared_pool: Option<&SharedAssetPool>,
    previous: Option<&BTreeMap<String, HttpAsset>>,
) -> AssetResult<LoadedAssets> {
    let directory = open_directory(&config.directory).map_err(io_error)?;
    let receipt = config
        .pairing
        .as_ref()
        .map(|identity| pairing::read(&directory, &config.directory, identity))
        .transpose()?
        .flatten();
    if let Some(receipt) = &receipt {
        receipt.configure(&mut config)?;
    } else if config.pairing.is_some() && config.discover_renderers {
        let mut discovered = Vec::new();
        discover_public_files(&config.directory, &mut discovered)?;
        discovered.sort();
        if !discovered.is_empty() {
            config.files = discovered;
            config.discover_renderers = false;
            config
                .validate()
                .map_err(|e| AssetError::Invalid(e.to_string()))?;
        }
    }
    let mut files = BTreeMap::new();
    let mut shared_atoms = Vec::new();
    let mut next = 0;
    while let Some(name) = config.files.get(next) {
        if stop.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Closed);
        }
        next += 1;
        let path = format!("/{name}");
        let file = open_file(&directory, &config.directory, name).map_err(io_error)?;
        let (bytes, atom) = read_asset_bytes(
            file,
            previous.and_then(|files| files.get(&path)),
            shared_pool,
            budget,
            stop,
        )?;
        if let Some(atom) = atom {
            shared_atoms.push(atom);
        }
        let asset = HttpAsset {
            policy: match name.as_str() {
                "preview-local.html" => rsi_api_http::DocumentPolicy::SandboxLocalPreview,
                "plugin-sandbox.html" => rsi_api_http::DocumentPolicy::SandboxLocal,
                "preview-online.html" => rsi_api_http::DocumentPolicy::SandboxHttps,
                "index.html" => application_policy(config.trusted_inline_styles),
                _ => rsi_api_http::DocumentPolicy::default(),
            },
            kind: kind(name).expect("validated extension"),
            bytes,
        };
        if config.discover_renderers && name == "ui-renderers.json" {
            discover_renderer_files(&mut config, &asset)?;
        }
        files.insert(path, asset);
    }
    let desktop_bridge = match receipt {
        Some(receipt) => Some(pairing::verify(receipt, &files)?),
        None if config.pairing.is_some() => parse_desktop_bridge_meta(files.get("/index.html"))?,
        None => None,
    };
    Ok(LoadedAssets {
        files,
        shared_atoms,
        desktop_bridge,
    })
}

fn parse_desktop_bridge_meta(
    index_html: Option<&HttpAsset>,
) -> AssetResult<Option<rsi_api_protocol::ProtocolDescriptor>> {
    let Some(asset) = index_html else {
        return Ok(None);
    };
    let html = std::str::from_utf8(asset.bytes.as_bytes())
        .map_err(|_| AssetError::Invalid("Web launcher index.html must be UTF-8".into()))?;
    let marker = r#"name="rsi-desktop-bridge""#;
    let Some(pos) = html.find(marker) else {
        return Ok(None);
    };
    let tag_start = html[..pos]
        .rfind('<')
        .ok_or_else(|| AssetError::Invalid("missing rsi-desktop-bridge meta tag".into()))?;
    let tag_end = html[pos..]
        .find('>')
        .ok_or_else(|| AssetError::Invalid("unclosed rsi-desktop-bridge meta tag".into()))?;
    let tag = &html[tag_start..pos + tag_end];
    let content_key = r#"content=""#;
    let content_start = tag.find(content_key).ok_or_else(|| {
        AssetError::Invalid("missing content on rsi-desktop-bridge meta tag".into())
    })? + content_key.len();
    let rest = &tag[content_start..];
    let content_end = rest
        .find('"')
        .ok_or_else(|| AssetError::Invalid("unterminated rsi-desktop-bridge content".into()))?;
    let raw = &rest[..content_end];
    let (name, ver_str) = raw.split_once('/').ok_or_else(|| {
        AssetError::Invalid("invalid rsi-desktop-bridge descriptor syntax".into())
    })?;
    let version: u32 = ver_str
        .parse()
        .map_err(|_| AssetError::Invalid("invalid rsi-desktop-bridge version".into()))?;
    let desc = rsi_api_protocol::ProtocolDescriptor {
        name: name.to_owned(),
        version,
    };
    desc.validate().map_err(|_| {
        AssetError::Invalid("invalid rsi-desktop-bridge protocol descriptor".into())
    })?;
    Ok(Some(desc))
}
fn application_policy(inline: bool) -> rsi_api_http::DocumentPolicy {
    let frame_paths = vec![
        "/preview-local.html".into(),
        "/preview-online.html".into(),
        "/plugin-sandbox.html".into(),
        "/downloads/".into(),
        "/download-worker.js".into(),
    ];
    if inline {
        rsi_api_http::DocumentPolicy::TrustedExtensionApplication {
            frame_paths,
            remote_images: true,
            remote_frames: true,
        }
    } else {
        rsi_api_http::DocumentPolicy::Application {
            frame_paths,
            remote_images: true,
            remote_frames: true,
        }
    }
}
fn discover_renderer_files(config: &mut Config, asset: &HttpAsset) -> AssetResult<()> {
    let catalog = publication::renderer_catalog(asset)?;
    for renderer in catalog.renderers {
        for file in renderer.files {
            if !config.files.contains(&file.name) {
                config.files.push(file.name);
            }
        }
    }
    config
        .validate()
        .map_err(|error| AssetError::Invalid(error.to_string()))
}
fn read_asset_bytes(
    mut file: File,
    previous: Option<&HttpAsset>,
    shared_pool: Option<&SharedAssetPool>,
    budget: &ByteBudget,
    stop: Option<&CancellationToken>,
) -> AssetResult<(RetainedBytes, Option<Arc<SharedAssetEntry>>)> {
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() || metadata.len() > MAXIMUM_API_BYTES as u64 {
        return Err(AssetError::Invalid(
            "Web asset must be a regular file within 64 MiB".into(),
        ));
    }
    let size = usize::try_from(metadata.len()).expect("bounded asset length");
    if let Some(previous) = previous.filter(|asset| asset.bytes.len() == size) {
        if identical(&mut file, previous.bytes.as_bytes(), stop)? {
            let atom = shared_pool.map(|pool| {
                pool.find_by_ptr(&previous.bytes).unwrap_or_else(|| {
                    let digest: [u8; 32] = Sha256::digest(previous.bytes.as_bytes()).into();
                    pool.register(previous.bytes.clone(), digest)
                })
            });
            return Ok((previous.bytes.clone(), atom));
        }
        file.rewind().map_err(io_error)?;
    }
    if let Some(pool) = shared_pool {
        let candidates = pool.candidates_of_size(size);
        if !candidates.is_empty() && candidates.len() <= 4 {
            for candidate in candidates {
                if identical(&mut file, candidate.bytes.as_bytes(), stop)? {
                    return Ok((candidate.bytes.clone(), Some(candidate)));
                }
                file.rewind().map_err(io_error)?;
            }
        }
    }
    let reserved = budget.reserve(size).map_err(|_| AssetError::Capacity)?;
    let mut bytes = vec![0; size];
    for chunk in bytes.chunks_mut(128 * 1024) {
        if stop.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Closed);
        }
        file.read_exact(chunk).map_err(io_error)?;
    }
    if file.read(&mut [0; 1]).map_err(io_error)? != 0 {
        return Err(AssetError::Invalid("Web asset grew while loading".into()));
    }
    if let Some(pool) = shared_pool {
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        if let Some(existing) = pool.find_by_digest_and_slice(&sha256, &bytes) {
            return Ok((existing.bytes.clone(), Some(existing)));
        }
        let retained = reserved.retain_vec(bytes).map_err(|_| AssetError::Capacity)?;
        let entry = pool.register(retained.clone(), sha256);
        return Ok((retained, Some(entry)));
    }
    let retained = reserved.retain_vec(bytes).map_err(|_| AssetError::Capacity)?;
    Ok((retained, None))
}
fn identical(
    file: &mut File,
    expected: &[u8],
    stop: Option<&CancellationToken>,
) -> AssetResult<bool> {
    let mut buffer = [0_u8; 8192];
    for chunk in expected.chunks(buffer.len()) {
        if stop.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Closed);
        }
        file.read_exact(&mut buffer[..chunk.len()])
            .map_err(io_error)?;
        if &buffer[..chunk.len()] != chunk {
            return Ok(false);
        }
    }
    Ok(file.read(&mut [0; 1]).map_err(io_error)? == 0)
}
fn io_error(_: std::io::Error) -> AssetError {
    AssetError::Invalid("cannot read a regular Web bundle asset".into())
}

fn discover_public_files(root: &Path, discovered: &mut Vec<String>) -> AssetResult<()> {
    fn walk_assets_subdir(
        dir: &Path,
        prefix: &str,
        depth: usize,
        discovered: &mut Vec<String>,
    ) -> AssetResult<()> {
        if depth > 16 || discovered.len() >= 4096 {
            return Err(AssetError::Invalid(
                "Web bundle public assets exceed directory depth or file count limit".into(),
            ));
        }
        for entry in std::fs::read_dir(dir).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let ft = entry.file_type().map_err(io_error)?;
            if ft.is_symlink() {
                return Err(AssetError::Invalid(
                    "symlinks are not permitted in Web bundle directories".into(),
                ));
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let rel = format!("{prefix}/{name}");
            if ft.is_dir() {
                walk_assets_subdir(&entry.path(), &rel, depth + 1, discovered)?;
            } else if ft.is_file() && kind(&name).is_some() {
                if discovered.len() >= 4096 {
                    return Err(AssetError::Invalid(
                        "Web bundle exceeds maximum file count".into(),
                    ));
                }
                discovered.push(rel);
            }
        }
        Ok(())
    }

    for entry in std::fs::read_dir(root).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let ft = entry.file_type().map_err(io_error)?;
        if ft.is_symlink() {
            return Err(AssetError::Invalid(
                "symlinks are not permitted in Web bundle directories".into(),
            ));
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') || name == "rsi-build.json" {
            continue;
        }
        if ft.is_dir() {
            if name == "assets" {
                walk_assets_subdir(&entry.path(), "assets", 1, discovered)?;
            }
            continue;
        }
        if !ft.is_file() || kind(&name).is_none() {
            continue;
        }
        if discovered.len() >= 4096 {
            return Err(AssetError::Invalid(
                "Web bundle exceeds maximum file count".into(),
            ));
        }
        discovered.push(name);
    }
    Ok(())
}

#[cfg(unix)]
fn open_directory(path: &Path) -> std::io::Result<AssetDirectory> {
    use rustix::fs::{Mode, OFlags, open};
    Ok(File::from(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}
#[cfg(unix)]
fn open_subdirectory(
    parent: &AssetDirectory,
    _: &Path,
    name: &str,
) -> std::io::Result<AssetDirectory> {
    use rustix::fs::{Mode, OFlags, openat};
    Ok(File::from(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}
#[cfg(unix)]
fn open_file(directory: &AssetDirectory, root_path: &Path, name: &str) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let mut parts = name.split('/').peekable();
    let mut owned_dir: Option<AssetDirectory> = None;
    let mut leaf = name;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            leaf = part;
            break;
        }
        let current = owned_dir.as_ref().unwrap_or(directory);
        owned_dir = Some(open_subdirectory(current, root_path, part)?);
    }
    let parent = owned_dir.as_ref().unwrap_or(directory);
    Ok(File::from(openat(
        parent,
        leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}
#[cfg(not(unix))]
fn open_directory(path: &Path) -> std::io::Result<AssetDirectory> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_symlink() || !metadata.is_dir() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(path.to_owned())
}
#[cfg(not(unix))]
fn open_subdirectory(
    _: &AssetDirectory,
    parent_path: &Path,
    name: &str,
) -> std::io::Result<AssetDirectory> {
    open_directory(&parent_path.join(name))
}
#[cfg(not(unix))]
fn open_file(directory: &AssetDirectory, path: &Path, name: &str) -> std::io::Result<File> {
    let mut current = path.to_owned();
    let mut parts = name.split('/').peekable();
    let mut leaf = name;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            leaf = part;
            break;
        }
        current = open_subdirectory(directory, &current, part)?;
    }
    let full = current.join(leaf);
    if std::fs::symlink_metadata(&full)?.is_symlink() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    File::open(full)
}
