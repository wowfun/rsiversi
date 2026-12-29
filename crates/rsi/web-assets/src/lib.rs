//! Bounded immutable Web bundle provider over the ordinary HTTP asset capability.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_api_http::{AssetType, DocumentPolicy, HttpAsset, HttpAssetsContract};
use rsi_api_protocol::{ByteBudget, MAXIMUM_API_BYTES, RetainedBytes};
use rsi_counters::Mutex;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct AdmittedFile {
    digest: [u8; 32],
    bytes: RetainedBytes,
}

mod deferred;
use deferred::AssetFile;

#[derive(Clone, Debug)]
struct StoredAsset {
    file: AssetFile,
    kind: AssetType,
    policy: DocumentPolicy,
}

impl StoredAsset {
    async fn response(asset: Option<Self>) -> rsi_api_protocol::Result<Option<HttpAsset>> {
        let Some(asset) = asset else { return Ok(None) };
        Ok(Some(HttpAsset {
            bytes: asset.file.bytes().await?,
            kind: asset.kind,
            policy: asset.policy,
        }))
    }
}

type AssetSizes = BTreeMap<usize, Vec<Weak<AdmittedFile>>>;

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct FileStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}
#[cfg(not(unix))]
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct FileStamp;

#[derive(Clone, Debug)]
enum StampedFile {
    Resident(Weak<AdmittedFile>),
    Deferred(Weak<deferred::DeferredAsset>),
}

/// One budget and a weak byte index shared by the document and its modules.
#[derive(Clone, Debug)]
pub struct SharedAssetPool {
    budget: ByteBudget,
    by_size: Arc<Mutex<AssetSizes>>,
    by_stamp: Arc<Mutex<BTreeMap<FileStamp, StampedFile>>>,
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
            by_stamp: Arc::new(Mutex::new(BTreeMap::new())),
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

