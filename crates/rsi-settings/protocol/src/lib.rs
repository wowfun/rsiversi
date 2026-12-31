//! Runtime-independent user Settings contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

mod description;
pub use description::{
    MAXIMUM_SETTINGS_METADATA_BYTES, MAXIMUM_SETTINGS_PAGE, SettingsApply, SettingsDescription,
    SettingsMetadata, SettingsPage, validate_settings_page,
};

/// Maximum namespace identifier bytes.
pub const MAXIMUM_SETTINGS_NAMESPACE_BYTES: usize = 256;
/// Maximum encoded bytes in one raw namespace section.
pub const MAXIMUM_SETTINGS_SECTION_BYTES: usize = 4 * 1024 * 1024;

/// Immutable JSON admitted under the per-section byte limit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct SettingsSection(Arc<Admitted>);

#[derive(Clone, Debug, Eq, Serialize)]
#[serde(transparent)]
struct Admitted {
    value: Value,
    #[serde(skip)]
    maximum_bytes: usize,
}

impl PartialEq for Admitted {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl SettingsSection {
    /// Takes the JSON value, copying only if other readers still hold it.
    #[must_use]
    pub fn into_value(self) -> Value {
        Arc::unwrap_or_clone(self.0).value
    }

    /// Overlays the composition base and user section, admitting only the final result.
    /// Objects merge recursively. Other JSON values replace the inherited value.
    pub fn overlay(&self, base: Option<&Self>, user: Option<&Self>) -> Result<Self> {
        let mut inherited = self;
        let mut layers = [None; 3];
        let mut maximum_bytes = self.0.maximum_bytes;
        for (i, layer) in [base, user].into_iter().enumerate() {
            let Some(layer) = layer else { continue };
            if !layer.is_object() || inherited.as_object().is_none_or(serde_json::Map::is_empty) {
                inherited = layer;
                layers = [None; 3];
                maximum_bytes = layer.0.maximum_bytes;
            } else if !layer.as_object().is_some_and(serde_json::Map::is_empty) {
                layers[i + 1] = Some(&**layer);
                // Each new separator costs less than the brace pair removed in a union.
                maximum_bytes += layer.0.maximum_bytes;
            }
        }
        if layers[1].is_none() && layers[2].is_none() {
            return Ok(inherited.clone());
        }
        layers[0] = Some(&**inherited);
        let value = merge(layers);
        if rsi_counters::observe!(Budgets, maximum_bytes > MAXIMUM_SETTINGS_SECTION_BYTES) {
            return Self::try_from(value);
        }
        Ok(Self(Arc::new(Admitted {
            value,
            maximum_bytes,
        })))
    }
}

impl TryFrom<Value> for SettingsSection {
    type Error = SettingsError;

    fn try_from(value: Value) -> Result<Self> {
        let maximum_bytes = validate_section(&value)?;
        Ok(Self(Arc::new(Admitted {
            value,
            maximum_bytes,
        })))
    }
}

impl std::ops::Deref for SettingsSection {
    type Target = Value;

