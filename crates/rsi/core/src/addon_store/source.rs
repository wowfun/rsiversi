use super::{
    MAXIMUM_NATIVE_ADDON_MANIFEST_BYTES, MAXIMUM_NATIVE_ADDON_SERVICES, MAXIMUM_NATIVE_ADDONS,
    NativeAddonError, NativeAddonId, NativeAddonRecord, Result,
};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, MapAccess, Visitor},
};
use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io::Read as _,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordWire {
    id: NativeAddonId,
    plugin: String,
    scope: crate::AddonScope,
    target: String,
    artifact_sha256: String,
    portable_services: Vec<String>,
}
impl TryFrom<RecordWire> for NativeAddonRecord {
    type Error = NativeAddonError;
    fn try_from(wire: RecordWire) -> Result<Self> {
        identifier(&wire.plugin, 256)?;
        identifier(&wire.target, 64)?;
        if !digest(&wire.artifact_sha256) {
            return Err(NativeAddonError::Invalid("artifact digest"));
        }
        validate_scope_services(wire.scope, &wire.portable_services)?;
        Ok(Self {
            id: wire.id,
            plugin: wire.plugin,
            scope: wire.scope,
            target: wire.target,
            artifact_sha256: wire.artifact_sha256,
            portable_services: services(wire.portable_services)?,
        })
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    format: u32,
    pub(super) id: NativeAddonId,
    plugin: String,
    scope: crate::AddonScope,
    target: String,
    pub(super) artifact: PathBuf,
    pub(super) source_root: Option<PathBuf>,
    #[serde(default)]
    portable_services: Vec<String>,
    pub(super) build: Option<Build>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Build {
    pub(super) command: Vec<String>,
    #[serde(default)]
    pub(super) watch: Vec<PathBuf>,
    #[serde(default = "build_timeout")]
    pub(super) timeout_seconds: u64,
}
const fn build_timeout() -> u64 {
    120
}
impl Manifest {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        rsi_counters::observe!(Encoding);
        let text =
            std::str::from_utf8(bytes).map_err(|_| NativeAddonError::Invalid("manifest UTF-8"))?;
        rsi_counters::observe!(Serialization);
        toml::from_str::<Manifest>(text)
            .map_err(|_| NativeAddonError::Invalid("manifest syntax"))?
            .validate()
    }

    fn validate(mut self) -> Result<Self> {
        if self.format != 2 {
            return Err(NativeAddonError::Invalid("manifest format"));
        }
        identifier(&self.plugin, 256)?;
        identifier(&self.target, 64)?;
        relative(&self.artifact)?;
        if let Some(root) = &self.source_root
            && (!root.is_absolute()
                || root.as_os_str().len() > 4096
                || rsi_counters::observe!(Counting, root.components().count()) > 64
                || root.components().any(|part| part == Component::ParentDir))
        {
            return Err(NativeAddonError::Invalid("absolute source root bounds"));
        }
        self.portable_services = services(self.portable_services)?;
        validate_scope_services(self.scope, &self.portable_services)?;
        if let Some(build) = &self.build {
            if build.command.is_empty()
                || build.command.len() > 64
                || build.command[0].is_empty()
                || build
                    .command
                    .iter()
                    .any(|argument| argument.len() > 4096 || argument.contains('\0'))
                || build.command.iter().map(String::len).sum::<usize>() > 16 * 1024
                || build.watch.len() > 256
                || !(1..=600).contains(&build.timeout_seconds)
            {
                return Err(NativeAddonError::Invalid("build bounds"));
            }
            for path in &build.watch {
                relative(path)?;
            }
        }
        Ok(self)
    }
    pub(super) fn into_record(self, artifact_sha256: String) -> NativeAddonRecord {
        NativeAddonRecord {
            id: self.id,
            plugin: self.plugin,
            scope: self.scope,
            target: self.target,
            artifact_sha256,
            portable_services: self.portable_services,
        }
    }
}

pub(super) struct ManifestSource {
    pub(super) manifest: Manifest,
    pub(super) bytes: Vec<u8>,
    pub(super) source_directory: Option<rsi_files_native_fs::Directory>,
    pub(super) manifest_directory: rsi_files_native_fs::Directory,
    pub(super) path: PathBuf,
}

impl ManifestSource {
    pub(super) fn directory(&self) -> &rsi_files_native_fs::Directory {
        self.source_directory
            .as_ref()
            .unwrap_or(&self.manifest_directory)
    }
}

pub(super) fn read(path: &Path) -> Result<(Manifest, File)> {
    let source = open_manifest(path)?;
    let artifact = rsi_files_native_fs::open_relative_file_no_follow(
        source.directory(),
        &source.manifest.artifact,
    )?;
    if !artifact.metadata()?.is_file() {
        return Err(NativeAddonError::Invalid("regular artifact required"));
    }
    Ok((source.manifest, artifact))
}

pub(super) fn open_manifest(path: &Path) -> Result<ManifestSource> {
    if path.as_os_str().len() > 4096
        || rsi_counters::observe!(Counting, path.components().count()) > 64
    {
        return Err(NativeAddonError::Invalid("manifest path bounds"));
    }
    let parent = path
        .parent()
        .ok_or(NativeAddonError::Invalid("manifest path"))?;
    let name = path
        .file_name()
        .ok_or(NativeAddonError::Invalid("manifest path"))?;
    let directory = rsi_files_native_fs::open_absolute_directory_no_follow(parent)?;
    let file = rsi_files_native_fs::open_relative_file_no_follow(&directory, Path::new(name))?;
    let bytes = bounded_read(file, MAXIMUM_NATIVE_ADDON_MANIFEST_BYTES)?;
    let manifest = Manifest::parse(&bytes)?;
    let source_directory = manifest
        .source_root
        .as_deref()
        .map(rsi_files_native_fs::open_absolute_directory_no_follow)
        .transpose()?;
    Ok(ManifestSource {
        manifest,
        bytes,
        source_directory,
        manifest_directory: directory,
        path: path.to_owned(),
    })
}

fn validate_scope_services(scope: crate::AddonScope, services: &[String]) -> Result<()> {
    if scope != crate::AddonScope::Agent && !services.is_empty() {
        return Err(NativeAddonError::Invalid(
            "Portable isolation requires Agent scope",
        ));
    }
    Ok(())
}

pub(super) fn bounded_read(file: File, maximum: usize) -> Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(NativeAddonError::Invalid("regular file required"));
    }
    read_bytes(file, metadata.len(), maximum)
}