    fn candidates(&self, size: usize) -> Vec<Arc<AdmittedFile>> {
        let mut table = self
            .by_size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entries) = table.get_mut(&size) else {
            return Vec::new();
        };
        let mut live = Vec::with_capacity(entries.len());
        entries.retain(|entry| {
            if let Some(bytes) = entry.upgrade() {
                live.push(bytes);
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

    #[cfg(test)]
    fn copy(&self, raw: &[u8]) -> AssetResult<Arc<AdmittedFile>> {
        for existing in self.candidates(raw.len()) {
            if existing.bytes.as_bytes() == raw {
                return Ok(existing);
            }
        }
        Ok(self.register(self.budget.copy(raw).map_err(|_| AssetError::Capacity)?))
    }

    fn register(&self, bytes: RetainedBytes) -> Arc<AdmittedFile> {
        let digest = rsi_counters::observe!(Hashing, Sha256::digest(bytes.as_bytes())).into();
        let mut table = self
            .by_size
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.len() > 4096 {
            table.retain(|_, entries| {
                entries.retain(|entry| entry.strong_count() != 0);
                !entries.is_empty()
            });
        }
        // Another owner may have published the same bytes while we read.
        let entries = table.entry(bytes.len()).or_default();
        if let Some(existing) = entries
            .iter()
            .filter_map(Weak::upgrade)
            .find(|b| b.digest == digest)
        {
            return existing;
        }
        let shared = Arc::new(AdmittedFile { digest, bytes });
        entries.push(Arc::downgrade(&shared));
        shared
    }

    fn reader(&self) -> DirectoryReader<'_> {
        DirectoryReader {
            pool: self,
            stamps: None,
        }
    }
}

struct DirectoryReader<'a> {
    pool: &'a SharedAssetPool,
    stamps: Option<BTreeMap<FileStamp, StampedFile>>,
}

impl Drop for DirectoryReader<'_> {
    fn drop(&mut self) {
        let Some(stamps) = &mut self.stamps else {
            return;
        };
        if stamps.len() > 4096 {
            stamps.retain(|_, file| match file {
                StampedFile::Resident(file) => file.strong_count() != 0,
                StampedFile::Deferred(file) => file.strong_count() != 0,
            });
        }
        let mut index = self
            .pool
            .by_stamp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // An overlapping directory read can return its own entries first.
        index.append(stamps);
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
    EnabledWebModuleSpec, MAX_RETIRING_GENERATIONS, MAXIMUM_WEB_PUBLIC_CONFIG_BYTES,
    ModuleGraphCandidate, ModuleGraphGeneration, ModuleGraphLease, PublishedModuleGraph,
    WebBootManifest, WebBootModuleEntry, WebModuleAbi, WebModuleGraph, WorkbenchSource,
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
    fn prepare(
        desired: &ConfigValue,
        pairing: Option<pairing::Identity>,
    ) -> rsi_meta::Result<PreparedActivation> {
        rsi_counters::observe!(Serialization);
        let mut config = Self::deserialize(desired)
            .map_err(|_| MetaError::InvalidInput("invalid Web assets configuration".into()))?;
        config.validate()?;
        config.discover_renderers = pairing.is_some() && desired.get("files").is_none();
        config.pairing = pairing;
        let retained = size_of::<Self>()
            + config.directory.capacity()
            + config.files.capacity() * size_of::<String>()
            + config.files.iter().map(String::capacity).sum::<usize>();
        Ok(PreparedActivation::with_state(
            ConfigValue::Null,
            config,
            retained,
        ))
    }

    fn validate(&self) -> rsi_meta::Result<()> {
        rsi_counters::observe!(Verification);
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
        Config::prepare(desired, None)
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
            .initialize(config)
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
    requires_application: bool,
    files: BTreeMap<String, StoredAsset>,
    desktop_bridge: Option<rsi_api_protocol::ProtocolDescriptor>,
}
fn load(
    mut config: Config,
    stop: Option<&CancellationToken>,
    shared_pool: &SharedAssetPool,
    mut inputs: Option<&mut publication::Inputs>,
) -> AssetResult<LoadedAssets> {
    let directory = Arc::new(open_directory(&config.directory).map_err(io_error)?);
    if config.pairing.is_some()
        && let Some(watch) = &mut inputs
    {
        watch.observe(&directory, pairing::RECEIPT);
    }
    let receipt = config
        .pairing
        .as_ref()
        .map(|identity| pairing::read(&directory, identity))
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
    let mut reader = shared_pool.reader();
    let mut next = 0;
    while let Some(name) = config.files.get(next) {
        if stop.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Closed);
        }
        next += 1;
        let path = format!("/{name}");
        if let Some(watch) = &mut inputs {
            watch.observe(&directory, name);
        }
        let file = reader.open(&directory, name, deferred::cold(name), stop)?;
        let asset = StoredAsset {
            policy: workbench_policy(name, config.trusted_inline_styles),
            kind: kind(name).expect("validated extension"),
            file,
        };
        if config.discover_renderers && name == "ui-renderers.json" {
            discover_renderer_files(&mut config, &asset)?;
        }
        files.insert(path, asset);
    }
    let requires_application = receipt
        .as_ref()
        .is_some_and(pairing::Receipt::requires_application_document);
    let desktop_bridge = match receipt {
        Some(receipt) => {
            let bridge = pairing::verify(receipt, &files)?;
            if let Some(declared) = parse_desktop_bridge_meta(files.get("/index.html"))?
                && declared != bridge
            {
                return Err(AssetError::Invalid(format!(
                    "Web launcher declares {} v{} but receipt declares {} v{}",
                    declared.name, declared.version, bridge.name, bridge.version
                )));
            }
            Some(bridge)
        }
        None if config.pairing.is_some() => parse_desktop_bridge_meta(files.get("/index.html"))?,
        None => None,
    };
    Ok(LoadedAssets {
        requires_application,
        files,
        desktop_bridge,
    })
}

