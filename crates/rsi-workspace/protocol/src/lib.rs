//! Workspace identities and transport-independent registry contract.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
pub use rsi_workspace_path::canonical_native_path;

use async_trait::async_trait;
pub use rsi_execution_protocol::{ExecutionCoordinates, ExecutionLocation};
use rsi_meta::LocalContract;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

mod order;
pub use order::WorkspaceOrderSeed;
mod display_order;
pub use display_order::{MAXIMUM_REGISTERED_WORKSPACES, WorkspaceDisplayOrder};

fn parse_identity(value: String) -> Result<String> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(WorkspaceError::InvalidInput(
            "workspace identity must be 64 lowercase hex digits".into(),
        ));
    }
    Ok(value)
}

/// Opaque identity of one host-local Workspace registration.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct WorkspaceId(Arc<String>);

impl WorkspaceId {
    /// Validates the opaque lowercase hexadecimal identity at an external boundary.
    pub fn parse(value: impl Into<String>) -> Result<Self> {
        parse_identity(value.into()).map(|id| Self(Arc::new(id)))
    }

    /// Constructs an identity from its allocated bytes without text validation.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Arc::new(hex::encode(bytes)))
    }

    /// Borrows the exact identity.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for WorkspaceId {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Stable key for complete execution coordinates, independent of registration.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct WorkspaceKey(String);

impl WorkspaceKey {
    /// Parses a coordinate key supplied at an external boundary.
    pub fn parse(value: impl Into<String>) -> Result<Self> {
        parse_identity(value.into()).map(Self)
    }
    /// Derives identity from a path already canonicalized by its owning filesystem.
    /// This checks the host path spelling without opening the caller's filesystem.
    pub fn from_canonical_path(path: &Path) -> Result<Self> {
        let text = validate_workspace_path(path)?;
        let coordinates = ExecutionCoordinates::new(ExecutionLocation::Local, text)
            .map_err(|error| WorkspaceError::InvalidInput(error.to_string()))?;
        Ok(Self::from_coordinates(&coordinates))
    }

    /// Derives machine-scoped identity without probing any filesystem.
    pub fn from_coordinates(coordinates: &ExecutionCoordinates) -> Self {
        use sha2::Digest as _;
        let mut digest = sha2::Sha256::new();
        if let ExecutionLocation::Ssh { target } = coordinates.location() {
            digest.update(b"ssh\0");
            digest.update(target.as_str().as_bytes());
            digest.update(b"\0");
        }
        digest.update(coordinates.path().as_bytes());
        Self(hex::encode(digest.finalize()))
    }

    /// Borrows the canonical coordinate key.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for WorkspaceKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for WorkspaceKey {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Largest page accepted by a Workspace provider.
pub const MAXIMUM_WORKSPACES_PER_PAGE: usize = 256;

/// Maximum UTF-8 bytes in a host workspace path.
pub const MAXIMUM_WORKSPACE_PATH_BYTES: usize = rsi_workspace_path::MAXIMUM_HOST_PATH_BYTES;

/// Validated custom display name, independent of filesystem identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct WorkspaceName(String);
impl WorkspaceName {
    /// Returns the validated name.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Validates a trimmed, bounded name at an input boundary.
    pub fn parse(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 256
            || value.trim() != value
            || value.chars().any(char::is_control)
        {
            return Err(WorkspaceError::InvalidInput("workspace name must be trimmed, nonempty and at most 256 bytes without control characters".into()));
        }
        Ok(Self(value))
    }
}
impl<'de> Deserialize<'de> for WorkspaceName {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Bounds a path before native access or retaining an external record.
pub fn validate_workspace_path(path: &Path) -> Result<&str> {
    let text = path
        .to_str()
        .ok_or_else(|| WorkspaceError::InvalidInput("workspace path is not UTF-8".into()))?;
    if text.is_empty() || text.len() > MAXIMUM_WORKSPACE_PATH_BYTES || text.contains('\0') {
        return Err(WorkspaceError::InvalidInput(
            "workspace path is empty, contains NUL or exceeds 16 KiB".into(),
        ));
    }
    Ok(text)
}

/// Checks target path data before registration, without using the reader's OS grammar.
pub fn validate_registration_path<'a>(
    location: &ExecutionLocation,
    path: &'a Path,
) -> Result<&'a str> {
    let text = validate_workspace_path(path)?;
    if !rsi_workspace_path::is_absolute(text)
        || (matches!(location, ExecutionLocation::Ssh { .. }) && !text.starts_with('/'))
    {
        return Err(WorkspaceError::InvalidInput(
            "registration requires an absolute target path without parent components".into(),
        ));
    }
    Ok(text)
}

