//! Neutral cold tool-receipt storage and always-on recovery (`rsi.plugin.receipts`).

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_agent_kernel::{
    KernelError, PluginToolReceiptQuery, PluginToolReceiptReader, PluginToolReceiptReaderContract,
};
use rsi_files_native_fs::{
    Directory, DirectoryCreationError, EntryKind, create_directory_no_follow,
    create_relative_private_file_no_follow, open_absolute_directory_no_follow,
    open_relative_directory_no_follow, open_relative_file_no_follow,
};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation};
use rsi_tools_protocol::{
    ColdToolReceiptSink, ToolError, ToolResult, ToolResultIdentity, validate_identifier,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

/// Canonical plugin ID registered in `StandardComposition` before `rsi-agent-kernel`.
pub const PLUGIN_RECEIPTS_ID: &str = "rsi.plugin.receipts";

/// Maximum encoded bytes for one cold tool receipt file (`4.5 MiB` envelope around `4 MiB` `ToolResult`).
pub const MAXIMUM_COLD_RECEIPT_BYTES: usize = 4 * 1024 * 1024 + 512 * 1024;

/// Borrowed serialization view avoiding cloning up to `4 MiB` `ToolResult` payloads on write.
#[derive(Debug, Serialize)]
struct StoredColdReceiptRef<'a> {
    version: u32,
    host_id: &'a str,
    session_id: &'a str,
    effect_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    registration: Option<&'a str>,
    identity: &'a ToolResultIdentity,
    result: &'a ToolResult,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredColdReceipt {
    version: u32,
    host_id: String,
    session_id: String,
    effect_id: String,
    #[serde(default)]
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

fn is_receipt_file_name(name: &str) -> bool {
    name.strip_suffix(".json").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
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

fn read_bounded_receipt(
    host_dir: &Directory,
    file_name: &str,
) -> Result<(StoredColdReceipt, std::fs::File), KernelError> {
    let mut file = open_relative_file_no_follow(host_dir, Path::new(file_name))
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
    let stored = serde_json::from_slice(&buf)
        .map_err(|e| KernelError::Invariant(format!("corrupt cold tool receipt: {e}")))?;
    Ok((stored, file))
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

    /// Host identifier owning this isolated receipt directory.
    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.host_id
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
        let envelope = StoredColdReceiptRef {
            version: 1,
            host_id: &self.host_id,
            session_id,
            effect_id,
            registration,
            identity,
            result,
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

    /// Best-effort deletion of one settled receipt file under this host's receipt directory.
    pub fn remove_blocking(&self, session_id: &str, effect_id: &str) {
        let Ok(state_dir) = open_absolute_directory_no_follow(&self.state_root) else {
            return;
        };
        let Ok(receipts_dir) =
            open_relative_directory_no_follow(&state_dir, Path::new("plugin-receipts"))
        else {
            return;
        };
        let Ok(host_dir) =
            open_relative_directory_no_follow(&receipts_dir, Path::new(&self.host_id))
        else {
            return;
        };
        let final_name = receipt_file_name(session_id, effect_id);
        let _ = host_dir.remove_child(Path::new(&final_name));
    }

    /// Creates a sink that records cold receipts bound to an exact application `registration`.
    pub fn registration_sink(
        self: &Arc<Self>,
        registration: impl Into<String>,
    ) -> Result<Arc<dyn ColdToolReceiptSink>, ToolError> {
        let registration = registration.into();
        validate_identifier("plugin tool registration", &registration)?;
        Ok(Arc::new(ColdReceiptSink {
            store: Arc::clone(self),
            registration: Some(registration),
        }))
    }

    /// Creates a sink for native-tool short-circuits that carry no application registration.
    #[must_use]
    pub fn unregistered_sink(self: &Arc<Self>) -> Arc<dyn ColdToolReceiptSink> {
        Arc::new(ColdReceiptSink {
            store: Arc::clone(self),
            registration: None,
        })
    }
}

#[derive(Debug)]
struct ColdReceiptSink {
    store: Arc<ColdReceiptStore>,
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

    async fn release(&self, session_id: &str, effect_id: &str) {
        self.store.remove_blocking(session_id, effect_id);
    }
}

fn is_stale_temp_receipt_file(name: &str, current_pid: u32) -> bool {
    let Some(rest) = name
        .strip_prefix(".tmp-")
        .and_then(|s| s.strip_suffix(".json"))
    else {
        return false;
    };
    let Some((pid_str, seq_str)) = rest.split_once('-') else {
        return false;
    };
    let Ok(pid) = pid_str.parse::<u32>() else {
        return false;
    };
    !seq_str.is_empty() && seq_str.bytes().all(|b| b.is_ascii_digit()) && pid != current_pid
}

/// Process-wide read-only cold receipt reader scanning `{state}/plugin-receipts/*`
/// even when all plugins are disabled or no runtime binary is installed.
#[derive(Clone, Debug)]
pub struct ColdReceiptReader {
    state_root: PathBuf,
}

/// Summary returned by [`ColdReceiptReader::prune_settled`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReceiptPruneReport {
    /// Number of settled receipt files removed.
    pub removed_files: usize,
    /// Number of crash-orphaned staging `.tmp-*` files removed.
    pub removed_temp_files: usize,
    /// Number of unsettled or retained receipt files preserved.
    pub kept_files: usize,
}

impl ColdReceiptReader {
    /// Creates a cold receipt reader rooted at `{state}`.
    #[must_use]
    pub fn new(state_root: impl Into<PathBuf>) -> Self {
        Self {
            state_root: state_root.into(),
        }
    }

    fn open_receipts_root(&self) -> Result<Option<Directory>, KernelError> {
        let state_dir = match open_absolute_directory_no_follow(&self.state_root) {
            Ok(dir) => dir,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(KernelError::Invariant(format!(
                    "open state directory for plugin-receipts: {err}"
                )));
            }
        };
        match open_relative_directory_no_follow(&state_dir, Path::new("plugin-receipts")) {
            Ok(dir) => Ok(Some(dir)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(KernelError::Invariant(format!(
                "open plugin-receipts directory: {err}"
            ))),
        }
    }

    fn read_matching_blocking(
        &self,
        query: &PluginToolReceiptQuery,
    ) -> Result<Option<ToolResult>, KernelError> {
        let Some(receipts_dir) = self.open_receipts_root()? else {
            return Ok(None);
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
            let (stored, _) = read_bounded_receipt(&host_dir, &target_file)?;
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

    /// Removes crash-orphaned `.tmp-<pid>-<seq>.json` staging files left by previous processes.
    pub fn sweep_stale_temp_files(&self) -> Result<usize, KernelError> {
        let Some(receipts_dir) = self.open_receipts_root()? else {
            return Ok(0);
        };
        let current_pid = std::process::id();
        let mut removed = 0;
        let host_entries = receipts_dir
            .entries()
            .map_err(|e| KernelError::Invariant(format!("enumerate plugin-receipts: {e}")))?;
        for host_entry in host_entries {
            let host_entry = host_entry.map_err(|e| KernelError::Invariant(e.to_string()))?;
            if host_entry
                .file_type()
                .map_err(|e| KernelError::Invariant(e.to_string()))?
                != EntryKind::Directory
            {
                continue;
            }
            let host_name = host_entry.file_name();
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
            let Ok(file_entries) = host_dir.entries() else {
                continue;
            };
            for file_entry in file_entries.flatten() {
                if !matches!(file_entry.file_type(), Ok(EntryKind::File)) {
                    continue;
                }
                let file_name = file_entry.file_name();
                let Some(name_str) = file_name.to_str() else {
                    continue;
                };
                if is_stale_temp_receipt_file(name_str, current_pid)
                    && host_dir.remove_child(Path::new(name_str)).is_ok()
                {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn release_settled_blocking(&self, session_id: &str, effect_id: &str) {
        let Ok(Some(receipts_dir)) = self.open_receipts_root() else {
            return;
        };
        let target_file = receipt_file_name(session_id, effect_id);
        let Ok(host_entries) = receipts_dir.entries() else {
            return;
        };
        for host_entry in host_entries.flatten() {
            if !matches!(host_entry.file_type(), Ok(EntryKind::Directory)) {
                continue;
            }
            let host_name = host_entry.file_name();
            let Some(host_str) = host_name.to_str() else {
                continue;
            };
            if validate_identifier("plugin host id", host_str).is_err() {
                continue;
            }
            if let Ok(host_dir) =
                open_relative_directory_no_follow(&receipts_dir, Path::new(host_str))
            {
                let _ = host_dir.remove_child(Path::new(&target_file));
            }
        }
    }

    /// Garbage-collects receipts whose `(host_id, session_id, effect_id)` is confirmed settled
    /// or archived by `is_settled`, retaining the newest `retain_settled_per_host` settled files
    /// (by file modification time) per host directory while **never** removing any unsettled
    /// receipt, and sweeps crash-orphaned `.tmp-<pid>-*` staging files from previous processes.
    pub fn prune_settled<F>(
        &self,
        retain_settled_per_host: usize,
        mut is_settled: F,
    ) -> Result<ReceiptPruneReport, KernelError>
    where
        F: FnMut(&str, &str, &str) -> bool,
    {
        let Some(receipts_dir) = self.open_receipts_root()? else {
            return Ok(ReceiptPruneReport::default());
        };
        let current_pid = std::process::id();
        let mut report = ReceiptPruneReport::default();
        let host_entries = receipts_dir
            .entries()
            .map_err(|e| KernelError::Invariant(format!("enumerate plugin-receipts: {e}")))?;
        for host_entry in host_entries {
            let host_entry = host_entry.map_err(|e| KernelError::Invariant(e.to_string()))?;
            if host_entry
                .file_type()
                .map_err(|e| KernelError::Invariant(e.to_string()))?
                != EntryKind::Directory
            {
                continue;
            }
            let host_name = host_entry.file_name();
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
            let mut settled_files: Vec<(SystemTime, String)> = Vec::new();
            let file_entries = host_dir
                .entries()
                .map_err(|e| KernelError::Invariant(format!("enumerate host receipts: {e}")))?;
            for file_entry in file_entries {
                let file_entry = file_entry.map_err(|e| KernelError::Invariant(e.to_string()))?;
                if file_entry
                    .file_type()
                    .map_err(|e| KernelError::Invariant(e.to_string()))?
                    != EntryKind::File
                {
                    continue;
                }
                let file_name = file_entry.file_name();
                let Some(name_str) = file_name.to_str() else {
                    continue;
                };
                if is_stale_temp_receipt_file(name_str, current_pid) {
                    if host_dir.remove_child(Path::new(name_str)).is_ok() {
                        report.removed_temp_files += 1;
                    }
                    continue;
                }
                if !is_receipt_file_name(name_str) {
                    continue;
                }
                match read_bounded_receipt(&host_dir, name_str) {
                    Ok((stored, file))
                        if stored.version == 1
                            && stored.host_id == host_str
                            && is_settled(host_str, &stored.session_id, &stored.effect_id) =>
                    {
                        let mtime = file
                            .metadata()
                            .and_then(|m| m.modified())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        settled_files.push((mtime, name_str.to_owned()));
                    }
                    _ => {
                        report.kept_files += 1;
                    }
                }
            }
            // Sort oldest first (mtime ascending, filename tie-break) so newest N are retained.
            settled_files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let to_remove = settled_files.len().saturating_sub(retain_settled_per_host);
            for (_, name) in settled_files.iter().take(to_remove) {
                if host_dir.remove_child(Path::new(name)).is_ok() {
                    report.removed_files += 1;
                } else {
                    report.kept_files += 1;
                }
            }
            report.kept_files += settled_files.len().saturating_sub(to_remove);
        }
        Ok(report)
    }
}

#[async_trait]
impl PluginToolReceiptReader for ColdReceiptReader {
    async fn read_receipt(
        &self,
        query: &PluginToolReceiptQuery,
    ) -> rsi_agent_kernel::Result<Option<ToolResult>> {
        self.read_matching_blocking(query)
    }

    async fn release_settled(&self, session_id: &str, effect_id: &str) {
        self.release_settled_blocking(session_id, effect_id);
    }
}

/// Standing factory publishing [`ColdReceiptReader`] under [`PluginToolReceiptReaderContract`]
/// independently of plugin-host activation or Node runtime availability.
#[derive(Clone, Debug)]
pub struct PluginReceiptsFactory {
    state_root: PathBuf,
}

impl PluginReceiptsFactory {
    /// Creates a standing cold-receipt recovery factory rooted at `{state}`.
    #[must_use]
    pub fn new(state_root: impl Into<PathBuf>) -> Self {
        Self {
            state_root: state_root.into(),
        }
    }
}

#[async_trait]
impl PluginFactory for PluginReceiptsFactory {
    fn prepare(&self, _desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::with_state(
            ConfigValue::Null,
            (),
            std::mem::size_of::<PathBuf>() + self.state_root.as_os_str().len(),
        ))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let reader = Arc::new(ColdReceiptReader::new(self.state_root.clone()));
        let sweep_reader = Arc::clone(&reader);
        let _ = plan
            .context()
            .runtime()
            .execution()
            .prepare(move || {
                let _ = sweep_reader.sweep_stale_temp_files();
            })
            .await;
        let supply = plan
            .context()
            .provide_local::<PluginToolReceiptReaderContract>(reader)?;
        plan.defer(
            "retire standing rsi.plugin.receipts reader",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{EffectId, SessionId, TurnId};
    use serde_json::json;

    fn sample_identity(call: &str) -> ToolResultIdentity {
        ToolResultIdentity::new("owner-1", "inv-1", call, "a".repeat(64)).unwrap()
    }

    fn sample_result(text: &str) -> ToolResult {
        ToolResult::new(json!({ "text": text }), vec![], false).unwrap()
    }

    #[tokio::test]
    async fn roundtrip_registration_match_and_host_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let store_a = Arc::new(ColdReceiptStore::new(dir.path(), "host-a").unwrap());
        let store_b = Arc::new(ColdReceiptStore::new(dir.path(), "host-b").unwrap());

        let sess = SessionId::new("sess-1").unwrap();
        let turn = TurnId::new("turn-1").unwrap();
        let eff_1 = EffectId::new("eff-1").unwrap();
        let eff_2 = EffectId::new("eff-2").unwrap();
        let id_1 = sample_identity("call-1");
        let id_2 = sample_identity("call-2");

        let sink_a = store_a.registration_sink("pkg.tool").unwrap();
        sink_a
            .record(sess.as_str(), eff_1.as_str(), &id_1, &sample_result("ok-a"))
            .await
            .unwrap();
        store_b
            .unregistered_sink()
            .record(sess.as_str(), eff_2.as_str(), &id_2, &sample_result("ok-b"))
            .await
            .unwrap();

        let reader = ColdReceiptReader::new(dir.path());
        let query_ok = PluginToolReceiptQuery {
            session_id: sess.clone(),
            turn_id: turn.clone(),
            effect_id: eff_1.clone(),
            name: "demo_tool".into(),
            identity: id_1.clone(),
            application_registration: Some(("owner-1".into(), "pkg.tool".into())),
        };
        let recovered = reader.read_receipt(&query_ok).await.unwrap().unwrap();
        assert_eq!(recovered, sample_result("ok-a"));

        // Mismatched registration is refused (returns None rather than replaying wrong impl)
        let query_wrong_reg = PluginToolReceiptQuery {
            application_registration: Some(("owner-1".into(), "other.tool".into())),
            ..query_ok.clone()
        };
        assert!(
            reader
                .read_receipt(&query_wrong_reg)
                .await
                .unwrap()
                .is_none()
        );

        // Safe GC deletes settled eff-2 while strictly preserving unsettled eff-1
        let report = reader
            .prune_settled(0, |host, s, e| {
                host == "host-b" && s == sess.as_str() && e == eff_2.as_str()
            })
            .unwrap();
        assert_eq!(report.removed_files, 1);
        assert_eq!(report.kept_files, 1);
        assert!(reader.read_receipt(&query_ok).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn corrupt_receipt_returns_invariant_error_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let store = ColdReceiptStore::new(dir.path(), "default").unwrap();
        let sess = SessionId::new("sess-corrupt").unwrap();
        let turn = TurnId::new("turn-corrupt").unwrap();
        let eff = EffectId::new("eff-corrupt").unwrap();
        let id = sample_identity("call-corrupt");
        store
            .write_blocking(sess.as_str(), eff.as_str(), None, &id, &sample_result("v"))
            .unwrap();

        let file = dir
            .path()
            .join("plugin-receipts/default")
            .join(receipt_file_name(sess.as_str(), eff.as_str()));
        std::fs::write(&file, b"{corrupt json").unwrap();

        let reader = ColdReceiptReader::new(dir.path());
        let err = reader
            .read_receipt(&PluginToolReceiptQuery {
                session_id: sess,
                turn_id: turn,
                effect_id: eff,
                name: "demo_tool".into(),
                identity: id,
                application_registration: None,
            })
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("corrupt cold tool receipt"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn prune_retains_newest_by_mtime_and_sweeps_stale_tmp_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = ColdReceiptStore::new(dir.path(), "default").unwrap();
        let sess = SessionId::new("sess-gc").unwrap();
        let turn = TurnId::new("turn-gc").unwrap();

        let eff_old = EffectId::new("eff-zzz-old").unwrap();
        let eff_new = EffectId::new("eff-aaa-new").unwrap();
        let id_old = sample_identity("call-old");
        let id_new = sample_identity("call-new");
        store
            .write_blocking(
                sess.as_str(),
                eff_old.as_str(),
                None,
                &id_old,
                &sample_result("old"),
            )
            .unwrap();
        let host_dir = dir.path().join("plugin-receipts/default");
        let old_receipt = host_dir.join(receipt_file_name(sess.as_str(), eff_old.as_str()));
        std::fs::File::options()
            .write(true)
            .open(&old_receipt)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        let unrelated = host_dir.join("unrelated.json");
        std::fs::copy(&old_receipt, &unrelated).unwrap();
        store
            .write_blocking(
                sess.as_str(),
                eff_new.as_str(),
                None,
                &id_new,
                &sample_result("new"),
            )
            .unwrap();

        let dead_pid = std::process::id().wrapping_add(99_999);
        let stale_tmp = host_dir.join(format!(".tmp-{dead_pid}-1.json"));
        let live_tmp = host_dir.join(format!(".tmp-{}-1.json", std::process::id()));
        std::fs::write(&stale_tmp, b"partial").unwrap();
        std::fs::write(&live_tmp, b"active").unwrap();

        let reader = ColdReceiptReader::new(dir.path());
        let report = reader.prune_settled(1, |_, _, _| true).unwrap();
        assert!(
            unrelated.exists(),
            "a copy with a non-receipt name is unrelated"
        );
        assert_eq!(report.removed_files, 1);
        assert_eq!(report.removed_temp_files, 1);
        assert_eq!(report.kept_files, 1);
        assert!(
            !stale_tmp.exists(),
            "stale foreign-PID tmp file must be swept"
        );
        assert!(
            live_tmp.exists(),
            "current-PID active tmp file must not be swept"
        );

        // Oldest receipt was removed; newest receipt was retained!
        assert!(
            reader
                .read_receipt(&PluginToolReceiptQuery {
                    session_id: sess.clone(),
                    turn_id: turn.clone(),
                    effect_id: eff_old,
                    name: "demo".into(),
                    identity: id_old,
                    application_registration: None,
                })
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            reader
                .read_receipt(&PluginToolReceiptQuery {
                    session_id: sess.clone(),
                    turn_id: turn,
                    effect_id: eff_new.clone(),
                    name: "demo".into(),
                    identity: id_new,
                    application_registration: None,
                })
                .await
                .unwrap()
                .is_some()
        );

        // release_settled deletes the exact remaining receipt immediately.
        reader
            .release_settled(sess.as_str(), eff_new.as_str())
            .await;
        assert!(
            !host_dir
                .join(receipt_file_name(sess.as_str(), eff_new.as_str()))
                .exists()
        );
    }
}
