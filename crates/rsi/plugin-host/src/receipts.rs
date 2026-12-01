//! Cold tool-receipt storage under `{state}/plugin-receipts/<host_id>/` using no-follow handles.

use async_trait::async_trait;
use rsi_agent_kernel::{KernelError, PluginToolReceiptQuery, PluginToolReceiptReader};
use rsi_files_native_fs::{
    Directory, DirectoryCreationError, EntryKind, create_directory_no_follow,
    create_relative_private_file_no_follow, open_absolute_directory_no_follow,
    open_relative_directory_no_follow, open_relative_file_no_follow,
};
use rsi_tools_protocol::{
    ColdToolReceiptSink, ToolError, ToolResult, ToolResultIdentity, validate_identifier,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Maximum encoded bytes for one cold tool receipt file (`4.5 MiB` envelope around `4 MiB` `ToolResult`).
pub const MAXIMUM_COLD_RECEIPT_BYTES: usize = 4 * 1024 * 1024 + 512 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredColdReceipt {
    version: u32,
    host_id: String,
    session_id: String,
    effect_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registration: Option<String>,
    identity: ToolResultIdentity,
    result: ToolResult,
}

fn receipt_file_name(session_id: &str, effect_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update((session_id.len() as u64).to_le_bytes());
    hasher.update(session_id.as_bytes());
    hasher.update((effect_id.len() as u64).to_le_bytes());
    hasher.update(effect_id.as_bytes());
    format!("{:x}.json", hasher.finalize())
}

fn ensure_child_dir(parent: &Directory, name: &str) -> std::io::Result<Directory> {
    match open_relative_directory_no_follow(parent, Path::new(name)) {
        Ok(dir) => Ok(dir),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            match create_directory_no_follow(parent, name.as_ref()) {
                Ok(dir) => Ok(dir),
                Err(DirectoryCreationError::NotCreated(e))
                    if e.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    open_relative_directory_no_follow(parent, Path::new(name))
                }
                Err(DirectoryCreationError::NotCreated(e) | DirectoryCreationError::Created(e)) => {
                    Err(e)
                }
            }
        }
        Err(err) => Err(err),
    }
}

fn open_or_create_receipts_root(state_root: &Path) -> std::io::Result<Directory> {
    std::fs::create_dir_all(state_root)?;
    let state_dir = open_absolute_directory_no_follow(state_root)?;
    ensure_child_dir(&state_dir, "plugin-receipts")
}

#[cfg(unix)]
fn rename_in_dir(dir: &Directory, from: &Path, to: &Path) -> std::io::Result<()> {
    rustix::fs::renameat(dir, from, dir, to).map_err(std::io::Error::from)?;
    dir.sync_all()
}

#[cfg(windows)]
fn rename_in_dir(dir: &Directory, from: &Path, to: &Path) -> std::io::Result<()> {
    dir.publish_child(from, to, EntryKind::File, true)
}

/// Host-scoped cold tool receipt writer under `{state}/plugin-receipts/<host_id>/`.
#[derive(Debug)]
pub struct ColdReceiptStore {
    state_root: PathBuf,
    host_id: String,
    staging_seq: AtomicU64,
}

impl ColdReceiptStore {
    /// Creates a validated receipt store for `host_id` under `state_root`.
    pub fn new(
        state_root: impl Into<PathBuf>,
        host_id: impl Into<String>,
    ) -> Result<Self, ToolError> {
        let host_id = host_id.into();
        validate_identifier("plugin host id", &host_id)?;
        Ok(Self {
            state_root: state_root.into(),
            host_id,
            staging_seq: AtomicU64::new(1),
        })
    }

    /// Writes one verified tool receipt atomically using a private staging file and no-follow rename.
    pub fn write_blocking(
        &self,
        session_id: &str,
        effect_id: &str,
        registration: Option<&str>,
        identity: &ToolResultIdentity,
        result: &ToolResult,
    ) -> Result<(), ToolError> {
        result.validate()?;
        let envelope = StoredColdReceipt {
            version: 1,
            host_id: self.host_id.clone(),
            session_id: session_id.to_owned(),
            effect_id: effect_id.to_owned(),
            registration: registration.map(str::to_owned),
            identity: identity.clone(),
            result: result.clone(),
        };
        let bytes =
            serde_json::to_vec(&envelope).map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        if bytes.len() > MAXIMUM_COLD_RECEIPT_BYTES {
            return Err(ToolError::Capacity);
        }
        let receipts_dir = open_or_create_receipts_root(&self.state_root)
            .map_err(|e| ToolError::Execution(format!("open plugin-receipts root: {e}")))?;
        let host_dir = ensure_child_dir(&receipts_dir, &self.host_id)
            .map_err(|e| ToolError::Execution(format!("open host receipt dir: {e}")))?;
        let seq = self.staging_seq.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_name = format!(".tmp-{pid}-{seq}.json");
        let final_name = receipt_file_name(session_id, effect_id);
        let tmp_path = Path::new(&tmp_name);
        {
            let mut file = create_relative_private_file_no_follow(&host_dir, tmp_path)
                .map_err(|e| ToolError::Execution(format!("stage cold receipt: {e}")))?;
            if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = host_dir.remove_child(tmp_path);
                return Err(ToolError::Execution(format!("write cold receipt: {err}")));
            }
            // Close file handle before Windows NtSetInformationFile rename.
        }
        if let Err(err) = rename_in_dir(&host_dir, tmp_path, Path::new(&final_name)) {
            let _ = host_dir.remove_child(tmp_path);
            return Err(ToolError::Execution(format!("publish cold receipt: {err}")));
        }
        Ok(())
    }
    /// Creates a sink that records cold receipts bound to an exact application `registration`.
    pub fn registration_sink(
        self: &std::sync::Arc<Self>,
        registration: impl Into<String>,
    ) -> Result<std::sync::Arc<dyn ColdToolReceiptSink>, ToolError> {
        let registration = registration.into();
        validate_identifier("plugin tool registration", &registration)?;
        Ok(std::sync::Arc::new(ColdReceiptSink {
            store: std::sync::Arc::clone(self),
            registration: Some(registration),
        }))
    }

    /// Creates a sink for native-tool short-circuits that carry no application registration.
    #[must_use]
    pub fn unregistered_sink(
        self: &std::sync::Arc<Self>,
    ) -> std::sync::Arc<dyn ColdToolReceiptSink> {
        std::sync::Arc::new(ColdReceiptSink {
            store: std::sync::Arc::clone(self),
            registration: None,
        })
    }
}