/// Exclusive durable insertion-order position, usable after record deletion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCursor {
    /// Last returned record's immutable order in this registry.
    pub after_order: u64,
}

/// Bounded live registry page in ascending insertion order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePage {
    /// At most the requested number of registrations.
    pub records: Vec<WorkspaceRecord>,
    /// Continuation when another record existed at the page read.
    pub next: Option<WorkspaceCursor>,
}

/// Latest Unix millisecond instant representable by a Workspace client.
pub const MAXIMUM_WORKSPACE_TIMESTAMP_MS: u64 = 8_640_000_000_000_000;

/// Maximum number of folders in one environment, including the main directory.
pub const MAXIMUM_WORKSPACE_FOLDERS: usize = rsi_execution_protocol::MAXIMUM_DIRECTORY_CANDIDATES;

/// Durable workspace registration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct WorkspaceRecord {
    /// Opaque identity of this registration lifetime.
    pub id: WorkspaceId,
    /// Machine and canonical physical absolute directory.
    pub coordinates: ExecutionCoordinates,
    /// Other canonical directories on the same execution host, in display order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_paths: Vec<String>,
    /// Starts at one and advances once for each committed folder edit.
    pub environment_revision: u64,
    /// Custom display name; absence uses the directory name.
    #[serde(default)]
    pub name: Option<WorkspaceName>,
    /// Recorded registration time; absence means unknown.
    #[serde(default)]
    pub created_at_ms: Option<u64>,
    /// Time of the last display-name change, when one has been recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_at_ms: Option<u64>,
}

impl WorkspaceRecord {
    /// Returns the display name using the registered host's path syntax.
    pub fn display_title(&self) -> &str {
        if let Some(name) = &self.name {
            return name.as_str();
        }
        let path = self.coordinates.path();
        let name = if path.starts_with('/') {
            path.rsplit('/').next()
        } else {
            path.rsplit(['/', '\\']).next()
        };
        name.filter(|part| !part.is_empty()).unwrap_or(path)
    }

    /// Associates an allocated registration identity with canonical coordinates.
    pub fn new(id: WorkspaceId, coordinates: ExecutionCoordinates) -> Self {
        Self {
            id,
            coordinates,
            extra_paths: Vec::new(),
            environment_revision: 1,
            name: None,
            created_at_ms: None,
            renamed_at_ms: None,
        }
    }

    /// Ordered canonical directories, main first.
    pub fn folders(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.coordinates.path()).chain(self.extra_paths.iter().map(String::as_str))
    }

    /// Validates a remote record without interpreting the host's path on this device.
    pub fn validate(&self) -> Result<()> {
        if self.environment_revision == 0 || self.extra_paths.len() >= MAXIMUM_WORKSPACE_FOLDERS {
            return Err(WorkspaceError::Corrupt(
                "invalid workspace environment".into(),
            ));
        }
        for (index, path) in self.extra_paths.iter().enumerate() {
            if !rsi_workspace_path::is_normalized_absolute(path)
                || matches!(self.coordinates.location(), ExecutionLocation::Ssh { .. })
                    && !path.starts_with('/')
                || path == self.coordinates.path()
                || self.extra_paths[..index].contains(path)
            {
                return Err(WorkspaceError::Corrupt(
                    "invalid or duplicate workspace folder".into(),
                ));
            }
        }
        if self
            .created_at_ms
            .max(self.renamed_at_ms)
            .is_some_and(|time| time > MAXIMUM_WORKSPACE_TIMESTAMP_MS)
        {
            return Err(WorkspaceError::Corrupt(
                "workspace timestamp is out of range".into(),
            ));
        }
        Ok(())
    }
}

