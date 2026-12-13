//! Workspace-local `.rsi/plugins/` discovery, content-hashed Settings approval,
//! delivery-time single-read closure verification, and two-phase graduation.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod api;
mod fs_ops;

pub use api::{ConfigurationAdmission, WorkspacePluginsApi, WorkspacePluginsFactory};

use rsi_files_native_fs::EntryKind;
use rsi_session_surfaces_api::{PublishedSurface, SandboxCapability, SurfaceSlot};
use rsi_settings_protocol::{SettingsError, SettingsScope, SettingsSpec, ValidateWith};
use rsi_ui_protocol::digest_valid;
pub use rsi_workspace_plugins_api::{
    DiscoveredWorkspacePlugin, GraduateSurfaceReceipt, GraduateSurfaceRequest,
    ListWorkspacePluginsRequest, LoadWorkspacePluginRequest, LoadedWorkspacePlugin,
    MAXIMUM_DISCOVERED_PLUGINS, MAXIMUM_FILES_PER_PLUGIN, MAXIMUM_LIST_RESPONSE_BYTES,
    MAXIMUM_SCAN_TOTAL_BYTES, MAXIMUM_VISITED_PLUGIN_DENTRIES, PluginApprovalState,
    SetWorkspacePluginApprovalRequest, WorkspacePluginApprovalReceipt, WorkspacePluginDomainError,
    WorkspacePluginKind, WorkspacePluginManifest, WorkspacePluginsListReply,
    compute_closure_sha256, plugin_id_valid,
};
use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex},
};

/// Registered Settings namespace owning workspace plugin content-hash approvals.
pub const NAMESPACE: &str = "rsi.workspace-plugins";

fn settings_unavailable(error: SettingsError) -> WorkspacePluginDomainError {
    WorkspacePluginDomainError {
        code: "settings_unavailable".into(),
        message: error.to_string(),
        content_sha256: None,
    }
}

/// Durable Settings record for `(WorkspaceId, ExecutionLocation::Local, PluginId)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedPluginEntry {
    /// Approved 64-hex `ContentSha256` closure digest.
    pub content_sha256: String,
    /// Approved Host RPC capability set.
    #[serde(default)]
    pub capabilities: Vec<SandboxCapability>,
    /// Whether this approved plugin is currently enabled for mounting.
    pub enabled: bool,
}

/// Complete `rsi.workspace-plugins` Settings section.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePluginsSettings {
    /// Map keyed by `<workspace_id>:local:<plugin_id>`.
    #[serde(default)]
    pub approvals: BTreeMap<String, ApprovedPluginEntry>,
}

