use super::{
    MAXIMUM_NATIVE_ADDON_MANIFEST_BYTES, MAXIMUM_NATIVE_ADDON_SERVICES, MAXIMUM_NATIVE_ADDONS,
    NativeAddonError, NativeAddonRecord, Result,
};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, MapAccess, Visitor},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::File,
    io::Read as _,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordWire {
    id: String,
    plugin: String,
    scope: crate::AddonScope,
    target: String,
    artifact_sha256: String,
    portable_services: Vec<String>,
}
impl TryFrom<RecordWire> for NativeAddonRecord {
    type Error = NativeAddonError;
    fn try_from(wire: RecordWire) -> Result<Self> {
        identifier(&wire.id, 64)?;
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
    pub(super) id: String,
    plugin: String,
    scope: crate::AddonScope,
    target: String,
    pub(super) artifact: PathBuf,
    source_root: Option<PathBuf>,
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
    fn validate(mut self) -> Result<Self> {
        rsi_counters::observe!(Verification);
        if self.format != 2 {
            return Err(NativeAddonError::Invalid("manifest format"));
        }
        identifier(&self.id, 64)?;
        identifier(&self.plugin, 256)?;
        identifier(&self.target, 64)?;
        relative(&self.artifact)?;
        if let Some(root) = &self.source_root
            && (!root.is_absolute()
                || rsi_counters::observe!(Budgets, root.as_os_str().len() > 4096)
                || rsi_counters::observe!(Counting, root.components().count()) > 64
                || root.components().any(|part| part == Component::ParentDir))
        {
            return Err(NativeAddonError::Invalid("absolute source root bounds"));
        }
        self.portable_services = services(self.portable_services)?;
        validate_scope_services(self.scope, &self.portable_services)?;
        if let Some(build) = &self.build {
            if build.command.is_empty()
                || rsi_counters::observe!(Budgets, build.command.len() > 64)
                || build.command[0].is_empty()
                || build.command.iter().any(|argument| {
                    rsi_counters::observe!(Budgets, argument.len() > 4096)
                        || argument.contains('\0')
                })
                || build.command.iter().map(String::len).sum::<usize>() > 16 * 1024
                || rsi_counters::observe!(Budgets, build.watch.len() > 256)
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
    pub(super) directory: rsi_files_native_fs::Directory,
    pub(super) manifest_directory: rsi_files_native_fs::Directory,
    pub(super) root: PathBuf,
    pub(super) path: PathBuf,
}

pub(super) fn read(path: &Path) -> Result<(Manifest, File)> {
    let source = open_manifest(path)?;
    let artifact = rsi_files_native_fs::open_relative_file_no_follow(
        &source.directory,
        &source.manifest.artifact,
    )?;
    if !artifact.metadata()?.is_file() {
        return Err(NativeAddonError::Invalid("regular artifact required"));
    }
    Ok((source.manifest, artifact))
}

pub(super) fn open_manifest(path: &Path) -> Result<ManifestSource> {
    if rsi_counters::observe!(Budgets, path.as_os_str().len() > 4096)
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
    rsi_counters::observe!(Encoding);
    let text =
        std::str::from_utf8(&bytes).map_err(|_| NativeAddonError::Invalid("manifest UTF-8"))?;
    rsi_counters::observe!(Serialization);
    let manifest = toml::from_str::<Manifest>(text)
        .map_err(|_| NativeAddonError::Invalid("manifest syntax"))?
        .validate()?;
    let root = manifest
        .source_root
        .clone()
        .unwrap_or_else(|| parent.to_owned());
    let source_directory = rsi_files_native_fs::open_absolute_directory_no_follow(&root)?;
    Ok(ManifestSource {
        manifest,
        bytes,
        directory: source_directory,
        manifest_directory: directory,
        root,
        path: path.to_owned(),
    })
}

fn validate_scope_services(scope: crate::AddonScope, services: &[String]) -> Result<()> {
    rsi_counters::observe!(Verification);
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
    rsi_counters::observe!(Budgets);
    if metadata.len() > maximum as u64 {
        return Err(NativeAddonError::Capacity("encoded bytes"));
    }
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    rsi_counters::observe!(Budgets);
    if bytes.len() > maximum {
        return Err(NativeAddonError::Capacity("encoded bytes"));
    }
    Ok(bytes)
}
pub(super) fn identifier(value: &str, maximum: usize) -> Result<()> {
    if value.is_empty()
        || rsi_counters::observe!(Budgets, value.len() > maximum)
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
        || rsi_counters::observe!(Budgets, text.len() > 4096)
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
fn services(keys: Vec<String>) -> Result<Vec<String>> {
    rsi_counters::observe!(Budgets);
    if keys.len() > MAXIMUM_NATIVE_ADDON_SERVICES {
        return Err(NativeAddonError::Capacity("Portable keys"));
    }
    let mut unique = BTreeSet::new();
    let mut validation = rsi_agent_composition::AgentContributionCatalog::new([])
        .map_err(|_| NativeAddonError::Invalid("Portable keys"))?;
    for key in keys {
        validation
            .isolate_portable(key.clone())
            .map_err(|_| NativeAddonError::Invalid("Portable key"))?;
        if key.chars().any(char::is_control) || !unique.insert(key) {
            return Err(NativeAddonError::Invalid(
                "duplicate or control Portable key",
            ));
        }
    }
    Ok(unique.into_iter().collect())
}

pub(super) fn records<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, NativeAddonRecord>, D::Error> {
    struct Records;
    impl<'de> Visitor<'de> for Records {
        type Value = BTreeMap<String, NativeAddonRecord>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("bounded unique native addon records")
        }
        fn visit_map<M: MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut records = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                identifier(&key, 64).map_err(M::Error::custom)?;
                if rsi_counters::observe!(Budgets, records.len() >= MAXIMUM_NATIVE_ADDONS)
                    || records.contains_key(&key)
                {
                    return Err(M::Error::custom("duplicate or excessive addon records"));
                }
                let value: NativeAddonRecord = map.next_value()?;
                if value.id != key {
                    return Err(M::Error::custom("addon record identity mismatch"));
                }
                records.insert(key, value);
            }
            Ok(records)
        }
    }
    deserializer.deserialize_map(Records)
}