impl WorkspacePage {
    /// Validates a remote page's count, identities and exclusive continuation.
    pub fn validate(&self, after: Option<WorkspaceCursor>, limit: usize) -> Result<()> {
        if !(1..=MAXIMUM_WORKSPACES_PER_PAGE).contains(&limit) || self.records.len() > limit {
            return Err(WorkspaceError::InvalidInput(
                "workspace page limit must be 1..=256 and bound the records".into(),
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut coordinates = std::collections::BTreeSet::new();
        for record in &self.records {
            record.validate()?;
            if !ids.insert(&record.id) || !coordinates.insert(&record.coordinates) {
                return Err(WorkspaceError::Corrupt(
                    "workspace page repeats an identity or coordinates".into(),
                ));
            }
        }
        if self.next.is_some_and(|cursor| {
            self.records.is_empty()
                || cursor.after_order <= after.map_or(0, |cursor| cursor.after_order)
        }) {
            return Err(WorkspaceError::Corrupt(
                "workspace page continuation does not advance".into(),
            ));
        }
        Ok(())
    }
}

/// Current uncached directory status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceStatus {
    /// Canonical directory still exists.
    Ok,
    /// Registered directory is missing or no longer a directory.
    MissingDirectory,
}

/// Current results for the submitted folder selection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceFolderCheck {
    /// Availability in submission order.
    pub statuses: Vec<WorkspaceStatus>,
    /// Canonical Local paths requiring explicit confirmation.
    pub inside_installation_directory: Vec<String>,
}

/// Closed Workspace failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum WorkspaceError {
    /// API or storage failure preserving availability and commit certainty.
    #[error(transparent)]
    Api(rsi_api_protocol::ApiError),
    /// Provider or adapter admission is full.
    #[error("workspace capacity is exhausted")]
    Capacity,
    /// The service generation is stopping.
    #[error("workspace service is shutting down")]
    ShuttingDown,
    /// Invalid or unavailable path/identity.
    #[error("invalid workspace: {0}")]
    InvalidInput(String),
    /// Installation folders must be reviewed for this particular mutation.
    #[error("confirm workspace folders inside the installation directory")]
    InstallationDirectory {
        /// Canonical folders in selection order.
        paths: Vec<String>,
    },
    /// Unknown registry identity.
    #[error("workspace `{0}` is not registered")]
    Unknown(WorkspaceId),
    /// Durable state is malformed or inconsistent.
    #[error("workspace registry is corrupt: {0}")]
    Corrupt(String),
    /// Storage-domain operation failed.
    #[error("workspace storage failed: {0}")]
    Storage(String),
}

/// Workspace result.
pub type Result<T> = std::result::Result<T, WorkspaceError>;

/// Durable host-local Workspace registry.
#[async_trait]
pub trait WorkspaceRegistry: fmt::Debug + Send + Sync + 'static {
    /// Reads an exact registration without probing or mutating the filesystem.
    async fn get(&self, id: &WorkspaceId) -> Result<WorkspaceRecord>;
    /// Finds the current registration for a coordinate key without filesystem access.
    async fn find(&self, key: &WorkspaceKey) -> Result<Option<WorkspaceRecord>>;
    /// Returns at most `limit` records in stable insertion order.
    /// The limit must be in `1..=MAXIMUM_WORKSPACES_PER_PAGE`.
    async fn list(&self, after: Option<WorkspaceCursor>, limit: usize) -> Result<WorkspacePage>;
    /// Reads complete bounded membership under one registry snapshot.
    async fn order_seed(&self) -> Result<WorkspaceOrderSeed>;
    /// Reads the shared display order without changing insertion-order cursors.
    async fn display_order(&self) -> Result<WorkspaceDisplayOrder>;
    /// Moves one visible registration before an anchor, or to the end without one.
    /// No-op moves do not write; both supplied identities must exist and admit the caller.
    async fn insert_before(
        &self,
        id: &WorkspaceId,
        before: Option<&WorkspaceId>,
    ) -> Result<WorkspaceDisplayOrder>;
    /// Finds or durably creates the canonical directory registration.
    async fn get_or_create(&self, path: &Path) -> Result<WorkspaceRecord> {
        self.register_at(&ExecutionLocation::Local, path, Vec::new())
            .await
    }
    /// Canonicalizes and registers a directory on the explicitly selected machine.
    async fn register_at(
        &self,
        location: &ExecutionLocation,
        path: &Path,
        accepted_installation_paths: Vec<String>,
    ) -> Result<WorkspaceRecord>;
    /// Returns current filesystem status without mutating state.
    async fn status(&self, id: &WorkspaceId) -> Result<WorkspaceStatus>;
    /// Atomically changes the supplied fields. An ordered folder list replaces the entire environment.
    async fn update(
        &self,
        id: &WorkspaceId,
        name: Option<WorkspaceName>,
        folders: Option<Vec<String>>,
        accepted_installation_paths: Vec<String>,
    ) -> Result<WorkspaceRecord>;
    /// Checks directory availability in order on the registration's execution host.
    async fn check_folders(
        &self,
        id: &WorkspaceId,
        folders: Vec<String>,
    ) -> Result<WorkspaceFolderCheck>;
    /// Deletes only the registration and returns whether it existed.
    async fn delete_registration(&self, id: &WorkspaceId) -> Result<bool>;
}

