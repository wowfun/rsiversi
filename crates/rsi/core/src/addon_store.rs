//! Product-owned non-executing storage for explicitly selected native addons.
mod build_source;
mod filesystem;
pub use build_source::NativeAddonBuild;
mod source;
use filesystem::StoreDirectory;
pub(crate) use filesystem::StoreWatchStamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Maximum encoded source manifest bytes.
pub const MAXIMUM_NATIVE_ADDON_MANIFEST_BYTES: usize = 64 * 1024;
/// Maximum encoded atomic state-index bytes.
pub const MAXIMUM_NATIVE_ADDON_STATE_BYTES: usize = 1024 * 1024;
/// Maximum installed or enabled addon identities.
pub const MAXIMUM_NATIVE_ADDONS: usize = 128;
/// Maximum immutable source objects in a store.
pub const MAXIMUM_NATIVE_ADDON_OBJECTS: usize = 256;
/// Maximum aggregate immutable source-object bytes.
pub const MAXIMUM_NATIVE_ADDON_OBJECT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum Portable generation keys in one source manifest.
pub const MAXIMUM_NATIVE_ADDON_SERVICES: usize = 64;

/// Storage failure; no variant claims that a Runtime applied the desired selection.
#[derive(Debug, thiserror::Error)]
pub enum NativeAddonError {
    /// Invalid bounded source or durable metadata.
    #[error("invalid native addon input: {0}")]
    Invalid(&'static str),
    /// A configured storage bound was exceeded.
    #[error("native addon capacity exceeded: {0}")]
    Capacity(&'static str),
    /// A cooperating writer owns the store directory.
    #[error("native addon store is busy")]
    Busy,
    /// The observed source selection or public directory no longer matches.
    #[error("native addon source changed")]
    Conflict,
    /// The selected installed identity is absent.
    #[error("native addon is not installed")]
    Missing,
    /// An enabled addon must be disabled before uninstall.
    #[error("disable the native addon before uninstalling it")]
    Enabled,
    /// The installed target cannot run in this process.
    #[error("native addon target does not match this process")]
    UnsupportedTarget,
    /// An existing content-addressed object has different bytes.
    #[error("native addon object does not match its digest")]
    DigestMismatch,
    /// A filesystem operation failed.
    #[error("native addon filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
}
impl From<rustix::io::Errno> for NativeAddonError {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}
type Result<T> = std::result::Result<T, NativeAddonError>;

/// Optional tighter object admission for one dedicated store directory.
#[derive(Clone, Copy, Debug)]
pub struct NativeAddonStoreLimits {
    /// Maximum immutable source objects, at most the product ceiling.
    pub maximum_objects: usize,
    /// Maximum aggregate immutable source bytes, at most the product ceiling.
    pub maximum_object_bytes: u64,
}
impl Default for NativeAddonStoreLimits {
    fn default() -> Self {
        Self {
            maximum_objects: MAXIMUM_NATIVE_ADDON_OBJECTS,
            maximum_object_bytes: MAXIMUM_NATIVE_ADDON_OBJECT_BYTES,
        }
    }
}

/// Local addon identity admitted from a source, installed record or management command.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct NativeAddonId(String);

impl TryFrom<String> for NativeAddonId {
    type Error = NativeAddonError;
    fn try_from(id: String) -> Result<Self> {
        source::identifier(&id, 64)?;
        Ok(Self(id))
    }
}

impl NativeAddonId {
    /// Exact manifest spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Validated installed bytes and their explicit composition role.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "source::RecordWire")]
pub struct NativeAddonRecord {
    id: NativeAddonId,
    plugin: String,
    scope: crate::AddonScope,
    target: String,
    artifact_sha256: String,
    portable_services: Vec<String>,
}
impl NativeAddonRecord {
    /// Role whose frozen catalog may expose this factory.
    pub const fn scope(&self) -> crate::AddonScope {
        self.scope
    }
    /// Exact product addon identity.
    pub const fn id(&self) -> &NativeAddonId {
        &self.id
    }
    /// Expected native ABI plugin identity.
    pub fn plugin(&self) -> &str {
        &self.plugin
    }
    /// Exact OS/architecture target.
    pub fn target(&self) -> &str {
        &self.target
    }
    /// SHA-256 of the actually copied top-level artifact.
    pub fn artifact_sha256(&self) -> &str {
        &self.artifact_sha256
    }
    /// Explicit generation-private Portable keys.
    pub fn portable_services(&self) -> &[String] {
        &self.portable_services
    }
}

/// One bounded desired-state observation; it does not attest live activation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct NativeAddonSnapshot {
    /// Monotonic source-state publication revision.
    pub revision: u64,
    /// Latest installed record for each identity.
    pub installed: Vec<NativeAddonRecord>,
    /// Separately selected exact records for future builds.
    pub enabled: Vec<NativeAddonRecord>,
}

/// One installation or selection publication, independent of Runtime convergence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct NativeAddonReceipt {
    /// Source-state revision after the operation.
    pub revision: u64,
    /// Whether the index changed.
    pub changed: bool,
    /// Containing-directory sync after publication; absent for a no-op.
    pub directory_synced: Option<bool>,
    /// Record selected, installed or removed by the operation.
    pub record: Option<NativeAddonRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    format: u32,
    revision: u64,
    #[serde(deserialize_with = "source::records")]
    installed: BTreeMap<NativeAddonId, NativeAddonRecord>,
    #[serde(deserialize_with = "source::records")]
    enabled: BTreeMap<NativeAddonId, NativeAddonRecord>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            format: 2,
            revision: 0,
            installed: BTreeMap::new(),
            enabled: BTreeMap::new(),
        }
    }
}