impl WorkspacePluginsSettings {
    /// Validates all keys, SHA-256 digests, and capability sets.
    pub fn validate(&self) -> rsi_settings_protocol::Result<()> {
        if self.approvals.len() > 2048 {
            return Err(SettingsError::InvalidInput(
                "too many workspace plugin approval records".into(),
            ));
        }
        for (key, entry) in &self.approvals {
            let parts: Vec<&str> = key.split(':').collect();
            if parts.len() != 3
                || WorkspaceId::parse(parts[0]).is_err()
                || parts[1] != "local"
                || !plugin_id_valid(parts[2])
            {
                return Err(SettingsError::InvalidInput(format!(
                    "invalid workspace plugin approval key `{key}`"
                )));
            }
            if !digest_valid(&entry.content_sha256) {
                return Err(SettingsError::InvalidInput(
                    "invalid content_sha256 in workspace plugin approval".into(),
                ));
            }
            let mut seen = BTreeSet::new();
            for cap in &entry.capabilities {
                if !seen.insert(*cap) {
                    return Err(SettingsError::InvalidInput(
                        "duplicate capability in workspace plugin approval".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Builds the canonical Settings approval key `<workspace_id>:local:<plugin_id>`.
#[must_use]
pub fn approval_key(workspace_id: &WorkspaceId, plugin_id: &str) -> String {
    format!("{}:local:{plugin_id}", workspace_id.as_str())
}

/// Constructs the `SettingsSpec` registered under `rsi.workspace-plugins`.
#[must_use]
pub fn settings_spec() -> SettingsSpec {
    SettingsSpec {
        namespace: NAMESPACE.into(),
        defaults: serde_json::to_value(WorkspacePluginsSettings::default())
            .expect("serializable default settings"),
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            schema: json!({
                "type": "object",
                "required": ["approvals"],
                "additionalProperties": false,
                "properties": {
                    "approvals": {
                        "type": "object",
                        "additionalProperties": {
                            "type": "object",
                            "required": ["content_sha256", "enabled"],
                            "additionalProperties": false,
                            "properties": {
                                "content_sha256": { "type": "string" },
                                "capabilities": {
                                    "type": "array",
                                    "items": {
                                        "type": "string",
                                        "enum": ["prefill_prompt", "open_diff", "copy_text", "workspace_read_text"]
                                    }
                                },
                                "enabled": { "type": "boolean" }
                            }
                        }
                    }
                }
            }),
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: "Owner-approved content hashes and capability grants for Local workspace .rsi/plugins packages.".into(),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(|value: &Value| {
            let parsed = WorkspacePluginsSettings::deserialize(value)
                .map_err(|e| SettingsError::InvalidInput(e.to_string()))?;
            parsed.validate()
        })),
    }
}

/// Domain owner coordinating `.rsi/plugins/` discovery, delivery-time verification,
/// Settings CAS approval, and serialized per-workspace two-phase graduation.
#[derive(Debug)]
pub struct WorkspacePlugins {
    settings_scope: Arc<dyn SettingsScope>,
    workspace_locks: Mutex<BTreeMap<WorkspaceId, Arc<tokio::sync::Mutex<()>>>>,
    verified_cache: fs_ops::VerifiedClosureCache,
}

impl WorkspacePlugins {
    /// Creates a new `WorkspacePlugins` owner bound to an active `rsi.workspace-plugins` `SettingsScope`.
    #[must_use]
    pub fn new(settings_scope: Arc<dyn SettingsScope>) -> Self {
        Self {
            settings_scope,
            workspace_locks: Mutex::new(BTreeMap::new()),
            verified_cache: fs_ops::VerifiedClosureCache::default(),
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn verified_cache_stats(&self) -> (u64, u64, usize) {
        self.verified_cache.stats()
    }

    fn workspace_graduation_lock(&self, workspace_id: &WorkspaceId) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .workspace_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() >= 256 && !map.contains_key(workspace_id) {
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        Arc::clone(
            map.entry(workspace_id.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    fn current_settings(&self) -> Result<WorkspacePluginsSettings, WorkspacePluginDomainError> {
        let snap = self.settings_scope.get().map_err(settings_unavailable)?;
        WorkspacePluginsSettings::deserialize(&*snap.value).map_err(|e| {
            WorkspacePluginDomainError {
                code: "settings_corrupt".into(),
                message: e.to_string(),
                content_sha256: None,
            }
        })
    }

    async fn mutate_approval(
        &self,
        workspace_id: &WorkspaceId,
        plugin_id: &str,
        entry: Option<ApprovedPluginEntry>,
    ) -> Result<(), WorkspacePluginDomainError> {
        let key = approval_key(workspace_id, plugin_id);
        for _attempt in 0..8 {
            let (ver, raw_opt) = self.settings_scope.user_value(None).await.map_err(|e| {
                WorkspacePluginDomainError {
                    code: "settings_unavailable".into(),
                    message: e.to_string(),
                    content_sha256: None,
                }
            })?;
            let mut section: WorkspacePluginsSettings = match raw_opt {
                Some(v) => serde_json::from_value(v).unwrap_or_default(),
                None => WorkspacePluginsSettings::default(),
            };
            match &entry {
                Some(next_entry) => {
                    section.approvals.insert(key.clone(), next_entry.clone());
                }
                None => {
                    section.approvals.remove(&key);
                }
            }
            let next_val = serde_json::to_value(&section).expect("serializable approvals");
            match self.settings_scope.replace(ver.revision, next_val).await {
                Ok(_) => return Ok(()),
                Err(SettingsError::Conflict { .. }) => continue,
                Err(err) => {
                    return Err(WorkspacePluginDomainError {
                        code: "settings_write_failed".into(),
                        message: err.to_string(),
                        content_sha256: None,
                    });
                }
            }
        }
        Err(WorkspacePluginDomainError {
            code: "settings_conflict".into(),
            message: "concurrent Settings updates exhausted retry budget".into(),
            content_sha256: None,
        })
    }

    /// Inert bounded discovery of `<workspace_root>/.rsi/plugins/` (`<= 32` plugins, `<= 4 MiB` total scan bytes),
    /// returning verified inline `loaded` payloads for `Approved` entries in the same single-read pass (`S2`).
    pub fn list_local_sync(
        &self,
        workspace_id: &WorkspaceId,
        workspace_root: &Path,
    ) -> Result<WorkspacePluginsListReply, WorkspacePluginDomainError> {
        let settings = self.current_settings()?;
        let Some(plugins_dir) = fs_ops::open_existing_plugins_dir(workspace_root)? else {
            return Ok(WorkspacePluginsListReply {
                workspace_id: workspace_id.clone(),
                supported_location: true,
                truncated: false,
                plugins: Vec::new(),
            });
        };
        let _ = fs_ops::recover_interrupted_backups(&plugins_dir);
        let (candidates, truncated) = fs_ops::list_plugin_dir_candidates(&plugins_dir)?;
        let mut scan_budget = MAXIMUM_SCAN_TOTAL_BYTES;
        let mut discovered = Vec::with_capacity(candidates.len());

        for (name, kind) in candidates {
            if !plugin_id_valid(&name) || kind != EntryKind::Directory {
                discovered.push(DiscoveredWorkspacePlugin {
                    plugin_id: name.clone(),
                    title: name,
                    slot: SurfaceSlot::RightDockTab,
                    kind: WorkspacePluginKind::Declarative,
                    content_sha256: None,
                    declared_capabilities: Vec::new(),
                    approval_state: PluginApprovalState::Invalid,
                    diagnostic: Some(if kind != EntryKind::Directory {
                        "entry in .rsi/plugins must be a regular non-symlink directory".into()
                    } else {
                        "invalid plugin directory identifier".into()
                    }),
                    loaded: None,
                });
                continue;
            }
            match fs_ops::read_single_plugin_from_handle(
                &plugins_dir,
                &name,
                &mut scan_budget,
                Some(&self.verified_cache),
            ) {
                Ok(verified) => {
                    let key = approval_key(workspace_id, &name);
                    let approval_state = match settings.approvals.get(&key) {
                        Some(approved) if !approved.enabled => PluginApprovalState::Disabled,
                        Some(approved)
                            if approved.content_sha256 == verified.content_sha256
                                && approved.capabilities == verified.manifest.capabilities =>
                        {
                            PluginApprovalState::Approved
                        }
                        _ => PluginApprovalState::ApprovalRequired,
                    };
                    let loaded = (approval_state == PluginApprovalState::Approved).then(|| {
                        LoadedWorkspacePlugin {
                            workspace_id: workspace_id.clone(),
                            plugin_id: name.clone(),
                            content_sha256: verified.content_sha256.clone(),
                            slot: verified.manifest.slot,
                            payload: verified.payload,
                        }
                    });
                    discovered.push(DiscoveredWorkspacePlugin {
                        plugin_id: name,
                        title: verified.manifest.title,
                        slot: verified.manifest.slot,
                        kind: verified.manifest.kind,
                        content_sha256: Some(verified.content_sha256),
                        declared_capabilities: verified.manifest.capabilities,
                        approval_state,
                        diagnostic: None,
                        loaded,
                    });
                }
                Err(err) => {
                    if err.code == "scan_budget_exceeded" {
                        return Err(err);
                    }
                    discovered.push(DiscoveredWorkspacePlugin {
                        plugin_id: name.clone(),
                        title: name,
                        slot: SurfaceSlot::RightDockTab,
                        kind: WorkspacePluginKind::Declarative,
                        content_sha256: None,
                        declared_capabilities: Vec::new(),
                        approval_state: PluginApprovalState::Invalid,
                        diagnostic: Some(err.message),
                        loaded: None,
                    });
                }
            }
        }

        Ok(WorkspacePluginsListReply {
            workspace_id: workspace_id.clone(),
            supported_location: true,
            truncated,
            plugins: discovered,
        })
    }

    /// Delivery-time single-read verification: opens `<plugin_id>` no-follow, reads all
    /// files into memory once, computes `ContentSha256`, verifies Settings approval, and returns
    /// those exact in-memory buffers without re-reading disk.
    pub fn load_verified_sync(
        &self,
        workspace_id: &WorkspaceId,
        workspace_root: &Path,
        plugin_id: &str,
    ) -> Result<LoadedWorkspacePlugin, WorkspacePluginDomainError> {
        let settings = self.current_settings()?;
        let Some(plugins_dir) = fs_ops::open_existing_plugins_dir(workspace_root)? else {
            return Err(WorkspacePluginDomainError {
                code: "not_found".into(),
                message: format!("workspace plugin `{plugin_id}` not found"),
                content_sha256: None,
            });
        };
        let _ = fs_ops::recover_interrupted_backups(&plugins_dir);
        let mut budget = MAXIMUM_SCAN_TOTAL_BYTES;
        let verified = fs_ops::read_single_plugin_from_handle(
            &plugins_dir,
            plugin_id,
            &mut budget,
            Some(&self.verified_cache),
        )?;
        let key = approval_key(workspace_id, plugin_id);
        match settings.approvals.get(&key) {
            Some(approved) if !approved.enabled => Err(WorkspacePluginDomainError {
                code: "plugin_disabled".into(),
                message: format!("workspace plugin `{plugin_id}` is disabled"),
                content_sha256: Some(verified.content_sha256),
            }),
            Some(approved)
                if approved.content_sha256 == verified.content_sha256
                    && approved.capabilities == verified.manifest.capabilities =>
            {
                Ok(LoadedWorkspacePlugin {
                    workspace_id: workspace_id.clone(),
                    plugin_id: plugin_id.to_owned(),
                    content_sha256: verified.content_sha256,
                    slot: verified.manifest.slot,
                    payload: verified.payload,
                })
            }
            _ => Err(WorkspacePluginDomainError {
                code: "approval_required".into(),
                message: format!(
                    "workspace plugin `{plugin_id}` requires owner approval for its current ContentSha256"
                ),
                content_sha256: Some(verified.content_sha256),
            }),
        }
    }

    /// Verifies on-disk `ContentSha256` against `expected_content_sha256` (when enabling), or removes
    /// the stored approval entry (`req.remove == true`), and commits Settings CAS.
    pub async fn set_approval(
        &self,
        workspace_id: &WorkspaceId,
        workspace_root: &Path,
        req: &SetWorkspacePluginApprovalRequest,
    ) -> Result<WorkspacePluginApprovalReceipt, WorkspacePluginDomainError> {
        if req.remove {
            self.mutate_approval(workspace_id, &req.plugin_id, None)
                .await?;
            return Ok(WorkspacePluginApprovalReceipt {
                workspace_id: workspace_id.clone(),
                plugin_id: req.plugin_id.clone(),
                content_sha256: String::new(),
                enabled: false,
                removed: true,
            });
        }

        let root_buf = workspace_root.to_path_buf();
        let pid = req.plugin_id.clone();
        let expected_sha = req.expected_content_sha256.clone();
        let enabled = req.enabled;

        let entry = if enabled {
            let cache = self.verified_cache.clone();
            let verified = tokio::task::spawn_blocking(move || {
                let Some(plugins_dir) = fs_ops::open_existing_plugins_dir(&root_buf)? else {
                    return Err(WorkspacePluginDomainError {
                        code: "not_found".into(),
                        message: format!("workspace plugin `{pid}` not found"),
                        content_sha256: None,
                    });
                };
                let _ = fs_ops::recover_interrupted_backups(&plugins_dir);
                let mut budget = MAXIMUM_SCAN_TOTAL_BYTES;
                fs_ops::read_single_plugin_from_handle(&plugins_dir, &pid, &mut budget, Some(&cache))
            })
            .await
            .map_err(|e| WorkspacePluginDomainError {
                code: "worker_failed".into(),
                message: e.to_string(),
                content_sha256: None,
            })??;
            if verified.content_sha256 != expected_sha {
                return Err(WorkspacePluginDomainError {
                    code: "content_sha256_mismatch".into(),
                    message: format!(
                        "plugin `{}` changed on disk before approval (expected {}, actual {})",
                        req.plugin_id, expected_sha, verified.content_sha256
                    ),
                    content_sha256: Some(verified.content_sha256),
                });
            }
            ApprovedPluginEntry {
                content_sha256: verified.content_sha256,
                capabilities: verified.manifest.capabilities,
                enabled: true,
            }
        } else {
            let existing_caps = self
                .current_settings()
                .ok()
                .and_then(|s| {
                    s.approvals
                        .get(&approval_key(workspace_id, &req.plugin_id))
                        .map(|e| e.capabilities.clone())
                })
                .unwrap_or_default();
            ApprovedPluginEntry {
                content_sha256: expected_sha.clone(),
                capabilities: existing_caps,
                enabled: false,
            }
        };

        let committed_sha = entry.content_sha256.clone();
        self.mutate_approval(workspace_id, &req.plugin_id, Some(entry))
            .await?;
        Ok(WorkspacePluginApprovalReceipt {
            workspace_id: workspace_id.clone(),
            plugin_id: req.plugin_id.clone(),
            content_sha256: committed_sha,
            enabled,
            removed: false,
        })
    }

    /// Performs serialized two-phase graduation (`.tmp-stage-<nonce>` atomic publish + Settings CAS).
    pub async fn graduate_surface(
        &self,
        workspace_id: &WorkspaceId,
        workspace_root: &Path,
        plugin_id: &str,
        surface: PublishedSurface,
        overwrite: bool,
    ) -> Result<GraduateSurfaceReceipt, WorkspacePluginDomainError> {
        let ws_lock = self.workspace_graduation_lock(workspace_id);
        let _guard = ws_lock.lock().await;

        let root_buf = workspace_root.to_path_buf();
        let pid = plugin_id.to_owned();
        let slot = surface.slot;
        let cache = self.verified_cache.clone();
        let (content_sha256, capabilities) = tokio::task::spawn_blocking(move || {
            fs_ops::stage_and_publish_graduated_plugin(
                &root_buf,
                &pid,
                &surface,
                overwrite,
                Some(&cache),
            )
        })
        .await
        .map_err(|e| WorkspacePluginDomainError {
            code: "worker_failed".into(),
            message: e.to_string(),
            content_sha256: None,
        })??;

        self.mutate_approval(
            workspace_id,
            plugin_id,
            Some(ApprovedPluginEntry {
                content_sha256: content_sha256.clone(),
                capabilities,
                enabled: true,
            }),
        )
        .await?;

        Ok(GraduateSurfaceReceipt {
            workspace_id: workspace_id.clone(),
            plugin_id: plugin_id.to_owned(),
            content_sha256,
            slot,
        })
    }
}