    fn deref(&self) -> &Value {
        &self.0.value
    }
}

fn merge(values: [Option<&Value>; 3]) -> Value {
    let mut present = values.into_iter().rev().flatten();
    let top = present.next().expect("a key comes from at least one layer");
    if !top.is_object() || !present.next().is_some_and(Value::is_object) {
        return top.clone();
    }

    // The two highest values are objects. A third contributes only if it too is an object.
    let mut maps = values.map(|value| value.and_then(Value::as_object));
    let mut result =
        serde_json::Map::with_capacity(maps.iter().flatten().map(|m| m.len()).max().unwrap());
    // Take each layer before reading its keys so we only look up the same key in later layers.
    for i in 0..maps.len() {
        let Some(map) = maps[i].take() else { continue };
        for (key, value) in map {
            if i == 0 || !result.contains_key(key) {
                let mut fields = maps.map(|m| m?.get(key));
                fields[i] = Some(value);
                result.insert(key.clone(), merge(fields));
            }
        }
    }
    Value::Object(result)
}

/// Complete raw user document indexed by namespace.
pub type SettingsDocument = BTreeMap<String, SettingsSection>;

/// Closed Settings failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum SettingsError {
    /// The provider or platform cannot supply a required capability before admission.
    #[error("settings capability unsupported: {0}")]
    Unsupported(String),
    /// API connection failure retained by a remote Settings projection.
    #[error(transparent)]
    Api(rsi_api_protocol::ApiError),
    /// No active owner has registered the requested namespace.
    #[error("settings namespace `{0}` has no active registration")]
    UnknownNamespace(String),
    /// A caller supplied malformed or out-of-bounds data.
    #[error("invalid settings input: {0}")]
    InvalidInput(String),
    /// A namespace is already registered by another active owner.
    #[error("settings namespace `{0}` is already registered")]
    DuplicateNamespace(String),
    /// A scope no longer belongs to the active registration.
    #[error("settings namespace `{0}` registration is stale")]
    StaleRegistration(String),
    /// A write used an obsolete namespace revision.
    #[error("settings conflict: expected revision {expected}, actual revision {actual}")]
    Conflict {
        /// Revision supplied by the writer.
        expected: u64,
        /// Current committed namespace revision.
        actual: u64,
    },
    /// The provider observed a raw section changed outside this service view.
    #[error("settings document changed concurrently")]
    ConcurrentDocumentChange,
    /// The configured provider is read-only.
    #[error("settings provider is read-only")]
    ReadOnly,
    /// Durable state is malformed.
    #[error("settings document is corrupt: {0}")]
    Corrupt(String),
    /// Provider I/O failed.
    #[error("settings I/O failed: {0}")]
    Io(String),
    /// Publication may have occurred; the original operation must not be replayed implicitly.
    #[error("settings publication outcome unknown: {0}")]
    OutcomeUnknown(String),
    /// This namespace needs an explicit asynchronous read before further use.
    #[error("settings namespace `{0}` requires recovery; refresh settings")]
    RecoveryRequired(String),
}

/// Settings result.
pub type Result<T> = std::result::Result<T, SettingsError>;

/// Raw-document persistence seam supplied by one provider plugin.
#[async_trait]
pub trait SettingsProvider: fmt::Debug + Send + Sync + 'static {
    /// Whether this provider accepts writes.
    fn writable(&self) -> bool;
    /// Narrows a local provider handle to native file preparation, when supported.
    fn file(self: Arc<Self>) -> Option<Arc<dyn SettingsFile>> {
        None
    }
    /// Transfers the provider's validated activation document once, or loads current state.
    async fn initial_document(&self) -> Result<SettingsDocument> {
        self.load().await
    }
    /// Loads and validates the complete current document, retiring any unused activation value.
    async fn load(&self) -> Result<SettingsDocument>;
    /// Atomically compares and replaces one raw namespace section.
    /// Success acknowledges the exact replacement, including removal.
    /// A failure after publication may begin must return `OutcomeUnknown`.
    /// A subsequent load must follow any still-running mutation worker.
    async fn compare_and_set(
        &self,
        namespace: &str,
        expected: Option<SettingsSection>,
        replacement: Option<SettingsSection>,
    ) -> Result<()>;
}

/// Nominal Local contract for [`SettingsProvider`].
#[derive(Debug)]
pub struct SettingsProviderContract;

impl LocalContract for SettingsProviderContract {
    const KEY: &'static str = "rsi.settings.provider";
    type Service = dyn SettingsProvider;
}

/// Optional Host-only access to the provider's own editable file.
pub trait SettingsFile: fmt::Debug + Send + Sync + 'static {
    /// Prepares the document on a blocking worker and returns its local path.
    fn prepare_document(&self) -> Result<&std::path::Path>;
}

/// Pure validation function owned by a namespace consumer.
pub trait SettingsValidator: fmt::Debug + Send + Sync + 'static {
    /// Validates one fully resolved namespace value.
    fn validate(&self, value: &Value) -> Result<()>;
}

/// Function adapter for [`SettingsValidator`].
pub struct ValidateWith<F>(pub F);

impl<F> fmt::Debug for ValidateWith<F> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ValidateWith(..)")
    }
}