impl State {
    fn select(&mut self, id: &NativeAddonId) -> Result<(bool, Option<NativeAddonRecord>)> {
        let record = self.installed.get(id).ok_or(NativeAddonError::Missing)?;
        if record.target != native_addon_target() {
            return Err(NativeAddonError::UnsupportedTarget);
        }
        let changed = self.enabled.get(id) != Some(record);
        if changed {
            self.enabled.insert(id.to_owned(), record.clone());
        }
        Ok((changed, Some(record.clone())))
    }
}

/// A dedicated Unix store retaining directory authority across pathname changes.
#[derive(Debug)]
pub struct NativeAddonStore {
    directory: StoreDirectory,
    limits: NativeAddonStoreLimits,
}
impl NativeAddonStore {
    /// Opens or creates a private store using the default product bounds.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        Self::with_limits(path, NativeAddonStoreLimits::default())
    }
    /// Opens with tighter finite object count and byte bounds.
    pub fn with_limits(path: impl Into<PathBuf>, limits: NativeAddonStoreLimits) -> Result<Self> {
        if limits.maximum_objects == 0
            || limits.maximum_objects > MAXIMUM_NATIVE_ADDON_OBJECTS
            || limits.maximum_object_bytes == 0
            || limits.maximum_object_bytes > MAXIMUM_NATIVE_ADDON_OBJECT_BYTES
        {
            return Err(NativeAddonError::Invalid("store limits"));
        }
        Ok(Self {
            directory: StoreDirectory::open(path.into())?,
            limits,
        })
    }
    /// Reads existing source intent without creating or repairing any filesystem state.
    /// An absent root returns None; invalid or incomplete existing stores remain errors.
    pub fn read_snapshot(path: &Path) -> Result<Option<NativeAddonSnapshot>> {
        let Some(directory) = StoreDirectory::open_existing(path.to_owned())? else {
            return Ok(None);
        };
        Self {
            directory,
            limits: NativeAddonStoreLimits::default(),
        }
        .snapshot()
        .map(Some)
    }
    /// Returns validated source intent without loading artifacts or executing builds.
    pub fn snapshot(&self) -> Result<NativeAddonSnapshot> {
        let state = self.read_state()?;
        Ok(NativeAddonSnapshot {
            revision: state.revision,
            installed: state.installed.into_values().collect(),
            enabled: state.enabled.into_values().collect(),
        })
    }
    /// Reads the enabled record for one build, validating the installation index.
    pub fn enabled_record(&self, id: &NativeAddonId) -> Result<Option<NativeAddonRecord>> {
        Ok(self.read_state()?.enabled.remove(id))
    }
    pub(crate) fn watch_stamp(&self) -> Result<StoreWatchStamp> {
        self.directory.watch_stamp()
    }
    pub(crate) fn artifact_path(&self, record: &NativeAddonRecord) -> Result<PathBuf> {
        self.directory.object_path(record.artifact_sha256())
    }
    /// Installs exactly the bytes copied from an explicit source manifest.
    /// This never enables the record, runs its build command or loads native code.
    pub fn install(&self, manifest_path: &Path) -> Result<NativeAddonReceipt> {
        let (manifest, artifact) = source::read(manifest_path)?;
        self.install_checked(manifest, artifact, || Ok(()))
    }
    fn install_checked(
        &self,
        manifest: source::Manifest,
        artifact: std::fs::File,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<NativeAddonReceipt> {
        let _lock = self.directory.lock()?;
        let mut state = self.read_state()?;
        state
            .revision
            .checked_add(1)
            .ok_or(NativeAddonError::Capacity("revision"))?;
        if !state.installed.contains_key(&manifest.id)
            && state.installed.len() >= MAXIMUM_NATIVE_ADDONS
        {
            return Err(NativeAddonError::Capacity("installed identities"));
        }
        let digest = self.directory.install_object(artifact, self.limits)?;
        let record = manifest.into_record(digest);
        check()?;
        let changed = state.installed.get(&record.id) != Some(&record);
        if changed {
            state.installed.insert(record.id.clone(), record.clone());
        }
        self.publish(state, changed, Some(record))
    }
    /// Selects the exact latest installed record for this process target.
    pub fn enable(&self, id: &NativeAddonId) -> Result<NativeAddonReceipt> {
        self.mutate(|state| state.select(id))
    }
    /// Selects this installed record only if both installation and prior selection match.
    /// A conflict preserves concurrent installs, selections and explicit disables.
    pub fn enable_exact(
        &self,
        installed: &NativeAddonRecord,
        expected_enabled: Option<&NativeAddonRecord>,
    ) -> Result<NativeAddonReceipt> {
        self.mutate(|state| {
            if state.installed.get(installed.id()) != Some(installed)
                || state.enabled.get(installed.id()) != expected_enabled
            {
                return Err(NativeAddonError::Conflict);
            }
            state.select(installed.id())
        })
    }
    /// Removes future selection while existing Runtime pins remain independent.
    pub fn disable(&self, id: &NativeAddonId) -> Result<NativeAddonReceipt> {
        self.mutate(|state| {
            let record = state.enabled.remove(id);
            Ok((record.is_some(), record))
        })
    }
    /// Removes a disabled installation record, retaining immutable source objects.
    pub fn uninstall(&self, id: &NativeAddonId) -> Result<NativeAddonReceipt> {
        self.mutate(|state| {
            if state.enabled.contains_key(id) {
                return Err(NativeAddonError::Enabled);
            }
            let record = state.installed.remove(id);
            Ok((record.is_some(), record))
        })
    }
    fn mutate(
        &self,
        change: impl FnOnce(&mut State) -> Result<(bool, Option<NativeAddonRecord>)>,
    ) -> Result<NativeAddonReceipt> {
        let _lock = self.directory.lock()?;
        let mut state = self.read_state()?;
        let (changed, record) = change(&mut state)?;
        self.publish(state, changed, record)
    }
    fn read_state(&self) -> Result<State> {
        // Only the pinned root and its owned, no-follow index are used here.
        // Check live directory bindings once before returning the selection.
        let state = match self.directory.read_index()? {
            Some(bytes) => {
                rsi_counters::observe!(Serialization, serde_json::from_slice::<State>(&bytes))
                    .map_err(|_| NativeAddonError::Invalid("store state"))?
            }
            None => State::default(),
        };
        if state.format != 2
            || state
                .enabled
                .keys()
                .any(|id| !state.installed.contains_key(id))
        {
            return Err(NativeAddonError::Invalid(
                "store state membership or format",
            ));
        }
        self.directory.check()?;
        Ok(state)
    }
    fn publish(
        &self,
        mut state: State,
        changed: bool,
        record: Option<NativeAddonRecord>,
    ) -> Result<NativeAddonReceipt> {
        if !changed {
            return Ok(NativeAddonReceipt {
                revision: state.revision,
                changed: false,
                directory_synced: None,
                record,
            });
        }
        state.revision = state
            .revision
            .checked_add(1)
            .ok_or(NativeAddonError::Capacity("revision"))?;
        let encoded = filesystem::encode_index(&state)?;
        self.directory.check()?;
        let synced = self.directory.publish_index(&encoded)?;
        Ok(NativeAddonReceipt {
            revision: state.revision,
            changed: true,
            directory_synced: Some(synced),
            record,
        })
    }
}
/// Returns the exact native target string used for enablement.
pub fn native_addon_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}
