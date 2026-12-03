//! Bounded immutable Web bundle provider over the ordinary HTTP asset capability.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_api_http::{AssetType, HttpAsset, HttpAssetsContract};
use rsi_api_protocol::{ByteBudget, MAXIMUM_API_BYTES};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek as _},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
type AssetDirectory = File;
#[cfg(not(unix))]
type AssetDirectory = PathBuf;

mod module_graph;
pub use module_graph::{
    EnabledWebModuleSpec, MAX_RETIRING_GENERATIONS, MAXIMUM_MODULE_OFFER_WIRE_BYTES,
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
        let owner = WebAssetControl::new(plan.context().runtime().execution().clone());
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
    desktop_bridge: Option<rsi_api_protocol::ProtocolDescriptor>,
}
fn load(
    config: &Config,
    stop: &CancellationToken,
    budget: &ByteBudget,
    previous: Option<&BTreeMap<String, HttpAsset>>,
) -> AssetResult<LoadedAssets> {
    let directory = open_directory(&config.directory).map_err(io_error)?;
    let receipt = config
        .pairing
        .as_ref()
        .map(|identity| pairing::read(&directory, &config.directory, identity))
        .transpose()?
        .flatten();
    let mut config = config.clone();
    if let Some(receipt) = &receipt {
        receipt.configure(&mut config)?;
    } else if config.pairing.is_some() && config.discover_renderers {
        let mut discovered = Vec::new();
        for entry in std::fs::read_dir(&config.directory).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let ft = entry.file_type().map_err(io_error)?;
            if ft.is_symlink() {
                return Err(AssetError::Invalid(
                    "symlinks are not permitted in Web bundle directories".into(),
                ));
            }
            if !ft.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') || name == "rsi-build.json" || kind(&name).is_none() {
                continue;
            }
            discovered.push(name);
        }
        discovered.sort();
        if !discovered.is_empty() {
            config.files = discovered;
            config.discover_renderers = false;
            config
                .validate()
                .map_err(|e| AssetError::Invalid(e.to_string()))?;
        }
    }
    let config = &config;
    let mut files = BTreeMap::new();
    let mut pending = std::collections::VecDeque::from(config.files.clone());
    let mut admitted = config.clone();
    while let Some(name) = pending.pop_front() {
        if stop.is_cancelled() {
            return Err(AssetError::Closed);
        }
        let mut file = open_file(&directory, &config.directory, &name).map_err(io_error)?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() || metadata.len() > MAXIMUM_API_BYTES as u64 {
            return Err(AssetError::Invalid(
                "Web asset must be a regular file within 64 MiB".into(),
            ));
        }
        let size = usize::try_from(metadata.len()).expect("bounded asset length");
        if let Some(old) = previous.and_then(|files| files.get(&format!("/{name}"))) {
            if old.bytes.len() == size && identical(&mut file, old.bytes.as_bytes(), stop)? {
                let mut asset = old.clone();
                if name == "index.html" {
                    asset.policy = application_policy(config.trusted_inline_styles);
                }
                files.insert(format!("/{name}"), asset);
                discover_renderer_files(config, &mut admitted, &mut pending, &name, old)?;
                continue;
            }
            file.rewind().map_err(io_error)?;
        }
        let reserved = budget.reserve(size).map_err(|_| AssetError::Capacity)?;
        let mut bytes = vec![0; size];
        for chunk in bytes.chunks_mut(128 * 1024) {
            if stop.is_cancelled() {
                return Err(AssetError::Closed);
            }
            file.read_exact(chunk).map_err(io_error)?;
        }
        if file.read(&mut [0; 1]).map_err(io_error)? != 0 {
            return Err(AssetError::Invalid("Web asset grew while loading".into()));
        }
        let bytes = reserved
            .retain_vec(bytes)
            .map_err(|_| AssetError::Capacity)?;
        let asset = HttpAsset {
            policy: match name.as_str() {
                "preview-local.html" | "plugin-sandbox.html" => {
                    rsi_api_http::DocumentPolicy::SandboxLocal
                }
                "preview-online.html" => rsi_api_http::DocumentPolicy::SandboxHttps,
                "index.html" => application_policy(config.trusted_inline_styles),
                _ => rsi_api_http::DocumentPolicy::default(),
            },
            kind: kind(&name).expect("validated extension"),
            bytes,
        };
        discover_renderer_files(config, &mut admitted, &mut pending, &name, &asset)?;
        files.insert(format!("/{name}"), asset);
    }
    let desktop_bridge = match receipt {
        Some(receipt) => Some(pairing::verify(receipt, &files)?),
        None if config.pairing.is_some() => parse_desktop_bridge_meta(files.get("/index.html"))?,
        None => None,
    };
    Ok(LoadedAssets {
        files,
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
    let window_start = pos.saturating_sub(128);
    let window_end = (pos + 256).min(html.len());
    let tag_window = &html[window_start..window_end];
    let tag_start = tag_window[..pos - window_start]
        .rfind('<')
        .map_or(0, |idx| idx);
    let tag_end = tag_window[pos - window_start..]
        .find('>')
        .map(|idx| pos - window_start + idx)
        .ok_or_else(|| AssetError::Invalid("unclosed rsi-desktop-bridge meta tag".into()))?;
    let tag = &tag_window[tag_start..tag_end];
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
        }
    } else {
        rsi_api_http::DocumentPolicy::Application {
            frame_paths,
            remote_images: true,
        }
    }
}
fn discover_renderer_files(
    config: &Config,
    admitted: &mut Config,
    pending: &mut std::collections::VecDeque<String>,
    name: &str,
    asset: &HttpAsset,
) -> AssetResult<()> {
    if !config.discover_renderers || name != "ui-renderers.json" {
        return Ok(());
    }
    let catalog = publication::renderer_catalog(asset)?;
    for renderer in catalog.renderers {
        for file in renderer.files {
            if !admitted.files.contains(&file.name) {
                admitted.files.push(file.name.clone());
                pending.push_back(file.name);
            }
        }
    }
    admitted
        .validate()
        .map_err(|error| AssetError::Invalid(error.to_string()))
}
fn identical(file: &mut File, expected: &[u8], stop: &CancellationToken) -> AssetResult<bool> {
    let mut buffer = [0_u8; 8192];
    for chunk in expected.chunks(buffer.len()) {
        if stop.is_cancelled() {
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
fn open_file(directory: &AssetDirectory, _: &Path, name: &str) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    Ok(File::from(openat(
        directory,
        name,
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
fn open_file(_: &AssetDirectory, path: &Path, name: &str) -> std::io::Result<File> {
    let path = path.join(name);
    if std::fs::symlink_metadata(&path)?.is_symlink() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}