impl<F> SettingsValidator for ValidateWith<F>
where
    F: Fn(&Value) -> Result<()> + Send + Sync + 'static,
{
    fn validate(&self, value: &Value) -> Result<()> {
        (self.0)(value)
    }
}

/// Immutable namespace registration declaration.
#[derive(Clone, Debug)]
pub struct SettingsSpec {
    /// Exact namespace identity.
    pub namespace: String,
    /// Schema-owned defaults.
    pub defaults: Value,
    /// Composition-owned base value.
    pub base: Value,
    /// Bounded schema and presentation declaration from this namespace's owner.
    pub metadata: SettingsMetadata,
    /// Pure validator for the fully merged value.
    pub validator: Arc<dyn SettingsValidator>,
}

/// Opaque identity of one namespace registration, distinct across service restarts.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize)]
#[serde(transparent)]
pub struct SettingsScopeId(Arc<str>);

impl SettingsScopeId {
    /// Validates an external registration identity.
    pub fn parse(value: impl AsRef<str>) -> Result<Self> {
        let value = value.as_ref();
        rsi_counters::observe!(Verification);
        if value.len() != 32
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(SettingsError::InvalidInput(
                "settings scope identity must be 32 lowercase hex digits".into(),
            ));
        }
        Ok(Self(Arc::from(value)))
    }
    /// Borrows the exact opaque identity.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for SettingsScopeId {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Complete optimistic write version for an explicit namespace projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsVersion {
    /// Exact namespace registration whose value the caller observed.
    pub scope_id: SettingsScopeId,
    /// Revision within that registration.
    pub revision: u64,
}

/// Current resolved namespace value and CAS revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsSnapshot {
    /// Exact namespace registration that produced this snapshot.
    pub scope_id: SettingsScopeId,
    /// Monotonic revision of this namespace's raw user section.
    pub revision: u64,
    /// Frozen resolved value.
    pub value: SettingsSection,
}

impl SettingsSnapshot {
    /// Captures both identity and revision for a subsequent remote write.
    pub fn version(&self) -> SettingsVersion {
        SettingsVersion {
            scope_id: self.scope_id.clone(),
            revision: self.revision,
        }
    }
}

/// Current and subsequent snapshots for one registration, up to its retirement.
pub type SettingsObservation = futures_util::stream::BoxStream<'static, Result<SettingsSnapshot>>;

/// Asynchronous client access to registered namespaces without registration authority.
#[async_trait]
pub trait SettingsAccess: fmt::Debug + Send + Sync + 'static {
    /// Lists active names after an exclusive lexical cursor, within the protocol page bound.
    async fn list(&self, after: Option<&str>, limit: usize) -> Result<SettingsPage>;
    /// Describes one active registration without exposing raw provider sections.
    async fn describe(&self, namespace: &str) -> Result<SettingsDescription>;
    /// Reads one currently registered namespace projection.
    async fn read(&self, namespace: &str) -> Result<SettingsSnapshot>;
    /// Observes the current snapshot and subsequent changes to this registration.
    async fn observe(&self, namespace: &str) -> Result<SettingsObservation>;
    /// Replaces that namespace under registration and revision CAS.
    async fn replace(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        value: Value,
    ) -> Result<SettingsSnapshot>;
    /// Assigns fields in the section or in a named parent object in the raw user section under the same registration and revision CAS.
    async fn set_fields(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        parent: Option<&str>,
        fields: serde_json::Map<String, Value>,
    ) -> Result<SettingsSnapshot>;
    /// Removes a nonempty list of literal top-level user overrides under a single revision.
    async fn reset_fields(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        fields: Vec<String>,
    ) -> Result<SettingsSnapshot>;
    /// Clears that namespace under registration and revision CAS.
    async fn clear(&self, namespace: &str, expected: &SettingsVersion) -> Result<SettingsSnapshot>;
}

/// Nominal Local contract for asynchronous Settings projections.
#[derive(Debug)]
pub struct SettingsAccessContract;
impl LocalContract for SettingsAccessContract {
    const KEY: &'static str = "rsi.settings.access";
    type Service = dyn SettingsAccess;
}

