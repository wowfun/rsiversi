use crate::{ModelSchema, PRESENTATION_ABI, ProtocolError, Result, bounded, name_valid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

/// Document mount location, independent of business target identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RendererSurface {
    /// Application root.
    Root,
    /// Independently bound pane.
    Pane,
    /// Auxiliary side panel.
    Sidebar,
    /// Transient detail or form.
    Dialog,
}
/// One digest-pinned file in a renderer's complete import graph.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RendererFile {
    /// Flat bundle filename, resolved within an acquired generation.
    pub name: String,
    /// Lowercase SHA-256 of the exact bytes.
    pub sha256: String,
}
/// Executable admission metadata, separate from model data.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RendererManifest {
    /// Nominal renderer selected by a model.
    pub id: String,
    /// Mount/update/dispose ABI version.
    pub abi: u16,
    /// Flat JavaScript entry exporting mount.
    pub entry: String,
    /// Complete files, including lazy imports, CSS and WASM.
    pub files: Vec<RendererFile>,
    /// Exact supported model schemas.
    pub schemas: Vec<ModelSchema>,
    /// Requested bound-host capabilities.
    pub capabilities: Vec<String>,
    /// Supported document locations.
    pub surfaces: Vec<RendererSurface>,
}
/// Renderer metadata stored as `ui-renderers.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RendererCatalog {
    /// Explicit catalog format, currently one.
    pub format: u16,
    /// At most 32 independently named renderers.
    pub renderers: Vec<RendererManifest>,
}
impl RendererCatalog {
    /// Validates metadata; the asset owner separately checks referenced bytes.
    pub fn validate(&self) -> Result<()> {
        let invalid = || ProtocolError("invalid renderer catalog".into());
        if self.format != 1 || self.renderers.is_empty() || self.renderers.len() > 32 {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        for renderer in &self.renderers {
            if !name_valid(&renderer.id)
                || !ids.insert(&renderer.id)
                || renderer.abi != PRESENTATION_ABI
                || renderer.files.is_empty()
                || renderer.files.len() > 128
                || renderer.schemas.is_empty()
                || renderer.schemas.len() > 32
                || renderer.surfaces.is_empty()
                || renderer.surfaces.len() > 4
                || renderer.capabilities.len() > 8
            {
                return Err(invalid());
            }
            let mut names = BTreeSet::new();
            for file in &renderer.files {
                if !asset_name_valid(&file.name)
                    || !names.insert(&file.name)
                    || !digest_valid(&file.sha256)
                {
                    return Err(invalid());
                }
            }
            if std::path::Path::new(&renderer.entry)
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                != Some("js")
                || !names.contains(&renderer.entry)
            {
                return Err(invalid());
            }
            let mut schemas = BTreeSet::new();
            for schema in &renderer.schemas {
                if !name_valid(&schema.name)
                    || schema.version == 0
                    || !schemas.insert((&schema.name, schema.version))
                {
                    return Err(invalid());
                }
            }
            let mut capabilities = BTreeSet::new();
            for capability in &renderer.capabilities {
                if !matches!(
                    capability.as_str(),
                    "invoke" | "source" | "clipboard" | "focus"
                ) || !capabilities.insert(capability)
                {
                    return Err(invalid());
                }
            }
            for (index, surface) in renderer.surfaces.iter().enumerate() {
                if renderer.surfaces[..index].contains(surface) {
                    return Err(invalid());
                }
            }
        }
        bounded(self, crate::MAXIMUM_VIEW_BYTES)
    }
}
/// Checks a flat same-generation asset filename.
pub fn asset_name_valid(value: &str) -> bool {
    name_valid(value) && !value.starts_with('.')
}
/// Checks a canonical SHA-256 text identity.
pub fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Maximum encoded `WebBootManifest` size on the wire.
pub const MAXIMUM_BOOT_MANIFEST_BYTES: usize = 256 * 1024;
/// Maximum enabled `web_module` entries in a `WebBootManifest`.
pub const MAXIMUM_BOOT_MODULES: usize = 512;
/// Maximum stylesheets declared by a single `web_module` entry.
pub const MAXIMUM_BOOT_MODULE_STYLES: usize = 64;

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

/// Serialized boot entry inside `<script id="rsi-web-boot" type="application/json">` and live module offers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebBootModuleEntry {
    /// Package / module identifier.
    pub id: String,
    /// Declared client module ABI.
    pub abi: WebModuleAbi,
    /// Immutable module-digest-addressed entry script URL under `/document/modules/<module_digest>/...`.
    pub entry_url: String,
    /// Exact SHA-256 of the entry script bytes.
    pub entry_sha256: String,
    /// Exact SHA-256 of the module's ABI, ordered asset paths, file contents, and canonical `config`.
    pub module_digest: String,
    /// Immutable module-digest-addressed stylesheet URLs under `/document/modules/<module_digest>/...`.
    #[serde(default)]
    pub style_urls: Vec<String>,
    /// Optional JSON module configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
}

/// Non-executing JSON boot manifest embedded in `/document/` HTML and delivered over `observe-modules/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebBootManifest {
    /// Exact generation SHA-256 revision.
    pub revision: String,
    /// Exact SHA-256 of `trusted_inline_styles` and core workbench files.
    pub core_sha256: String,
    /// Always `false` in freshly served HTML; transition reload hints travel via `ModuleGraphOffer`.
    pub reload_required: bool,
    /// Active root document inline-style policy.
    pub trusted_inline_styles: bool,
    /// Required Desktop native bridge descriptor (`rsi.desktop.bridge`).
    pub desktop_bridge: rsi_api_protocol::ProtocolDescriptor,
    /// Ordered enabled `web_module` entries.
    pub modules: Vec<Arc<WebBootModuleEntry>>,
}

impl WebBootManifest {
    /// Validates closed module-graph metadata before client execution or wire publication.
    pub fn validate(&self) -> Result<()> {
        self.write_json(&mut std::io::sink())
    }

    /// Writes the validated compact manifest, stopping at the wire byte limit.
    pub fn write_json(&self, writer: &mut impl std::io::Write) -> Result<()> {
        let invalid = || ProtocolError("invalid Web boot manifest".into());
        if !digest_valid(&self.revision)
            || !digest_valid(&self.core_sha256)
            || !name_valid(&self.desktop_bridge.name)
            || self.desktop_bridge.version == 0
            || self.modules.len() > MAXIMUM_BOOT_MODULES
        {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        for module in &self.modules {
            let prefix = format!("/document/modules/{}/{}/", module.module_digest, module.id);
            if !name_valid(&module.id)
                || !ids.insert(&module.id)
                || !digest_valid(&module.entry_sha256)
                || !digest_valid(&module.module_digest)
                || !module.entry_url.starts_with(&prefix)
                || module.entry_url.len() <= prefix.len()
                || module.style_urls.len() > MAXIMUM_BOOT_MODULE_STYLES
                || module
                    .style_urls
                    .iter()
                    .any(|url| !url.starts_with(&prefix) || url.len() <= prefix.len())
            {
                return Err(invalid());
            }
        }
        crate::view::write_bounded(self, MAXIMUM_BOOT_MANIFEST_BYTES, writer).map(drop)
    }
}
