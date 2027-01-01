use crate::{Interface, Result, invalid};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Exact dependency edge, with no version-range solver.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// Selected package identity.
    pub name: String,
    /// Exact manifest digest.
    pub digest: String,
}
/// One declared file; arbitrary source trees are never copied.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileRecord {
    /// Portable relative path.
    pub path: String,
    /// Exact source file length.
    pub bytes: u64,
    /// SHA-256 of the complete source file.
    pub digest: String,
    /// Whether the published file may be executed.
    pub executable: bool,
}
/// Supported named exports, resolved only after package admission.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    /// Directory of declared Web document, Worker and WASM files.
    WebAssets,
    /// Native launcher or helper executable.
    Executable,
    /// Existing Application Profile language.
    ApplicationProfile,
    /// Existing Service Profile language.
    ServiceProfile,
    /// Native ABI addon.
    NativeAddon,
    /// Immutable, verified process dependency tree expanded during admission.
    PayloadTree,
    /// Descriptor for an ordinary process extension.
    ProcessExtension,
    /// Descriptor for a short-lived package importer.
    PackageImporter,
}
/// A named path and role; it grants no activation authority.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    /// Export role.
    pub kind: ExportKind,
    /// File or assets directory relative to the package.
    pub path: String,
    /// Payload-only SHA-256 of its exact container prefix and encoded index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_digest: Option<String>,
}
/// Provenance remains distinct from integrity.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Provenance {
    /// Explicitly admitted user-owned local source.
    Local,
    /// Metadata authenticated under an operator-pinned repository key.
    Signed {
        /// Repository authority.
        repository: String,
        /// Verified publication sequence.
        sequence: u64,
        /// Signed payload digest.
        payload: String,
    },
}
/// Compiled capability edition declared by a `core` package manifest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreEdition {
    /// Default slim build edition.
    Core,
    /// Full build edition linking built-in enhancements.
    Full,
}

impl CoreEdition {
    /// Stable lowercase wire/manifest identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Full => "full",
        }
    }
}