pub(super) fn read_bytes(file: File, length: u64, maximum: usize) -> Result<Vec<u8>> {
    let length = usize::try_from(length)
        .ok()
        .filter(|&size| size <= maximum)
        .ok_or(NativeAddonError::Capacity("encoded bytes"))?;
    let mut bytes = Vec::with_capacity(length);
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(NativeAddonError::Capacity("encoded bytes"));
    }
    Ok(bytes)
}
pub(super) fn identifier(value: &str, maximum: usize) -> Result<()> {
    if value.is_empty()
        || value.len() > maximum
        || !value.as_bytes()[0].is_ascii_alphanumeric()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(NativeAddonError::Invalid("identifier"));
    }
    Ok(())
}
pub(super) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}
pub(super) fn relative(path: &Path) -> Result<()> {
    let Some(text) = path.to_str() else {
        return Err(NativeAddonError::Invalid("relative path encoding"));
    };
    if text.is_empty()
        || text.len() > 4096
        || text.contains('\0')
        || rsi_counters::observe!(Counting, path.components().count()) > 32
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(NativeAddonError::Invalid(
            "normalized relative path required",
        ));
    }
    Ok(())
}
fn services(mut keys: Vec<String>) -> Result<Vec<String>> {
    if keys.len() > MAXIMUM_NATIVE_ADDON_SERVICES {
        return Err(NativeAddonError::Capacity("Portable keys"));
    }
    keys.sort_unstable();
    let mut previous = None;
    for key in &keys {
        rsi_agent_composition::AgentContributionCatalog::validate_portable_key(key)
            .map_err(|_| NativeAddonError::Invalid("Portable key"))?;
        if key.chars().any(char::is_control) || previous == Some(key) {
            return Err(NativeAddonError::Invalid(
                "duplicate or control Portable key",
            ));
        }
        previous = Some(key);
    }
    Ok(keys)
}

pub(super) fn records<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<NativeAddonId, NativeAddonRecord>, D::Error> {
    struct Records;
    impl<'de> Visitor<'de> for Records {
        type Value = BTreeMap<NativeAddonId, NativeAddonRecord>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("bounded unique native addon records")
        }
        fn visit_map<M: MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut records = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                if records.len() >= MAXIMUM_NATIVE_ADDONS {
                    return Err(M::Error::custom("excessive addon records"));
                }
                let value: NativeAddonRecord = map.next_value()?;
                if value.id.as_str() != key {
                    return Err(M::Error::custom("addon record identity mismatch"));
                }
                // The matching record already admitted the same identifier.
                if records.insert(NativeAddonId(key), value).is_some() {
                    return Err(M::Error::custom("duplicate addon record"));
                }
            }
            Ok(records)
        }
    }
    deserializer.deserialize_map(Records)
}