/// One active namespace scope.
#[async_trait]
pub trait SettingsScope: fmt::Debug + Send + Sync + 'static {
    /// Returns the current resolved value.
    fn get(&self) -> Result<SettingsSnapshot>;
    /// Observes transitions of one declared top-level flag. Missing flags are disabled.
    /// Release all borrowed values before calling the registry or waiting.
    fn watch_flag(&self, field: &'static str) -> Result<tokio::sync::watch::Receiver<bool>>;
    /// Returns a snapshot, waiting while its revision matches the supplied one.
    async fn wait_for_change(&self, after: Option<u64>) -> Result<SettingsSnapshot>;
    /// Reads this owner's stored field, or the stored section when no field is requested.
    /// The version and value come from the same committed namespace revision.
    async fn user_value(&self, field: Option<&str>) -> Result<(SettingsVersion, Option<Value>)>;
    /// Replaces the raw user section under revision CAS.
    async fn replace(&self, expected_revision: u64, value: Value) -> Result<SettingsSnapshot>;
    /// Clears the raw user section under revision CAS.
    async fn clear(&self, expected_revision: u64) -> Result<SettingsSnapshot>;
}

/// Active namespace registration and its generation-owned lease.
pub struct SettingsRegistration {
    /// Consumer interface for this namespace.
    pub scope: Arc<dyn SettingsScope>,
    /// Lease whose drop unregisters the namespace.
    pub lease: SettingsLease,
}

impl fmt::Debug for SettingsRegistration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SettingsRegistration")
            .field("scope", &self.scope)
            .field("lease", &self.lease)
            .finish()
    }
}

/// Opaque namespace ownership lease.
pub struct SettingsLease {
    cleanup: Option<Box<dyn FnOnce() + Send + Sync + 'static>>,
}

impl SettingsLease {
    /// Creates an effect lease from an unregister action.
    pub fn new(cleanup: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            cleanup: Some(Box::new(cleanup)),
        }
    }
}

impl fmt::Debug for SettingsLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SettingsLease(..)")
    }
}

impl Drop for SettingsLease {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

/// Settings namespace registry and resolver.
pub trait Settings: fmt::Debug + Send + Sync + 'static {
    /// Registers one exact namespace until the returned lease is dropped.
    fn register(&self, spec: SettingsSpec) -> Result<SettingsRegistration>;
    /// Registers a scope whose owner provides dedicated read and write authority.
    /// The scope is invisible to generic [`SettingsAccess`] callers.
    fn register_private(&self, spec: SettingsSpec) -> Result<SettingsRegistration>;
    /// Looks up one active namespace without creating it or transferring its lease.
    /// The returned scope remains fenced to that exact registration generation.
    fn scope(&self, namespace: &str) -> Result<Arc<dyn SettingsScope>>;
}

/// Nominal Local contract for [`Settings`].
#[derive(Debug)]
pub struct SettingsContract;

impl LocalContract for SettingsContract {
    const KEY: &'static str = "rsi.settings";
    type Service = dyn Settings;
}

/// Admits namespace keys from a provider document.
pub fn validate_document(document: &SettingsDocument) -> Result<()> {
    for namespace in document.keys() {
        validate_namespace(namespace)
            .map_err(|_| SettingsError::Corrupt("invalid namespace".into()))?;
    }
    Ok(())
}

/// Validates one exact Settings namespace.
pub fn validate_namespace(namespace: &str) -> Result<()> {
    rsi_counters::observe!(Verification);
    if namespace.is_empty()
        || rsi_counters::observe!(Budgets, namespace.len() > MAXIMUM_SETTINGS_NAMESPACE_BYTES)
        || !namespace
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(SettingsError::InvalidInput(
            "namespace must be a nonempty bounded ASCII identifier".into(),
        ));
    }
    Ok(())
}

/// Validates and returns the encoded size of one raw section.
pub fn validate_section(value: &impl Serialize) -> Result<usize> {
    rsi_counters::observe!(Budgets);
    rsi_api_protocol::measure_json(value, MAXIMUM_SETTINGS_SECTION_BYTES).map_err(|_| {
        SettingsError::InvalidInput(format!(
            "settings section cannot encode within {MAXIMUM_SETTINGS_SECTION_BYTES} bytes"
        ))
    })
}