fn deserialize_present_non_null<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Bounded immutable package manifest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Format revision.
    pub format: u32,
    /// Stable package name.
    pub name: String,
    /// Human-readable release version.
    pub version: String,
    /// OS-architecture or `portable`.
    pub target: String,
    /// Optional compiled edition metadata (valid only when `name == "core"`; explicit JSON `null` is rejected).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_non_null"
    )]
    pub edition: Option<CoreEdition>,
    /// Optional sorted unique compiled enhancement capabilities (requires `edition`; explicit JSON `null` is rejected).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_non_null"
    )]
    pub capabilities: Option<Vec<String>>,
    /// Exact dependencies.
    pub dependencies: Vec<Dependency>,
    /// Declared files.
    pub files: Vec<FileRecord>,
    /// Named exports.
    pub exports: BTreeMap<String, Export>,
    /// Required wire interfaces.
    pub requires: Vec<Interface>,
}
impl Manifest {
    /// Bounds bytes before parsing, then validates all cross-field rules.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        if bytes.len() > crate::MAX_DOCUMENT {
            return Err(invalid("manifest exceeds 1 MiB"));
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|error| {
            if serde_json::from_slice::<Format>(bytes).is_ok_and(|format| format.format != 2) {
                invalid("unsupported package manifest format; expected 2")
            } else {
                invalid(error.to_string())
            }
        })?;
        if manifest.format != 2 {
            return Err(invalid("unsupported package manifest format; expected 2"));
        }
        manifest.validate()?;
        Ok(manifest)
    }
    /// Validates typed input as strictly as decoded metadata.
    pub fn validate(&self) -> Result<()> {
        crate::identifier(&self.name)?;
        if self.format != 2
            || self.version.is_empty()
            || self.version.len() > 128
            || !self.version.bytes().all(|b| b.is_ascii_graphic())
            || !matches!(
                self.target.as_str(),
                "portable"
                    | "windows-x86_64"
                    | "windows-aarch64"
                    | "linux-x86_64"
                    | "linux-aarch64"
                    | "macos-x86_64"
                    | "macos-aarch64"
            )
            || self.files.is_empty()
            || self.files.len() > crate::MAX_FILES
            || self.dependencies.len() > 128
            || self.exports.len() > 128
            || self.requires.len() > 128
        {
            return Err(invalid("manifest bounds, format or target"));
        }
        let mut paths = BTreeSet::new();
        let mut total = 0_u64;
        for file in &self.files {
            relative(&file.path)?;
            crate::hash(&file.digest)?;
            if file.bytes > crate::MAX_FILE_BYTES || !paths.insert(file.path.to_ascii_lowercase()) {
                return Err(invalid("duplicate file or file size"));
            }
            total = total
                .checked_add(file.bytes)
                .ok_or_else(|| invalid("package size overflow"))?;
        }
        if total > crate::MAX_STORE_BYTES {
            return Err(invalid("package exceeds store capacity"));
        }
        for path in &paths {
            for (end, _) in path.match_indices('/') {
                if paths.contains(&path[..end]) {
                    return Err(invalid("file is also a directory"));
                }
            }
        }
        self.validate_exports()?;
        self.validate_edition()?;
        let mut names = BTreeSet::new();
        for dependency in &self.dependencies {
            crate::identifier(&dependency.name)?;
            crate::hash(&dependency.digest)?;
            if dependency.name == self.name || !names.insert(&dependency.name) {
                return Err(invalid("self or duplicate dependency"));
            }
        }
        let mut interfaces = BTreeSet::new();
        for required in &self.requires {
            required.validate().map_err(|e| invalid(e.to_string()))?;
            if required.version == 0 || !interfaces.insert(&required.name) {
                return Err(invalid("invalid or duplicate interface"));
            }
        }
        Ok(())
    }

    fn validate_edition(&self) -> Result<()> {
        if self.edition.is_none() && self.capabilities.is_none() {
            return Ok(());
        }
        if self.name != "core" {
            return Err(invalid(
                "edition and capabilities are only valid for core packages",
            ));
        }
        let Some(edition) = self.edition else {
            return Err(invalid("capabilities require an edition declaration"));
        };
        let Some(capabilities) = &self.capabilities else {
            return match edition {
                CoreEdition::Core => Ok(()),
                CoreEdition::Full => Err(invalid("full core edition requires capabilities")),
            };
        };
        if capabilities.len() > 32 {
            return Err(invalid("core capabilities exceed maximum count"));
        }
        let mut previous: Option<&str> = None;
        for capability in capabilities {
            crate::identifier(capability)?;
            if previous.is_some_and(|prev| prev >= capability.as_str()) {
                return Err(invalid(
                    "core capabilities must be strictly sorted and unique",
                ));
            }
            if edition == CoreEdition::Core
                && !matches!(
                    capability.as_str(),
                    "auto-review" | "program" | "session-search"
                )
            {
                return Err(invalid("unsupported capability for core edition"));
            }
            previous = Some(capability.as_str());
        }
        if edition == CoreEdition::Full && capabilities.is_empty() {
            return Err(invalid("full edition must declare compiled enhancements"));
        }
        Ok(())
    }

    fn validate_exports(&self) -> Result<()> {
        let mut payload_paths = BTreeSet::new();
        for (name, export) in &self.exports {
            match (export.kind, &export.index_digest) {
                (ExportKind::PayloadTree, Some(digest)) => {
                    crate::hash(digest)?;
                    if !payload_paths.insert(&export.path) {
                        return Err(invalid("duplicate payload tree export"));
                    }
                }
                (ExportKind::PayloadTree, None) => {
                    return Err(invalid("payload export requires an index digest"));
                }
                (_, Some(_)) => return Err(invalid("index digest is only valid for a payload")),
                (_, None) => {}
            }
            crate::identifier(name)?;
            relative(&export.path)?;
            let valid = if export.kind == ExportKind::WebAssets {
                self.files
                    .iter()
                    .any(|file| in_directory(&file.path, &export.path))
            } else {
                self.files.iter().any(|file| {
                    file.path == export.path
                        && (export.kind != ExportKind::Executable || file.executable)
                })
            };
            if !valid {
                return Err(invalid("export has no declared content"));
            }
        }
        for export in self
            .exports
            .values()
            .filter(|export| export.kind != ExportKind::PayloadTree)
        {
            if payload_paths.iter().any(|path| {
                *path == &export.path
                    || export.kind == ExportKind::WebAssets && in_directory(path, &export.path)
            }) {
                return Err(invalid(
                    "payload transport cannot also be an installed file export",
                ));
            }
        }
        Ok(())
    }
    /// Rejects missing and mismatched required interfaces; unrelated exports are ignored.
    pub fn admit_interfaces(&self, offered: &[Interface]) -> Result<()> {
        for required in &self.requires {
            if !offered.contains(required) {
                return Err(crate::Error::MissingInterface {
                    name: required.name.clone(),
                    version: required.version,
                });
            }
        }
        Ok(())
    }
}
fn in_directory(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|tail| tail.starts_with('/'))
}

pub(crate) fn relative(path: &str) -> Result<()> {
    relative_components(path, false)
}
pub(crate) fn relative_payload(path: &str) -> Result<()> {
    relative_components(path, true)
}
fn relative_components(path: &str, hidden: bool) -> Result<()> {
    if path.is_empty() || path.len() > 1024 || !path.is_ascii() {
        return Err(invalid("invalid portable path"));
    }
    let max_depth = if hidden { 32 } else { 128 };
    for (depth, part) in path.split('/').enumerate() {
        if depth == max_depth {
            return Err(invalid("portable path depth"));
        }
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.len() > 200
            || part.ends_with('.')
            || part.ends_with(' ')
            || (!hidden && part.starts_with('.'))
            || part.bytes().any(|b| b < 32 || b"\\:*?\"<>|".contains(&b))
        {
            return Err(invalid("escaping or ambiguous path"));
        }
        let stem = part
            .split_once('.')
            .map_or(part, |(name, _)| name)
            .trim_end_matches(' ');
        let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
            .iter()
            .any(|name| stem.eq_ignore_ascii_case(name));
        let serial = stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9')
            && (stem[..3].eq_ignore_ascii_case("COM") || stem[..3].eq_ignore_ascii_case("LPT"));
        if reserved || serial {
            return Err(invalid("reserved device path"));
        }
    }
    Ok(())
}