fn parse_desktop_bridge_meta(
    index_html: Option<&StoredAsset>,
) -> AssetResult<Option<rsi_api_protocol::ProtocolDescriptor>> {
    let Some(asset) = index_html else {
        return Ok(None);
    };
    rsi_counters::observe!(Encoding);
    let html = std::str::from_utf8(asset.file.resident().as_bytes())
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
fn workbench_policy(name: &str, inline: bool) -> DocumentPolicy {
    match name {
        "preview-local.html" => return DocumentPolicy::SandboxLocalPreview,
        "plugin-sandbox.html" => return DocumentPolicy::SandboxLocal,
        "preview-online.html" => return DocumentPolicy::SandboxHttps,
        "index.html" => {}
        _ => return DocumentPolicy::default(),
    }
    let frame_paths = vec![
        "/preview-local.html".into(),
        "/preview-online.html".into(),
        "/plugin-sandbox.html".into(),
        "/downloads/".into(),
        "/download-worker.js".into(),
    ];
    if inline {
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
fn discover_renderer_files(config: &mut Config, asset: &StoredAsset) -> AssetResult<()> {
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
fn asset_metadata(file: &File) -> AssetResult<(usize, std::fs::Metadata)> {
    let metadata = file.metadata().map_err(io_error)?;
    let size = asset_size(metadata.is_file(), metadata.len())?;
    Ok((size, metadata))
}

fn asset_size(regular: bool, size: u64) -> AssetResult<usize> {
    if !regular || rsi_counters::observe!(Budgets, size > MAXIMUM_API_BYTES as u64) {
        return Err(AssetError::Invalid(
            "Web asset must be a regular file within 64 MiB".into(),
        ));
    }
    Ok(usize::try_from(size).expect("bounded asset length"))
}

#[cfg(unix)]
fn alias_stamp(metadata: &std::fs::Metadata) -> Option<FileStamp> {
    use std::os::unix::fs::MetadataExt as _;
    if metadata.nlink() < 2 {
        return None;
    }
    rsi_counters::observe!(Fingerprinting);
    Some(file_stamp(metadata))
}

#[cfg(unix)]
fn file_stamp(metadata: &std::fs::Metadata) -> FileStamp {
    use std::os::unix::fs::MetadataExt as _;
    FileStamp {
        dev: metadata.dev(),
        ino: metadata.ino(),
        size: metadata.len(),
        mtime: metadata.mtime(),
        mtime_nsec: metadata.mtime_nsec(),
        ctime: metadata.ctime(),
        ctime_nsec: metadata.ctime_nsec(),
    }
}

#[cfg(not(unix))]
fn alias_stamp(_: &std::fs::Metadata) -> Option<FileStamp> {
    None
}

fn read_asset_bytes(
    mut file: impl Read,
    size: usize,
    pool: &SharedAssetPool,
    stop: Option<&CancellationToken>,
) -> AssetResult<Arc<AdmittedFile>> {
    let mut candidates = pool.candidates(size);
    let Some(mut first) = candidates.pop() else {
        return read_new_asset(file, pool, stop, size, &[], &[]);
    };

    // All remaining candidates match every byte before this block.
    let mut buffer = [0_u8; 16 * 1024];
    for start in (0..size).step_by(buffer.len()) {
        if stop.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Closed);
        }
        let end = (start + buffer.len()).min(size);
        let block = &mut buffer[..end - start];
        file.read_exact(block).map_err(io_error)?;
        candidates.retain(|candidate| candidate.bytes[start..end] == *block);
        if first.bytes[start..end] != *block {
            let Some(next) = candidates.pop() else {
                return read_new_asset(file, pool, stop, size, &first.bytes[..start], block);
            };
            first = next;
        }
    }
    check_eof(&mut file)?;
    Ok(first)
}

fn read_new_asset(
    mut file: impl Read,
    pool: &SharedAssetPool,
    stop: Option<&CancellationToken>,
    size: usize,
    prefix: &[u8],
    mismatch: &[u8],
) -> AssetResult<Arc<AdmittedFile>> {
    let reserved = pool
        .budget
        .reserve(size)
        .map_err(|_| AssetError::Capacity)?;
    let mut bytes = Vec::with_capacity(size);
    bytes.extend_from_slice(prefix);
    bytes.extend_from_slice(mismatch);
    let read = bytes.len();
    bytes.resize(size, 0);
    for chunk in bytes[read..].chunks_mut(128 * 1024) {
        if stop.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Closed);
        }
        file.read_exact(chunk).map_err(io_error)?;
    }
    check_eof(&mut file)?;
    Ok(pool.register(
        reserved
            .retain_vec(bytes)
            .map_err(|_| AssetError::Capacity)?,
    ))
}

fn check_eof(file: &mut impl Read) -> AssetResult<()> {
    rsi_counters::observe!(Verification);
    if file.read(&mut [0; 1]).map_err(io_error)? != 0 {
        return Err(AssetError::Invalid("Web asset grew while loading".into()));
    }
    Ok(())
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
fn open_subdirectory(parent: &AssetDirectory, name: &str) -> std::io::Result<AssetDirectory> {
    use rustix::fs::{Mode, OFlags, openat};
    Ok(File::from(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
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
fn open_subdirectory(parent_path: &AssetDirectory, name: &str) -> std::io::Result<AssetDirectory> {
    open_directory(&parent_path.join(name))
}
fn open_file(directory: &AssetDirectory, mut name: &str) -> std::io::Result<File> {
    #[cfg(unix)]
    use rustix::fs::{Mode, OFlags, openat};
    #[cfg(unix)]
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    #[cfg(target_os = "linux")]
    if name.contains('/') {
        use rustix::fs::{ResolveFlags, openat2};
        match openat2(
            directory,
            name,
            flags,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(file) => return Ok(file.into()),
            Err(rustix::io::Errno::NOSYS) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut parent = None;
    while let Some((part, rest)) = name.split_once('/') {
        parent = Some(open_subdirectory(
            parent.as_ref().unwrap_or(directory),
            part,
        )?);
        name = rest;
    }
    let parent = parent.as_ref().unwrap_or(directory);
    #[cfg(unix)]
    {
        Ok(openat(parent, name, flags, Mode::empty())?.into())
    }
    #[cfg(not(unix))]
    {
        let path = parent.join(name);
        if std::fs::symlink_metadata(&path)?.is_symlink() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        File::open(path)
    }
}