/// Nominal Local contract for [`WorkspaceRegistry`].
#[derive(Debug)]
pub struct WorkspaceRegistryContract;

impl LocalContract for WorkspaceRegistryContract {
    const KEY: &'static str = "rsi.workspace";
    type Service = dyn WorkspaceRegistry;
}

/// Cleans product-owned state after the registry retires an identity.
#[async_trait]
pub trait WorkspaceRegistrationCleanup: fmt::Debug + Send + Sync + 'static {
    /// Discards records for this retired registration. Retries are idempotent.
    async fn forget(&self, id: &WorkspaceId) -> rsi_api_protocol::Result<()>;
}

/// Optional native registration-removal participant.
#[derive(Debug)]
pub struct WorkspaceRegistrationCleanupContract;

impl LocalContract for WorkspaceRegistrationCleanupContract {
    const KEY: &'static str = "rsi.workspace.registration_cleanup";
    type Service = dyn WorkspaceRegistrationCleanup;
}

/// Product-owned first-use policy. Methods run inside the registry mutation slot
/// and must not queue another registry mutation.
#[async_trait]
pub trait DefaultWorkspacePolicy: Send + Sync {
    /// Includes history outside the caller's visible or active Sessions.
    async fn has_sessions(&self) -> Result<bool>;
    /// Prepares a configured Local directory only when Session history is empty.
    async fn create_directory(&self) -> Result<Option<std::path::PathBuf>>;
}

/// Trusted authenticated ingress; a scoped view retains its caller, never a serialized grant.
#[async_trait]
pub trait WorkspaceIngress: fmt::Debug + Send + Sync + 'static {
    /// Retain the caller's location permission through an operation on an exact registration.
    async fn admit_use(
        &self,
        origin: &rsi_api_protocol::CallOrigin,
        id: &WorkspaceId,
    ) -> Result<Box<dyn Send + Sync>>;
    /// Subscribes to committed registration revisions before reading a caller-scoped baseline.
    fn directory_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        None
    }
    /// Signals changes in which locations may be listed, independently of registrations.
    fn visibility_changes(
        &self,
        _: &rsi_api_protocol::CallOrigin,
    ) -> futures_util::stream::BoxStream<'static, ()> {
        Box::pin(futures_util::stream::pending())
    }
    /// Binds a view to exactly the caller authenticated by its transport.
    fn scoped(&self, origin: rsi_api_protocol::CallOrigin)
    -> std::sync::Arc<dyn WorkspaceRegistry>;
    /// Returns the original default if present, or creates it once on an empty registry.
    async fn initialize_default(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        policy: &dyn DefaultWorkspacePolicy,
    ) -> Result<Option<WorkspaceRecord>>;
    /// Resolves a local directory under the caller's authority without registering it.
    async fn local_coordinates(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        path: &Path,
    ) -> Result<ExecutionCoordinates>;
    /// Registers a local path and reports whether this call inserted its record.
    async fn register_local(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        path: &Path,
    ) -> Result<(WorkspaceRecord, bool)>;
}
/// Server-only Workspace caller binding.
#[derive(Debug)]
pub struct WorkspaceIngressContract;
impl LocalContract for WorkspaceIngressContract {
    const KEY: &'static str = "rsi.workspace.ingress";
    type Service = dyn WorkspaceIngress;
}