#[derive(Debug)]
struct ColdReceiptSink {
    store: std::sync::Arc<ColdReceiptStore>,
    registration: Option<String>,
}

#[async_trait]
impl ColdToolReceiptSink for ColdReceiptSink {
    async fn record(
        &self,
        session_id: &str,
        effect_id: &str,
        identity: &ToolResultIdentity,
        result: &ToolResult,
    ) -> rsi_tools_protocol::Result<()> {
        self.store.write_blocking(
            session_id,
            effect_id,
            self.registration.as_deref(),
            identity,
            result,
        )
    }
}

#[async_trait]
impl ColdToolReceiptSink for ColdReceiptStore {
    async fn record(
        &self,
        session_id: &str,
        effect_id: &str,
        identity: &ToolResultIdentity,
        result: &ToolResult,
    ) -> rsi_tools_protocol::Result<()> {
        self.write_blocking(session_id, effect_id, None, identity, result)
    }
}

/// Process-wide cold receipt reader scanning `{state}/plugin-receipts/*` even when all plugins are disabled.
#[derive(Clone, Debug)]
pub struct PluginHostReceiptReader {
    state_root: PathBuf,
}

impl PluginHostReceiptReader {
    /// Creates a cold receipt reader rooted at `{state}`.
    #[must_use]
    pub fn new(state_root: impl Into<PathBuf>) -> Self {
        Self {
            state_root: state_root.into(),
        }
    }

    fn read_matching_blocking(
        &self,
        query: &PluginToolReceiptQuery,
    ) -> Result<Option<ToolResult>, KernelError> {
        if !self.state_root.exists() {
            return Ok(None);
        }
        let state_dir = match open_absolute_directory_no_follow(&self.state_root) {
            Ok(dir) => dir,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(KernelError::Invariant(format!(
                    "open state directory for plugin-receipts: {err}"
                )));
            }
        };
        let receipts_dir =
            match open_relative_directory_no_follow(&state_dir, Path::new("plugin-receipts")) {
                Ok(dir) => dir,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => {
                    return Err(KernelError::Invariant(format!(
                        "open plugin-receipts directory: {err}"
                    )));
                }
            };
        let target_file = receipt_file_name(query.session_id.as_str(), query.effect_id.as_str());
        let entries = receipts_dir
            .entries()
            .map_err(|e| KernelError::Invariant(format!("enumerate plugin-receipts: {e}")))?;
        for entry in entries {
            let entry = entry.map_err(|e| KernelError::Invariant(e.to_string()))?;
            if entry
                .file_type()
                .map_err(|e| KernelError::Invariant(e.to_string()))?
                != EntryKind::Directory
            {
                continue;
            }
            let host_name = entry.file_name();
            let Some(host_str) = host_name.to_str() else {
                continue;
            };
            if validate_identifier("plugin host id", host_str).is_err() {
                continue;
            }
            let Ok(host_dir) =
                open_relative_directory_no_follow(&receipts_dir, Path::new(host_str))
            else {
                continue;
            };
            let Ok(kind) = host_dir.child_kind(Path::new(&target_file)) else {
                continue;
            };
            if kind != EntryKind::File {
                continue;
            }
            let mut file = open_relative_file_no_follow(&host_dir, Path::new(&target_file))
                .map_err(|e| KernelError::Invariant(format!("open cold receipt: {e}")))?;
            let mut buf = Vec::new();
            std::io::Read::by_ref(&mut file)
                .take((MAXIMUM_COLD_RECEIPT_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| KernelError::Invariant(format!("read cold receipt: {e}")))?;
            if buf.len() > MAXIMUM_COLD_RECEIPT_BYTES {
                return Err(KernelError::Invariant(
                    "cold tool receipt exceeds maximum size".into(),
                ));
            }
            let stored: StoredColdReceipt = serde_json::from_slice(&buf)
                .map_err(|e| KernelError::Invariant(format!("corrupt cold tool receipt: {e}")))?;
            if stored.version != 1
                || stored.host_id != host_str
                || stored.session_id != query.session_id.as_str()
                || stored.effect_id != query.effect_id.as_str()
                || stored.identity != query.identity
            {
                continue;
            }
            let expected_reg = query
                .application_registration
                .as_ref()
                .map(|(_, reg)| reg.as_str());
            if stored.registration.as_deref() != expected_reg {
                continue;
            }
            stored
                .result
                .validate()
                .map_err(|e| KernelError::Invariant(e.to_string()))?;
            return Ok(Some(stored.result));
        }
        Ok(None)
    }
}

#[async_trait]
impl PluginToolReceiptReader for PluginHostReceiptReader {
    async fn read_receipt(
        &self,
        query: &PluginToolReceiptQuery,
    ) -> rsi_agent_kernel::Result<Option<ToolResult>> {
        self.read_matching_blocking(query)
    }
}
