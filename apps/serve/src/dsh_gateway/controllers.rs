//! Native Rust Typert unary & stream controllers for all DSH `0.2.3-alpha.3` namespaces:
//! `session/*`, `workspace/*`, `terminal/*`, `commands/*`, `skills/*`, `settings/*`,
//! `credentials/*`, `llm/*`, `agentPresets/*`, `permissionPresets/*`, `pluginMarket/*`,
//! `pluginManager/*`, `pluginEvents/*`, `remoteAccess/*`, `sessionStatus/*`, `job/*`, `schedule/*`, etc.

use super::{
    boot_graph::BootAssets,
    history::{SessionHistoryRuntime, now_ms},
    mux::{BoxJsonStream, EventHub, RemoteError, StreamOpener, random_uuid_v4},
    workspace_files::{StagedUploadKind, WorkspaceFileRuntime},
};
use async_stream::stream;
use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use rsi_agent_session_protocol::{
    AgentCancelCause, AgentPresetId, CancelReason, DomainRequestId, ForkPoint, ForkTurnSelection,
    MessageAttribution, MessageDelivery, MessageId, ModelSelection, QueueMutation,
    QueueMutationRequest, QueueOperationId, QueueSlot, SessionId,
};
use rsi_agent_turn_protocol::CancelTarget;
use rsi_ai_protocol::{LanguageModels, ModelRef, ReasoningEffortId};
use rsi_api_protocol::CallOrigin;
use rsi_credentials_protocol::{
    CredentialAvailability, CredentialRef, CredentialsAdminContract, CredentialsStatusContract,
    SecretValue,
};
use rsi_meta::Context;
use rsi_navigation::{ArchiveIntent, ArchiveOutcome, Navigation};
use rsi_session_protocol::{
    AgentSettingsSource, BlankSession, DraftClaim, ForkDraft, SelectSessionModel, SessionError,
    SessionIngress, SessionInput, SubmissionOrigin, SubmitInput, ValidatedSessionInput,
    terminal::{
        AttachmentLease, Operation as PtyOperation, Phase as PtyPhase, Reply as PtyReply,
        Request as PtyRequest, Size as PtySize, Terminal as PtyTerminal,
    },
};
use rsi_settings_protocol::{SettingsAccessContract, SettingsContract};
use rsi_workspace_protocol::{WorkspaceError, WorkspaceId, WorkspaceIngress, WorkspaceName};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

/// Optional lifecycle bridge for lazily activating/deactivating `CordisPluginSidecar`
/// when third-party Cordis bundles are installed or enabled (`0 -> 1 -> 0` `node.exe`).
#[async_trait]
pub(crate) trait SidecarPluginBridge: std::fmt::Debug + Send + Sync + 'static {
    async fn forward_unary(
        &self,
        endpoint: &str,
        args: &Value,
        caller: &CallOrigin,
    ) -> Result<Option<Value>, RemoteError>;
}

#[derive(Debug)]
struct TerminalEntry {
    key: String,
    native_id: String,
    info: Value,
    screen_tail: String,
    sequence: u64,
    lease: Option<Box<dyn AttachmentLease>>,
}

#[derive(Debug, Default)]
struct TerminalRegistry {
    by_session: Mutex<HashMap<String, HashMap<String, TerminalEntry>>>,
    roster_tx: Option<broadcast::Sender<String>>,
}

impl TerminalRegistry {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(128);
        Self {
            by_session: Mutex::new(HashMap::new()),
            roster_tx: Some(tx),
        }
    }

    fn notify(&self, session_id: &str) {
        if let Some(tx) = &self.roster_tx {
            let _ = tx.send(session_id.to_owned());
        }
    }

    fn list_session(&self, session_id: &str) -> Vec<Value> {
        let guard = self
            .by_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(map) = guard.get(session_id) else {
            return Vec::new();
        };
        map.values().map(|e| e.info.clone()).collect()
    }
}

#[derive(Debug)]
struct InMemorySettings {
    revisions: HashMap<String, u64>,
    values: HashMap<String, Value>,
    credentials: HashMap<String, String>,
}

impl Default for InMemorySettings {
    fn default() -> Self {
        let mut values = HashMap::new();
        values.insert(
            "ui-theme".into(),
            json!({
                "preference": "system",
                "fontSize": 14,
                "codeFontSize": 11,
                "terminalFontSize": 13,
                "textFontFamily": "",
                "codeFontFamily": "",
                "terminalFontFamily": "",
            }),
        );
        values.insert("locale".into(), json!({ "language": "auto" }));
        values.insert(
            "ui-chat".into(),
            json!({
                "sendBehavior": "enter",
                "stickyUserHeader": true,
                "followLatestOutput": true,
            }),
        );
        values.insert(
            "ui-conversation".into(),
            json!({
                "expandThinking": false,
                "expandAllToolCalls": false,
            }),
        );
        values.insert(
            "agent-loop".into(),
            json!({
                "maxParallelToolCalls": 8,
            }),
        );
        values.insert(
            "llm".into(),
            json!({
                "providers": {
                    "deepseek": {
                        "apiKeyEnv": "DEEPSEEK_API_KEY",
                        "baseUrl": "https://api.deepseek.com",
                    }
                }
            }),
        );
        values.insert(
            "session-log-deepseek".into(),
            json!({
                "enabled": false,
                "maxBytes": 8 * 1024 * 1024,
            }),
        );
        Self {
            revisions: HashMap::new(),
            values,
            credentials: HashMap::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct GatewayControllers {
    pub context: Context,
    pub boot_assets: Option<Arc<BootAssets>>,
    pub event_hub: Arc<EventHub>,
    pub workspace_files: Arc<WorkspaceFileRuntime>,
    pub history: Arc<SessionHistoryRuntime>,
    pub ingress: Arc<dyn SessionIngress>,
    pub workspaces: Arc<dyn WorkspaceIngress>,
    pub navigation: Arc<Navigation>,
    pub models: Option<Arc<dyn LanguageModels>>,
    pub defaults: Option<Arc<dyn AgentSettingsSource>>,
    pub default_cwd: PathBuf,
    pub sidecar: RwLock<Option<Arc<dyn SidecarPluginBridge>>>,
    pub profile_dir: RwLock<Option<PathBuf>>,
    terminals: TerminalRegistry,
    ui_settings: Mutex<InMemorySettings>,
    feedback: Mutex<HashMap<String, Value>>,
}

impl GatewayControllers {
    #[expect(clippy::too_many_arguments, reason = "Direct composition of gateway services")]
    pub fn new(
        context: Context,
        boot_assets: Option<Arc<BootAssets>>,
        event_hub: Arc<EventHub>,
        workspace_files: Arc<WorkspaceFileRuntime>,
        history: Arc<SessionHistoryRuntime>,
        ingress: Arc<dyn SessionIngress>,
        workspaces: Arc<dyn WorkspaceIngress>,
        navigation: Arc<Navigation>,
        models: Option<Arc<dyn LanguageModels>>,
        defaults: Option<Arc<dyn AgentSettingsSource>>,
        default_cwd: PathBuf,
    ) -> Arc<Self> {
        Arc::new(Self {
            context,
            boot_assets,
            event_hub,
            workspace_files,
            history,
            ingress,
            workspaces,
            navigation,
            models,
            defaults,
            default_cwd,
            sidecar: RwLock::new(None),
            profile_dir: RwLock::new(None),
            terminals: TerminalRegistry::new(),
            ui_settings: Mutex::new(InMemorySettings::default()),
            feedback: Mutex::new(HashMap::new()),
        })
    }

    pub fn set_sidecar(&self, bridge: Option<Arc<dyn SidecarPluginBridge>>) {
        *self
            .sidecar
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = bridge;
    }

    pub fn set_profile_dir(&self, dir: PathBuf) {
        *self
            .profile_dir
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir);
    }

    /// Dispatches unary RPCs returning JSON, or `workspaceFiles/readBytes` returning `(Value, Option<Vec<u8>>)`.
    #[allow(clippy::too_many_lines)]
    pub async fn dispatch_unary(
        self: &Arc<Self>,
        endpoint: &str,
        args: &Value,
        caller: &CallOrigin,
        stop: CancellationToken,
    ) -> Result<(Value, Option<Vec<u8>>), RemoteError> {
        // Special binary-returning endpoint:
        if endpoint == "workspaceFiles/readBytes" {
            let scope_id = extract_scope_session_id(args)?;
            let path = arg_str(args, 1, "path")?;
            let opts = args.get("options").or_else(|| args.get(2));
            let (meta, raw_bytes) = self
                .workspace_files
                .read_bytes(caller, &scope_id, &path, opts)
                .await?;
            return Ok((meta, Some(raw_bytes)));
        }

        let sidecar = self
            .sidecar
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(bridge) = &sidecar
            && (endpoint.starts_with("pluginManager/") || endpoint.starts_with("pluginMarket/"))
            && let Some(forwarded) = bridge.forward_unary(endpoint, args, caller).await?
        {
            return Ok((forwarded, None));
        }

        let req_obj = unwrap_request_obj(args);

        let val = match endpoint {
            // ── session/* ──
            "session/list" => self.history.list_sessions(caller).await?,
            "session/search" => {
                let query = req_field_str(args, "query")?;
                self.history.search_sessions(caller, &query).await?
            }
            "session/create" => self.session_create(caller, Some(req_obj)).await?,
            "session/prompt" => self.session_prompt(caller, Some(req_obj)).await?,
            "session/cancel" => self.session_cancel(caller, Some(req_obj)).await?,
            "session/selectModel" => self.session_select_model(caller, Some(req_obj)).await?,
            "session/initializeDefaultModel" => Value::Null,
            "session/modelCatalog" => self.session_model_catalog().await?,
            "session/canOpenWorkspacePath" => json!(true),
            "session/openWorkspacePath" => {
                let path = req_field_str(args, "path")?;
                let reveal = req_obj.get("action").and_then(Value::as_str) == Some("reveal");
                super::workspace_files::open_host_path(Path::new(&path), reveal).await?;
                json!({ "opened": true })
            }
            "session/workspacePathApplications" => json!([]),
            "session/rename" => {
                let sid = req_field_str(args, "sessionId")?;
                let title = req_field_str(args, "title")?;
                self.history.rename_session(caller, &sid, &title).await?
            }
            "session/fork" => self.session_fork(caller, Some(req_obj)).await?,
            "session/attachment" => self.history.read_attachment_base64(req_obj)?,
            "session/updateQueue" => self.session_update_queue(caller, Some(req_obj)).await?,
            "session/page" | "session/events" => self.history.events_page(caller, req_obj).await?,
            "session/projections" => {
                let sid = req_field_str(args, "sessionId")?;
                self.history.projections_snapshot(caller, &sid).await?
            }
            "session/state" => {
                let sid = req_field_str(args, "sessionId")?;
                self.history.read_state(caller, &sid).await?
            }
            "session/wait" => self.history.wait_session(caller, req_obj, stop).await?,

            // ── workspace/* ──
            "workspace/initializeDefault" => self.workspace_initialize_default(caller).await?,
            "workspace/create" => {
                let path = req_field_str(args, "path")?;
                self.workspace_create(caller, Path::new(&path)).await?
            }
            "workspace/rename" => {
                let id = req_field_str(args, "workspaceId")?;
                let title = req_field_str(args, "title")?;
                self.workspace_rename(caller, &id, &title).await?
            }
            "workspace/delete" => {
                let id = req_field_str(args, "workspaceId")?;
                self.workspace_delete(caller, &id).await?
            }
            "workspace/insertBefore" => {
                let id = req_field_str(args, "workspaceId")?;
                let before = req_obj.get("beforeWorkspaceId").and_then(Value::as_str);
                self.workspace_insert_before(caller, &id, before).await?
            }
            "workspace/insertSessionBefore" => {
                let wid = req_field_str(args, "workspaceId")?;
                let sid = req_field_str(args, "sessionId")?;
                let before = req_obj.get("beforeSessionId").and_then(Value::as_str);
                self.workspace_insert_session_before(caller, &wid, &sid, before)
                    .await?
            }
            "workspace/archiveSession" => {
                let sid = req_field_str(args, "sessionId")?;
                let stop_act = req_obj
                    .get("stopActivity")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.workspace_archive(caller, &sid, stop_act).await?
            }
            "workspace/unarchiveSession" => {
                let sid = req_field_str(args, "sessionId")?;
                self.workspace_unarchive(caller, &sid).await?
            }
            "workspace/pinSession" => {
                let sid = req_field_str(args, "sessionId")?;
                self.workspace_set_pin(caller, &sid, true).await?
            }
            "workspace/unpinSession" => {
                let sid = req_field_str(args, "sessionId")?;
                self.workspace_set_pin(caller, &sid, false).await?
            }

            // ── workspaceFiles/*, fileUploads/*, fileReferences/*, directoryPicker/*, sessionReferenceResolver/* ──
            "workspaceFiles/stat" => {
                let sid = extract_scope_session_id(args)?;
                let path = arg_str(args, 1, "path")?;
                self.workspace_files.stat(caller, &sid, &path).await?
            }
            "workspaceFiles/read" => {
                let sid = extract_scope_session_id(args)?;
                let path = arg_str(args, 1, "path")?;
                let range = args.get("range").or_else(|| args.get(2));
                self.workspace_files
                    .read_text(caller, &sid, &path, range)
                    .await?
            }
            "workspaceFiles/list" => {
                let sid = extract_scope_session_id(args)?;
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .or_else(|| args.get(1).and_then(Value::as_str));
                self.workspace_files.list_dir(caller, &sid, path).await?
            }
            "workspaceFiles/search" => {
                let sid = extract_scope_session_id(args)?;
                let search_req = args
                    .get("request")
                    .or_else(|| args.get(1))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                self.workspace_files
                    .search(caller, &sid, &search_req)
                    .await?
            }
            "fileUploads/upload" => {
                let sid = extract_scope_session_id(args)?;
                let data_b64 = req_obj
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RemoteError::bad_request("missing upload data"))?;
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(data_b64)
                    .map_err(|_| RemoteError::bad_request("invalid base64 upload data"))?;
                let name = req_obj.get("name").and_then(Value::as_str);
                self.workspace_files
                    .stage_upload_bytes(&sid, name, None, Bytes::from(raw))?
            }
            "fileReferences/list" => {
                let sid = extract_scope_session_id(args)?;
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .or_else(|| args.get(1).and_then(Value::as_str))
                    .unwrap_or("");
                self.workspace_files
                    .list_file_references(caller, &sid, query)
                    .await?
            }
            "sessionReferenceResolver/candidates" => {
                let cur_sid = extract_scope_session_id(args).ok();
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .or_else(|| args.get(1).and_then(Value::as_str))
                    .unwrap_or("");
                self.history
                    .session_reference_candidates(caller, cur_sid.as_deref(), query)
                    .await?
            }
            "directoryPicker/list" => {
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .or_else(|| args.get(0).and_then(Value::as_str));
                self.workspace_files.directory_picker_list(path).await?
            }
            "directoryPicker/createDirectory" => {
                let parent = req_field_str(args, "path")
                    .or_else(|_| req_field_str(args, "parentPath"))?;
                let name = req_field_str(args, "name")?;
                self.workspace_files
                    .directory_picker_create(&parent, &name)
                    .await?
            }
            "directoryPicker/pick" => Value::Null,

            // ── terminal/* ──
            "terminal/environment" => {
                let sid = extract_scope_session_id(args)?;
                let cwd = self
                    .workspace_files
                    .resolve_session_cwd(caller, &sid)
                    .await
                    .unwrap_or_else(|_| self.default_cwd.clone());
                json!({
                    "cwd": cwd.to_string_lossy(),
                    "maxInputBytes": 65_536,
                    "maxBufferedBytes": 2 * 1024 * 1024,
                    "maxCols": 500,
                    "maxRows": 200,
                    "scrollback": 1000,
                })
            }
            "terminal/shells" => {
                let sid = extract_scope_session_id(args)?;
                self.terminal_shells(caller, &sid).await?
            }
            "terminal/list" => {
                let sid = extract_scope_session_id(args)?;
                Value::Array(self.terminals.list_session(&sid))
            }
            "terminal/create" => {
                let sid = extract_scope_session_id(args)?;
                let create_req = args
                    .get("request")
                    .or_else(|| args.get(1))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                self.terminal_create(caller, &sid, &create_req).await?
            }
            "terminal/rename" => {
                let sid = extract_scope_session_id(args)?;
                let tid = arg_str(args, 1, "id")?;
                let raw_title = arg_str(args, 2, "title")?;
                let title = raw_title.trim();
                if title.is_empty() || title.chars().count() > 120 {
                    return Err(RemoteError::bad_request("invalid terminal title"));
                }
                {
                    let mut guard = self
                        .terminals
                        .by_session
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let Some(entry) = guard.get_mut(&sid).and_then(|m| m.get_mut(&tid)) else {
                        return Err(RemoteError::new(
                            "terminal/unavailable",
                            "Terminal no longer exists in this Session",
                            json!({}),
                        ));
                    };
                    entry.info["title"] = json!(title);
                }
                self.terminals.notify(&sid);
                Value::Null
            }
            "terminal/close" => {
                let sid = extract_scope_session_id(args)?;
                let tid = arg_str(args, 1, "id")?;
                self.terminal_close(caller, &sid, &tid).await?
            }

            // ── commands/* & skills/* ──
            "commands/list" => json!([
                {
                    "definitionId": "@deepseek-ai/dsh-command-compact",
                    "name": "compact",
                    "description": "Compact older conversation history",
                },
                {
                    "definitionId": "@deepseek-ai/dsh-session-log-export",
                    "name": "export",
                    "description": "Download this Session log as a ZIP archive",
                },
                {
                    "definitionId": "@deepseek-ai/dsh-command-goal",
                    "name": "goal",
                    "description": "Set or view the goal for a long-running task",
                    "input": { "hint": "goal description" },
                },
                {
                    "definitionId": "@deepseek-ai/dsh-plan-mode",
                    "name": "plan",
                    "description": "Enter or leave plan mode",
                },
                {
                    "definitionId": "@deepseek-ai/dsh-permission-presets",
                    "name": "permission",
                    "description": "Switch the permission preset (sandbox mode + approval policy)",
                },
            ]),
            "commands/execute" => self.commands_execute(caller, args).await?,
            "skills/list" => json!({ "skills": [] }),

            // ── settings/* & credentials/* ──
            "settings/describe" => self.settings_describe(args).await,
            "settings/update" | "settings/replace" | "settings/mutate" => {
                self.settings_write(endpoint, args).await?
            }
            "settings/openSettingsDocument" => json!({ "opened": true }),
            "credentials/describe" => self.credentials_describe(args).await?,
            "credentials/set" => self.credentials_set(args).await?,
            "credentials/unset" => self.credentials_unset(args).await?,

            // ── presets, models, llm, account, web, remoteConnection ──
            "agentPresets/list" => self.agent_presets_list(caller).await,
            "agentPresets/read" => {
                let preset = req_field_str(args, "agentPreset")
                    .unwrap_or_else(|_| "default".to_owned());
                json!({
                    "agentPreset": preset,
                    "content": "[]\n",
                    "name": "Default",
                    "description": "Standard RSIversi coding agent",
                })
            }
            "agentPresets/select" => {
                let sid = extract_scope_session_id(args)?;
                let preset = req_field_str(args, "agentPreset")
                    .or_else(|_| req_field_str(args, "preset"))?;
                self.agent_presets_select(caller, &sid, &preset).await?
            }
            "agentTeams/setEnabled" => Value::Null,
            "permissionPresets/catalog" | "permissionPresets/list" => {
                let options = json!([
                    {
                        "value": "workspace-write",
                        "name": "Workspace Write",
                        "description": "Read and edit files inside the current workspace",
                    },
                    {
                        "value": "read-only",
                        "name": "Read Only",
                        "description": "Inspect files without modifying the workspace",
                    },
                    {
                        "value": "danger-full-access",
                        "name": "Full access",
                        "description": "Unrestricted command and filesystem execution",
                    }
                ]);
                json!({
                    "options": options,
                    "defaultOptions": options,
                    "defaultPreset": "workspace-write",
                })
            }
            "permissionPresets/set" | "permissionPresets/select" => {
                let preset = req_obj
                    .get("preset")
                    .and_then(Value::as_str)
                    .unwrap_or("workspace-write");
                json!({ "currentValue": preset })
            }
            "llm/listProviders" | "llm/providers" => {
                json!([{ "id": "deepseek", "name": "DeepSeek" }])
            }
            "llm/listConfigurableProviders" | "llm/discoverModels" => json!([]),
            "llm/testConnection" => json!({ "ok": true }),
            "web/listProviders" => json!({ "search": [], "fetch": [] }),
            "account/getState" | "account/status" | "account/signOut" | "account/cancelSignIn" => {
                default_account_view()
            }
            "account/hasRunningAccountTasks" => json!(false),
            "account/getBalance"
            | "account/getNotifications"
            | "account/getNotificationContent"
            | "account/getProfile" => Value::Null,
            "account/reportNotificationEvent" => json!(false),
            "remoteConnection/status" => json!({
                "url": "http://127.0.0.1/",
                "availability": "untrusted-host",
                "loginUrlAllowed": false,
                "ticket": "none",
                "pollIntervalMs": 5000,
            }),
            "remoteConnection/pairingRequests" => json!({
                "requests": [],
                "pollIntervalMs": 5000,
            }),
            "remoteConnection/decidePairing" => json!("unavailable"),

            // ── sessionStatus/*, job/*, schedule/*, goals/*, subagents/*, userQuestions/*, feedback/* ──
            "sessionStatus/mark" => {
                let sid = extract_scope_session_id(args)?;
                let action = args
                    .get("action")
                    .or_else(|| req_obj.get("action"))
                    .cloned()
                    .unwrap_or_else(|| json!({ "kind": "read" }));
                self.event_hub.mark_session_status(&sid, &action)
            }
            "job/list" => json!({ "items": [] }),
            "job/kill" => json!({ "killed": false }),
            "schedule/catalog" => json!([]),
            "schedule/deliveryLimits" => json!({ "newSessionIntervalSeconds": 60 }),
            "schedule/deleteInactive" => json!({ "deletedCount": 0 }),
            "schedule/list" => json!({ "items": [] }),
            "schedule/delete" | "schedule/run" | "schedule/runNow" => json!({ "accepted": true }),
            "goals/get" => Value::Null,
            "userQuestions/answer" => json!(false),
            "messageFeedback/list" => json!({ "items": [] }),
            "messageFeedback/put" => {
                let key = req_obj
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or("default")
                    .to_owned();
                self.feedback
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(key, req_obj.clone());
                json!({ "accepted": true })
            }
            "messageFeedback/delete" => {
                if let Some(key) = req_obj.get("messageId").and_then(Value::as_str) {
                    self.feedback
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(key);
                }
                json!({ "accepted": true })
            }
            "productAnalytics/enabled" => json!(false),
            "productAnalytics/report" => Value::Null,
            "sessionFeedback/record"
            | "productAnalytics/track"
            | "actionCards/act"
            | "actionCards/decide" => {
                json!({ "accepted": true })
            }

            // ── pluginMarket/*, pluginManager/*, pluginInventory/*, mcp/*, connectors/*, experimental/* ──
            "pluginInventory/list" => self.plugin_inventory_list(),
            "pluginRegistryProbe/fastest" => json!("https://registry.npmjs.org/"),
            "pluginMarket/listIndexes" => json!([
                {
                    "url": "https://raw.githubusercontent.com/deepseek-ai/awesome-dsh/main/market.json",
                    "title": "DeepSeek Awesome Plugins",
                }
            ]),
            "pluginMarket/featured" | "pluginMarket/search" | "pluginMarket/list" => {
                json!({ "items": [], "total": 0 })
            }
            "pluginManager/status" => json!({
                "available": true,
                "restartRequired": false,
            }),
            "pluginManager/listBundles" | "pluginManager/list" => self.plugin_manager_list_bundles(),
            "pluginManager/listPlugins" => self.plugin_manager_list_plugins(),
            "pluginManager/listVersionExemptions" => json!({
                "exemptions": {},
                "warnings": [],
            }),
            "pluginManager/registries" => json!({
                "registry": "https://registry.npmjs.org/",
                "fallbackRegistries": [],
                "resolved": "https://registry.npmjs.org/",
            }),
            "pluginManager/cancelInstall" => json!({ "status": "not-running" }),
            "pluginManager/waitForInstall" => Value::Null,
            "pluginRecommendations/describe" => json!({
                "status": "refused",
                "reason": "unknown",
            }),
            "pluginRecommendations/list" => json!({ "items": [] }),
            "dynamicCordisRunner/inventory" => json!([]),
            "dynamicCordisRunner/syncInspectManifest" => Value::Null,
            "mcpManager/list" => json!([]),
            "connectorAccounts/list" => json!({ "accounts": [] }),
            "connectors/listServers" => json!([]),
            "officeKit/generation" => json!({ "generation": 0, "available": false }),
            "officeKit/status" | "officePreview/status" | "officePreview/availability" => {
                json!({ "available": false })
            }
            "deepseekChatImport/limits" => json!({ "maxBytes": 33_554_432 }),
            "cotTranslation/limits" => json!({ "enabled": false, "maxChars": 32_768 }),
            "speech/catalog" => json!({ "providers": [], "selected": Value::Null }),
            "cuaAccess/applicationIcons" => json!({}),
            "cuaAccess/ptcConfiguration" => json!({ "persistent": false, "writable": false }),
            "liveshareShares/list" => json!({ "shares": [] }),
            "liveshareShares/capabilities" => json!({ "capabilities": [] }),

            _ => {
                return Err(RemoteError::unavailable(
                    endpoint,
                    format!("endpoint \"{endpoint}\" is not registered"),
                ));
            }
        };

        Ok((val, None))
    }

    async fn session_create(
        self: &Arc<Self>,
        caller: &CallOrigin,
        req_opt: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let req = req_opt.cloned().unwrap_or_else(|| json!({}));
        let requested_sid = req
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let workspace_id = req
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let cwd_str = req
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if workspace_id.is_some() && cwd_str.is_some() {
            return Err(RemoteError::bad_request(
                "session.create accepts workspaceId or cwd, not both",
            ));
        }
        let preset_opt = req
            .get("agentPreset")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(AgentPresetId::new)
            .transpose()
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;

        let (ws_id_typed, coordinates) = if let Some(wid) = workspace_id {
            let parsed_wid = WorkspaceId::parse(wid).map_err(|_| {
                RemoteError::new(
                    "workspace/not-found",
                    format!("workspace \"{wid}\" not found"),
                    json!({ "workspaceId": wid }),
                )
            })?;
            let record = self
                .workspaces
                .scoped(caller.clone())
                .get(&parsed_wid)
                .await
                .map_err(|_| {
                    RemoteError::new(
                        "workspace/not-found",
                        format!("workspace \"{wid}\" not found"),
                        json!({ "workspaceId": wid }),
                    )
                })?;
            (Some(parsed_wid), record.coordinates)
        } else {
            let target_path = cwd_str.map_or_else(|| self.default_cwd.clone(), PathBuf::from);
            let _ = tokio::fs::create_dir_all(&target_path).await;
            let coords = self
                .workspaces
                .local_coordinates(caller.clone(), &target_path)
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?;
            (None, coords)
        };

        let fresh_id = SessionId::new(format!("session-{}", random_uuid_v4()))
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let mut target_id = fresh_id.clone();
        let mut claim = DraftClaim::Exclusive;

        if let Some(named) = requested_sid {
            let parsed_named =
                SessionId::new(named).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
            let service = self.ingress.scoped(caller.clone());
            match service.attach(&parsed_named).await {
                Ok(handle) => {
                    let hdr = handle
                        .header()
                        .await
                        .map_err(|e| RemoteError::internal(e.to_string()))?;
                    if hdr.coordinates() != &coordinates {
                        return Err(RemoteError::new(
                            "session/conflict",
                            format!("session \"{named}\" belongs to another directory"),
                            json!({ "sessionId": named }),
                        ));
                    }
                    let summary_blank = match service.read_summary(&parsed_named).await {
                        Ok(s) => s.header.is_before_first_turn(s.durable_fact_seq),
                        Err(SessionError::NotFound(_)) => true,
                        Err(_) => false,
                    };
                    if summary_blank && !self.navigation.archived_sessions().contains(&parsed_named)
                    {
                        let preset_str = if let Some(p) = &preset_opt {
                            let _ = handle.select_agent_preset(p.clone()).await;
                            p.as_str().to_owned()
                        } else {
                            hdr.agent_preset_id().as_str().to_owned()
                        };
                        return Ok(json!({
                            "sessionId": hdr.session_id().as_str(),
                            "agentPreset": preset_str,
                        }));
                    }
                }
                Err(SessionError::NotFound(_)) => {
                    target_id = parsed_named;
                    claim = DraftClaim::JoinIdentical;
                }
                Err(_) => {}
            }
        }

        let handle = self
            .ingress
            .create_shared_blank(
                BlankSession {
                    workspace: ws_id_typed.clone(),
                    session_id: target_id,
                    coordinates,
                    agent_preset_id: preset_opt,
                },
                caller.clone(),
                claim,
            )
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let hdr = handle
            .header()
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let created_sid = hdr.session_id().as_str().to_owned();
        let _ = self
            .history
            .ensure_projected(caller, &created_sid, true)
            .await;
        self.event_hub.notify_workspace_changed();
        Ok(json!({
            "sessionId": created_sid,
            "agentPreset": hdr.agent_preset_id().as_str(),
        }))
    }

    async fn session_prompt(
        self: &Arc<Self>,
        caller: &CallOrigin,
        req_opt: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let req = req_opt.ok_or_else(|| RemoteError::bad_request("missing prompt request"))?;
        let session_id = req
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing sessionId"))?;
        let request_id = req
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map_or_else(random_uuid_v4, str::to_owned);
        let mode = req
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("queue");
        let content_arr = req
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| RemoteError::bad_request("missing prompt content"))?;

        let mut blocks = Vec::new();
        for part in content_arr {
            let ptype = part.get("type").and_then(Value::as_str).unwrap_or("text");
            match ptype {
                "text" => {
                    if let Some(t) = part.get("text").and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        blocks.push(SessionInput::Text {
                            text: t.to_owned(),
                        });
                    }
                }
                "file" => {
                    let receipt_id = part
                        .get("receiptId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            RemoteError::new(
                                "session/attachment-invalid",
                                "missing file receiptId",
                                json!({ "reason": "FILE_NOT_STAGED" }),
                            )
                        })?;
                    let staged = self
                        .workspace_files
                        .resolve_staged_upload(session_id, receipt_id)
                        .ok_or_else(|| {
                            RemoteError::new(
                                "session/attachment-invalid",
                                "File was not uploaded for this session.",
                                json!({ "reason": "FILE_NOT_STAGED" }),
                            )
                        })?;
                    match staged.kind {
                        StagedUploadKind::File => {
                            let name = staged
                                .attachment
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("attachment");
                            let text_fallback = String::from_utf8_lossy(&staged.bytes);
                            blocks.push(SessionInput::Text {
                                text: format!(
                                    "[Attached file: {name} ({} bytes)]\n{text_fallback}",
                                    staged.bytes.len()
                                ),
                            });
                        }
                        StagedUploadKind::Image => {
                            let mime = staged
                                .attachment
                                .get("mediaType")
                                .and_then(Value::as_str)
                                .unwrap_or("image/png");
                            blocks.push(SessionInput::Text {
                                text: format!(
                                    "[Attached image ({mime}, {} bytes)]",
                                    staged.bytes.len()
                                ),
                            });
                        }
                    }
                }
                "image" => {
                    if let Some(receipt_id) = part.get("receiptId").and_then(Value::as_str) {
                        let staged = self
                            .workspace_files
                            .resolve_staged_upload(session_id, receipt_id)
                            .ok_or_else(|| {
                                RemoteError::new(
                                    "session/attachment-invalid",
                                    "Image was not uploaded for this session.",
                                    json!({ "reason": "FILE_NOT_STAGED" }),
                                )
                            })?;
                        let mime = staged
                            .attachment
                            .get("mediaType")
                            .and_then(Value::as_str)
                            .unwrap_or("image/png");
                        blocks.push(SessionInput::Text {
                            text: format!(
                                "[Attached image ({mime}, {} bytes)]",
                                staged.bytes.len()
                            ),
                        });
                    } else if let Some(b64) = part.get("data").and_then(Value::as_str) {
                        let raw = base64::engine::general_purpose::STANDARD
                            .decode(b64)
                            .map_err(|_| {
                                RemoteError::new(
                                    "session/attachment-invalid",
                                    "invalid base64 image data",
                                    json!({ "reason": "INVALID_ENCODING" }),
                                )
                            })?;
                        let mime = part
                            .get("mediaType")
                            .and_then(Value::as_str)
                            .unwrap_or("image/png");
                        let name = part.get("name").and_then(Value::as_str);
                        let _ = self.workspace_files.stage_upload_bytes(
                            session_id,
                            name,
                            Some(mime),
                            Bytes::from(raw.clone()),
                        )?;
                        blocks.push(SessionInput::Text {
                            text: format!("[Attached image ({mime}, {} bytes)]", raw.len()),
                        });
                    }
                }
                _ => {}
            }
        }
        if blocks.is_empty() {
            return Err(RemoteError::bad_request(
                "prompt content must include non-whitespace text or an attachment",
            ));
        }

        let validated = ValidatedSessionInput::try_from(blocks)
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;
        let sid = SessionId::new(session_id).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )
        })?;
        let handle = self
            .ingress
            .scoped(caller.clone())
            .attach(&sid)
            .await
            .map_err(|_| {
                RemoteError::new(
                    "session/not-found",
                    format!("session \"{session_id}\" not found"),
                    json!({ "sessionId": session_id }),
                )
            })?;

        // Ensure live projection & stream watchers are armed BEFORE submitting!
        let _ = self
            .history
            .ensure_projected(caller, session_id, true)
            .await;

        let msg_id = MessageId::new(&request_id)
            .or_else(|_| MessageId::new(format!("msg-{}", random_uuid_v4())))
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;
        let mut source_meta = json!({
            "kind": "user",
            "rpcId": request_id,
        });
        if let Some(tz) = req.get("clientTimeZone").and_then(Value::as_str) {
            source_meta["clientTimeZone"] = json!(tz);
        }
        let attr_candidate = MessageAttribution {
            id: msg_id.as_str().to_owned(),
            source: source_meta,
        };
        let attribution = attr_candidate.validate().ok().map(|()| attr_candidate);
        let delivery = if mode == "steer" {
            MessageDelivery::NextStep
        } else {
            MessageDelivery::NextTurn
        };

        handle
            .submit(SubmitInput {
                origin: SubmissionOrigin::default(),
                attribution,
                delivery,
                message_id: msg_id,
                content: validated,
                model: None,
                reasoning_effort: None,
                sandbox: None,
            })
            .await
            .map_err(|e| {
                RemoteError::new(
                    "session/agent-busy",
                    format!("prompt rejected: {e}"),
                    json!({ "reason": e.to_string() }),
                )
            })?;

        self.event_hub.notify_workspace_changed();
        Ok(json!({ "accepted": true }))
    }

    async fn session_cancel(
        &self,
        caller: &CallOrigin,
        req_opt: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let sid_str = req_opt
            .and_then(|o| o.get("sessionId"))
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing sessionId"))?;
        let sid = SessionId::new(sid_str).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{sid_str}\" not found"),
                json!({ "sessionId": sid_str }),
            )
        })?;
        let handle = self
            .ingress
            .scoped(caller.clone())
            .attach(&sid)
            .await
            .map_err(|_| {
                RemoteError::new(
                    "session/not-found",
                    format!("session \"{sid_str}\" not found"),
                    json!({ "sessionId": sid_str }),
                )
            })?;
        handle
            .cancel(
                CancelTarget::Session { keep_inbox: true },
                Some(CancelReason::Agent(AgentCancelCause::User)),
            )
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        Ok(json!({ "accepted": true }))
    }

    async fn session_select_model(
        self: &Arc<Self>,
        caller: &CallOrigin,
        req_opt: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let req = req_opt.ok_or_else(|| RemoteError::bad_request("missing selectModel request"))?;
        let sid_str = req
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing sessionId"))?;
        let provider = req
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing provider"))?;
        let model = req
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing model"))?;
        let effort_opt = req
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ReasoningEffortId::new)
            .transpose()
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;

        let sid = SessionId::new(sid_str).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
        let route = ModelRef::new(provider, model).map_err(|e| {
            RemoteError::new(
                "session/model-unavailable",
                e.to_string(),
                json!({ "provider": provider, "model": model }),
            )
        })?;
        let selection = ModelSelection {
            model: route,
            reasoning_effort: effort_opt,
        };
        selection.validate().map_err(|e| {
            RemoteError::new(
                "session/model-unavailable",
                e.to_string(),
                json!({ "provider": provider, "model": model }),
            )
        })?;

        let handle = self
            .ingress
            .scoped(caller.clone())
            .attach(&sid)
            .await
            .map_err(|_| {
                RemoteError::new(
                    "session/not-found",
                    format!("session \"{sid_str}\" not found"),
                    json!({ "sessionId": sid_str }),
                )
            })?;
        let catalog = handle
            .commands()
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let req_id = DomainRequestId::new(format!("model-{}", random_uuid_v4()))
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        handle
            .select_model(SelectSessionModel {
                request_id: req_id,
                expected_revision: catalog.revision(),
                selection: selection.clone(),
            })
            .await
            .map_err(|e| {
                RemoteError::new(
                    "session/model-unavailable",
                    e.to_string(),
                    json!({ "provider": provider, "model": model }),
                )
            })?;

        let _ = self.history.ensure_projected(caller, sid_str, true).await;
        let mut selected = json!({
            "provider": provider,
            "model": model,
        });
        if let Some(eff) = &selection.reasoning_effort {
            selected["reasoningEffort"] = json!(eff.as_str());
        }
        Ok(json!({ "selected": selected }))
    }

    async fn session_model_catalog(&self) -> Result<Value, RemoteError> {
        let mut default_sel = json!({
            "provider": "deepseek",
            "model": "deepseek-chat",
        });
        if let Some(defaults) = &self.defaults
            && let Ok(settings) = defaults.current()
        {
            let m = settings.default_model();
            default_sel = json!({
                "provider": m.deployment(),
                "model": m.model(),
            });
            if let Some(eff) = settings.default_reasoning_effort() {
                default_sel["reasoningEffort"] = json!(eff.as_str());
            }
        }

        let mut by_provider: HashMap<String, Vec<Value>> = HashMap::new();
        if let Some(models) = &self.models {
            let mut after = None;
            for _ in 0..8 {
                let Ok(page) = models.list_models(after.as_ref(), 32).await else {
                    break;
                };
                let next = page.has_more.then(|| page.models.last().cloned()).flatten();
                for route in page.models {
                    let prov = route.deployment().to_owned();
                    let mid = route.model().to_owned();
                    let mut entry = json!({
                        "id": mid,
                        "name": mid,
                    });
                    if let Ok(desc) = models.describe_model(&route).await {
                        let efforts = desc.profile().reasoning_efforts();
                        if !efforts.supported().is_empty() {
                            let eff_rows: Vec<Value> = efforts
                                .supported()
                                .iter()
                                .map(|e| json!({ "id": e.as_str(), "name": e.as_str() }))
                                .collect();
                            let mut reasoning = json!({ "efforts": eff_rows });
                            if let Some(def_eff) = efforts.default_effort() {
                                reasoning["defaultEffort"] = json!(def_eff.as_str());
                            }
                            entry["reasoning"] = reasoning;
                        }
                    }
                    by_provider.entry(prov).or_default().push(entry);
                }
                if next.is_none() {
                    break;
                }
                after = next;
            }
        }

        if by_provider.is_empty() {
            let def_prov = default_sel
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("deepseek")
                .to_owned();
            let def_mod = default_sel
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("deepseek-chat")
                .to_owned();
            let mut list = vec![json!({ "id": def_mod, "name": def_mod })];
            if def_mod != "deepseek-reasoner" {
                list.push(json!({ "id": "deepseek-reasoner", "name": "deepseek-reasoner" }));
            }
            by_provider.insert(def_prov, list);
        }

        let mut groups = Vec::with_capacity(by_provider.len());
        let mut routable = Vec::with_capacity(by_provider.len());
        for (prov, list) in by_provider {
            routable.push(prov.clone());
            let display_name = if prov == "deepseek" {
                "DeepSeek".to_owned()
            } else {
                prov.clone()
            };
            groups.push(json!({
                "id": prov,
                "name": display_name,
                "models": list,
            }));
        }

        Ok(json!({
            "default": default_sel,
            "routableProviders": routable,
            "groups": groups,
            "failures": [],
        }))
    }

    async fn session_fork(
        self: &Arc<Self>,
        caller: &CallOrigin,
        req_opt: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let req = req_opt.ok_or_else(|| RemoteError::bad_request("missing fork request"))?;
        let source_str = req
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing sessionId"))?;
        let source_sid = SessionId::new(source_str).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{source_str}\" not found"),
                json!({ "sessionId": source_str }),
            )
        })?;

        let proj_arc = self
            .history
            .ensure_projected(caller, source_str, false)
            .await?;
        let last_turn_id = {
            let g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.events
                .iter()
                .rev()
                .find(|e| e.get("type").and_then(Value::as_str) == Some("turn/end"))
                .and_then(|e| e.get("data"))
                .and_then(|d| d.get("rsi"))
                .and_then(|r| r.get("turn"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let Some(turn_str) = last_turn_id else {
            return Err(RemoteError::new(
                "session/fork-unavailable",
                format!("session \"{source_str}\" has no completed turn to fork from"),
                json!({ "sessionId": source_str }),
            ));
        };
        let turn_id =
            rsi_agent_session_protocol::TurnId::new(turn_str).map_err(|e| RemoteError::internal(e.to_string()))?;
        let child_sid = SessionId::new(format!("session-{}", random_uuid_v4()))
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let handle = self
            .ingress
            .fork_from(
                child_sid.clone(),
                ForkDraft {
                    source_session_id: source_sid,
                    point: ForkPoint::ThroughTurn { turn_id },
                    turns: ForkTurnSelection::All,
                },
                caller.clone(),
            )
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let hdr = handle
            .header()
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        self.event_hub.notify_workspace_changed();
        Ok(json!({ "sessionId": hdr.session_id().as_str() }))
    }

    async fn session_update_queue(
        &self,
        caller: &CallOrigin,
        req_opt: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let req = req_opt.ok_or_else(|| RemoteError::bad_request("missing updateQueue request"))?;
        let sid_str = req
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing sessionId"))?;
        let item_id = req
            .get("itemId")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing itemId"))?;
        let action_kind = req
            .get("action")
            .and_then(|a| a.get("kind"))
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing action.kind"))?;

        let sid = SessionId::new(sid_str).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
        let handle = self
            .ingress
            .scoped(caller.clone())
            .attach(&sid)
            .await
            .map_err(|_| {
                RemoteError::new(
                    "session/queue-item-not-found",
                    "queued item is no longer pending",
                    json!({ "itemId": item_id }),
                )
            })?;

        let msg_id = MessageId::new(item_id).map_err(|_| {
            RemoteError::new(
                "session/queue-item-not-found",
                "queued item is no longer pending",
                json!({ "itemId": item_id }),
            )
        })?;
        let op_id = QueueOperationId::new(format!("qop-{}", random_uuid_v4()))
            .map_err(|e| RemoteError::internal(e.to_string()))?;

        if action_kind == "remove" {
            let _ = handle
                .discard_draft_inputs(rsi_session_protocol::DiscardDraftInputs {
                    message_ids: vec![msg_id.clone()],
                })
                .await;
            let slot_id = QueueSlot::initial(&msg_id, 1, 1).id;
            let _ = handle
                .mutate_queue(QueueMutationRequest {
                    operation_id: op_id,
                    slot_id,
                    expected_message_id: msg_id,
                    mutation: QueueMutation::Withdraw,
                })
                .await;
        }
        Ok(json!({ "accepted": true }))
    }

    // ── Workspace operations ──

    pub async fn workspace_baseline(&self, caller: &CallOrigin) -> Result<Value, RemoteError> {
        let registry = self.workspaces.scoped(caller.clone());
        let order = registry
            .display_order()
            .await
            .map(|o| o.ids)
            .unwrap_or_default();
        let mut records_by_id = HashMap::new();
        let mut after = None;
        loop {
            let page = registry
                .list(after, 64)
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?;
            for rec in page.records {
                records_by_id.insert(rec.id.clone(), rec);
            }
            if page.next.is_none() {
                break;
            }
            after = page.next;
        }

        let service = self.ingress.scoped(caller.clone());
        let mut sessions_by_ws: HashMap<WorkspaceId, Vec<(u64, String)>> = HashMap::new();
        let mut archived = Vec::new();
        let mut pinned = Vec::new();
        let mut s_after = None;
        for _ in 0..4 {
            let Ok(spage) = service.list_recent(s_after.as_ref(), 64).await else {
                break;
            };
            if let Ok(metas) = self
                .navigation
                .workspace_catalog_metadata(&spage.sessions)
                .await
            {
                for (row, meta) in spage.sessions.iter().zip(metas) {
                    let sid_str = row.header.session_id().as_str().to_owned();
                    if meta.archived {
                        archived.push(sid_str.clone());
                    }
                    if meta.pinned {
                        pinned.push(sid_str.clone());
                    }
                    if let Some((wid, pos)) = meta.account {
                        sessions_by_ws
                            .entry(wid)
                            .or_default()
                            .push((pos as u64, sid_str));
                    }
                }
            }
            if spage.next.is_none() {
                break;
            }
            s_after = spage.next;
        }
        if let CallOrigin::Device(device) = caller
            && let Ok(drafts) = self.ingress.device_drafts(device, None).await
        {
            for draft in drafts {
                if let Some(wid) = draft.workspace_id {
                    let list = sessions_by_ws.entry(wid).or_default();
                    let sid = draft.session_id.as_str().to_owned();
                    if !list.iter().any(|(_, existing)| existing == &sid) {
                        list.insert(0, (0, sid));
                    }
                }
            }
        }

        let mut ordered_ids = order;
        for wid in records_by_id.keys() {
            if !ordered_ids.contains(wid) {
                ordered_ids.push(wid.clone());
            }
        }

        let mut items = Vec::with_capacity(ordered_ids.len());
        for wid in ordered_ids {
            let Some(rec) = records_by_id.remove(&wid) else {
                continue;
            };
            let mut sids = sessions_by_ws.remove(&wid).unwrap_or_default();
            sids.sort_by_key(|(pos, _)| *pos);
            let session_ids: Vec<String> = sids.into_iter().map(|(_, s)| s).collect();
            let created_at = rec.created_at_ms.unwrap_or(0);
            let updated_at = rec
                .renamed_at_ms
                .or(rec.created_at_ms)
                .max(self.navigation.workspace_changed_at(&wid))
                .unwrap_or(0);
            items.push(json!({
                "workspaceId": wid.as_str(),
                "path": rec.coordinates.path(),
                "title": rec.display_title(),
                "sessionIds": session_ids,
                "createdAt": created_at,
                "updatedAt": updated_at,
            }));
        }

        Ok(json!({
            "items": items,
            "archivedSessionIds": archived,
            "pinnedSessionIds": pinned,
        }))
    }

    pub fn workspace_follow_stream(self: &Arc<Self>, caller: CallOrigin) -> BoxJsonStream {
        let ctrl = self.clone();
        let mut wake_rx = self.event_hub.workspace_wake_tx.subscribe();
        let mut ws_rx = self.workspaces.directory_changes();
        let mut nav_rx = self.navigation.metadata_changes();

        Box::pin(stream! {
            let initial = ctrl.workspace_baseline(&caller).await?;
            let mut prev_map: HashMap<String, Value> = HashMap::new();
            let mut prev_order: Vec<String> = Vec::new();
            if let Some(arr) = initial.get("items").and_then(Value::as_array) {
                for w in arr {
                    if let Some(id) = w.get("workspaceId").and_then(Value::as_str) {
                        prev_order.push(id.to_owned());
                        prev_map.insert(id.to_owned(), w.clone());
                    }
                }
            }
            let mut prev_archived = initial
                .get("archivedSessionIds")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let mut prev_pinned = initial
                .get("pinnedSessionIds")
                .cloned()
                .unwrap_or_else(|| json!([]));

            yield Ok(json!({
                "type": "baseline",
                "value": initial,
            }));

            loop {
                tokio::select! {
                    res = wake_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = wait_optional_watch(&mut ws_rx) => {
                        if res.is_err() { break; }
                    }
                    res = nav_rx.changed() => {
                        if res.is_err() { break; }
                    }
                }

                let Ok(next_base) = ctrl.workspace_baseline(&caller).await else {
                    continue;
                };
                let mut next_map: HashMap<String, Value> = HashMap::new();
                let mut next_order: Vec<String> = Vec::new();
                if let Some(arr) = next_base.get("items").and_then(Value::as_array) {
                    for w in arr {
                        if let Some(id) = w.get("workspaceId").and_then(Value::as_str) {
                            next_order.push(id.to_owned());
                            next_map.insert(id.to_owned(), w.clone());
                        }
                    }
                }
                for (old_id, _) in &prev_map {
                    if !next_map.contains_key(old_id) {
                        yield Ok(json!({
                            "type": "remove",
                            "workspaceId": old_id,
                        }));
                    }
                }
                for id in &next_order {
                    if let Some(w) = next_map.get(id)
                        && prev_map.get(id) != Some(w)
                    {
                        yield Ok(json!({
                            "type": "upsert",
                            "workspace": w,
                        }));
                    }
                }
                if next_order != prev_order {
                    yield Ok(json!({
                        "type": "order",
                        "workspaceIds": next_order,
                    }));
                }
                let next_archived = next_base
                    .get("archivedSessionIds")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                if next_archived != prev_archived {
                    prev_archived.clone_from(&next_archived);
                    yield Ok(json!({
                        "type": "archived",
                        "archivedSessionIds": next_archived,
                    }));
                }
                let next_pinned = next_base
                    .get("pinnedSessionIds")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                if next_pinned != prev_pinned {
                    prev_pinned.clone_from(&next_pinned);
                    yield Ok(json!({
                        "type": "pinned",
                        "pinnedSessionIds": next_pinned,
                    }));
                }
                prev_map = next_map;
                prev_order = next_order;
            }
        })
    }

    async fn workspace_initialize_default(&self, caller: &CallOrigin) -> Result<Value, RemoteError> {
        let base = self.workspace_baseline(caller).await?;
        if let Some(first) = base
            .get("items")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            return Ok(json!({
                "workspace": first,
                "created": false,
            }));
        }
        self.workspace_create(caller, &self.default_cwd).await
    }

    async fn workspace_create(
        &self,
        caller: &CallOrigin,
        path: &Path,
    ) -> Result<Value, RemoteError> {
        let _ = tokio::fs::create_dir_all(path).await;
        match self.workspaces.register_local(caller.clone(), path).await {
            Ok((row, created)) => {
                self.event_hub.notify_workspace_changed();
                let base = self.workspace_baseline(caller).await?;
                let view = base
                    .get("items")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find(|w| {
                            w.get("workspaceId").and_then(Value::as_str) == Some(row.id.as_str())
                        })
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        let created_at = row.created_at_ms.unwrap_or(0);
                        json!({
                            "workspaceId": row.id.as_str(),
                            "path": row.coordinates.path(),
                            "title": row.display_title(),
                            "sessionIds": [],
                            "createdAt": created_at,
                            "updatedAt": created_at,
                        })
                    });
                Ok(json!({
                    "workspace": view,
                    "created": created,
                }))
            }
            Err(WorkspaceError::InvalidInput(msg)) => Err(RemoteError::new(
                "workspace/invalid-path",
                msg,
                json!({ "path": path.to_string_lossy() }),
            )),
            Err(e) => Err(RemoteError::internal(e.to_string())),
        }
    }

    async fn workspace_rename(
        &self,
        caller: &CallOrigin,
        id_str: &str,
        raw_title: &str,
    ) -> Result<Value, RemoteError> {
        let title = raw_title.trim();
        if title.is_empty() {
            return Err(RemoteError::bad_request(
                "Workspace rename requires a non-blank title",
            ));
        }
        let wid = WorkspaceId::parse(id_str).map_err(|_| {
            RemoteError::new(
                "workspace/not-found",
                format!("workspace \"{id_str}\" not found"),
                json!({ "workspaceId": id_str }),
            )
        })?;
        let name =
            WorkspaceName::parse(title.to_owned()).map_err(|e| RemoteError::bad_request(e.to_string()))?;
        match self
            .workspaces
            .rename_distinct(caller.clone(), &wid, name)
            .await
        {
            Ok(row) => {
                self.event_hub.notify_workspace_changed();
                let base = self.workspace_baseline(caller).await?;
                let view = base
                    .get("items")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find(|w| {
                            w.get("workspaceId").and_then(Value::as_str) == Some(row.id.as_str())
                        })
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        json!({
                            "workspaceId": row.id.as_str(),
                            "path": row.coordinates.path(),
                            "title": row.display_title(),
                            "sessionIds": [],
                            "createdAt": row.created_at_ms.unwrap_or(0),
                            "updatedAt": now_ms(),
                        })
                    });
                Ok(json!({ "workspace": view }))
            }
            Err(WorkspaceError::Unknown(_)) => Err(RemoteError::new(
                "workspace/not-found",
                format!("workspace \"{id_str}\" not found"),
                json!({ "workspaceId": id_str }),
            )),
            Err(WorkspaceError::NameConflict) => Err(RemoteError::new(
                "workspace/name-conflict",
                format!("Workspace name '{title}' is already in use"),
                json!({ "name": title }),
            )),
            Err(e) => Err(RemoteError::internal(e.to_string())),
        }
    }

    async fn workspace_delete(
        &self,
        caller: &CallOrigin,
        id_str: &str,
    ) -> Result<Value, RemoteError> {
        let wid = WorkspaceId::parse(id_str).map_err(|_| {
            RemoteError::new(
                "workspace/not-found",
                format!("workspace \"{id_str}\" not found"),
                json!({ "workspaceId": id_str }),
            )
        })?;
        let deleted = self
            .workspaces
            .scoped(caller.clone())
            .delete_registration(&wid)
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        if !deleted {
            return Err(RemoteError::new(
                "workspace/not-found",
                format!("workspace \"{id_str}\" not found"),
                json!({ "workspaceId": id_str }),
            ));
        }
        self.event_hub.notify_workspace_changed();
        Ok(json!({ "deleted": true }))
    }

    async fn workspace_insert_before(
        &self,
        caller: &CallOrigin,
        id_str: &str,
        before_str: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let wid = WorkspaceId::parse(id_str).map_err(|_| {
            RemoteError::new(
                "workspace/not-found",
                format!("workspace \"{id_str}\" not found"),
                json!({ "workspaceId": id_str }),
            )
        })?;
        let before = before_str
            .map(WorkspaceId::parse)
            .transpose()
            .map_err(|_| RemoteError::bad_request("invalid beforeWorkspaceId"))?;
        let order = self
            .workspaces
            .scoped(caller.clone())
            .insert_before(&wid, before.as_ref())
            .await
            .map_err(|e| match e {
                WorkspaceError::Unknown(u) => RemoteError::new(
                    "workspace/not-found",
                    format!("workspace \"{u}\" not found"),
                    json!({ "workspaceId": u }),
                ),
                other => RemoteError::internal(other.to_string()),
            })?;
        self.event_hub.notify_workspace_changed();
        Ok(json!({ "workspaceIds": order.ids }))
    }

    async fn workspace_insert_session_before(
        &self,
        caller: &CallOrigin,
        wid_str: &str,
        sid_str: &str,
        before_str: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let wid = WorkspaceId::parse(wid_str).map_err(|_| {
            RemoteError::new(
                "workspace/not-found",
                format!("workspace \"{wid_str}\" not found"),
                json!({ "workspaceId": wid_str }),
            )
        })?;
        let sid = SessionId::new(sid_str).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
        let before = before_str
            .map(SessionId::new)
            .transpose()
            .map_err(|_| RemoteError::bad_request("invalid beforeSessionId"))?;
        let move_err = |e: &dyn std::fmt::Display| {
            RemoteError::new(
                "workspace/move-invalid",
                e.to_string(),
                json!({
                    "workspaceId": wid_str,
                    "sessionId": sid_str,
                }),
            )
        };
        let outcome = self
            .navigation
            .insert_workspace_session_before(caller.clone(), wid, sid, before)
            .map_err(|e| move_err(&e))?
            .await
            .map_err(|e| move_err(&e))?;
        match outcome {
            rsi_navigation::WorkspaceMoveOutcome::Applied(_) => {}
            rsi_navigation::WorkspaceMoveOutcome::UnknownWorkspace => {
                return Err(RemoteError::new(
                    "workspace/not-found",
                    format!("workspace \"{wid_str}\" not found"),
                    json!({ "workspaceId": wid_str }),
                ));
            }
            rsi_navigation::WorkspaceMoveOutcome::InvalidMember => {
                return Err(move_err(&"session does not belong to workspace"));
            }
        }
        self.event_hub.notify_workspace_changed();
        let base = self.workspace_baseline(caller).await?;
        let view = base
            .get("items")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|w| w.get("workspaceId").and_then(Value::as_str) == Some(wid_str))
            })
            .cloned()
            .ok_or_else(|| {
                RemoteError::new(
                    "workspace/not-found",
                    format!("workspace \"{wid_str}\" not found"),
                    json!({ "workspaceId": wid_str }),
                )
            })?;
        Ok(json!({ "workspace": view }))
    }

    async fn workspace_archive(
        &self,
        caller: &CallOrigin,
        sid_str: &str,
        stop_activity: bool,
    ) -> Result<Value, RemoteError> {
        let sid = SessionId::new(sid_str).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{sid_str}\" not found"),
                json!({ "sessionId": sid_str }),
            )
        })?;
        let intent = if stop_activity {
            ArchiveIntent::StopAndArchive
        } else {
            ArchiveIntent::Archive
        };
        let outcome = self
            .navigation
            .archive_intent(caller.clone(), sid, intent)
            .map_err(|e| RemoteError::internal(e.to_string()))?
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let archived: Vec<String> = match outcome {
            ArchiveOutcome::Ready(activity) => {
                return Err(RemoteError::new(
                    "workspace/session-active",
                    format!("session \"{sid_str}\" has active work"),
                    json!({
                        "sessionId": sid_str,
                        "activity": activity,
                    }),
                ));
            }
            ArchiveOutcome::Unknown => {
                return Err(RemoteError::new(
                    "session/not-found",
                    format!("session \"{sid_str}\" not found"),
                    json!({ "sessionId": sid_str }),
                ));
            }
            ArchiveOutcome::Applied { ids, .. } => {
                ids.into_iter().map(|id| id.as_str().to_owned()).collect()
            }
        };
        self.event_hub.notify_workspace_changed();
        Ok(json!({ "archivedSessionIds": archived }))
    }

    async fn workspace_unarchive(
        &self,
        caller: &CallOrigin,
        sid_str: &str,
    ) -> Result<Value, RemoteError> {
        let mut archived = Vec::new();
        if let Ok(sid) = SessionId::new(sid_str)
            && let Ok(fut) = self
                .navigation
                .archive_intent(caller.clone(), sid, ArchiveIntent::Restore)
            && let Ok(ArchiveOutcome::Applied { ids, .. }) = fut.await
        {
            archived = ids.into_iter().map(|id| id.as_str().to_owned()).collect();
        }
        self.event_hub.notify_workspace_changed();
        Ok(json!({ "archivedSessionIds": archived }))
    }

    async fn workspace_set_pin(
        &self,
        caller: &CallOrigin,
        sid_str: &str,
        pinned: bool,
    ) -> Result<Value, RemoteError> {
        let sid = SessionId::new(sid_str).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{sid_str}\" not found"),
                json!({ "sessionId": sid_str }),
            )
        })?;
        self.navigation
            .set_pin(caller.clone(), sid, pinned)
            .map_err(|e| RemoteError::bad_request(e.to_string()))?
            .await
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;
        self.event_hub.notify_workspace_changed();
        let mut pinned_ids = Vec::new();
        if let Ok(fut) = self
            .navigation
            .pinned(caller.clone(), rsi_navigation_api::NavigationFilter::default())
            && let Ok(pins) = fut.await
        {
            for entry in pins.entries {
                let s = match entry {
                    rsi_navigation_api::PinnedEntry::Available { entry } => entry.session,
                    rsi_navigation_api::PinnedEntry::Missing { session, .. } => session,
                };
                pinned_ids.push(s.as_str().to_owned());
            }
        }
        Ok(json!({ "pinnedSessionIds": pinned_ids }))
    }

    // ── Terminal operations ──

    async fn terminal_shells(
        &self,
        caller: &CallOrigin,
        session_id: &str,
    ) -> Result<Value, RemoteError> {
        let mut shells = Vec::new();
        if let Ok(sid) = SessionId::new(session_id)
            && let Ok(handle) = self.ingress.scoped(caller.clone()).attach(&sid).await
            && let Ok(catalog) = handle.terminal_catalog().await
        {
            let path_str = catalog.program.to_string_lossy().into_owned();
            let name = catalog
                .program
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("sh")
                .to_owned();
            shells.push(json!({
                "path": path_str,
                "name": name,
                "args": catalog.arguments,
            }));
        }
        if shells.is_empty() {
            if cfg!(windows) {
                shells.push(json!({
                    "path": "cmd.exe",
                    "name": "cmd.exe",
                    "args": [],
                }));
            } else {
                let default_sh = if Path::new("/bin/bash").is_file() {
                    ("/bin/bash", "bash")
                } else {
                    ("/bin/sh", "sh")
                };
                shells.push(json!({
                    "path": default_sh.0,
                    "name": default_sh.1,
                    "args": ["-i"],
                }));
            }
        }
        Ok(Value::Array(shells))
    }

    async fn terminal_create(
        &self,
        caller: &CallOrigin,
        session_id: &str,
        req: &Value,
    ) -> Result<Value, RemoteError> {
        let key = req
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing terminal id"))?;
        let cols = req.get("cols").and_then(Value::as_u64).unwrap_or(80) as u16;
        let rows = req.get("rows").and_then(Value::as_u64).unwrap_or(24) as u16;
        if !(2..=500).contains(&cols) || !(1..=200).contains(&rows) {
            return Err(RemoteError::bad_request(
                "Terminal dimensions exceed the configured limits",
            ));
        }

        if let Some(existing) = self
            .terminals
            .by_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|m| m.get(key))
            .map(|e| e.info.clone())
        {
            return Ok(existing);
        }

        let sid = SessionId::new(session_id).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
        let handle = self
            .ingress
            .scoped(caller.clone())
            .attach(&sid)
            .await
            .map_err(|_| RemoteError::bad_request("session unavailable"))?;
        let catalog = handle
            .terminal_catalog()
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let held = handle
            .borrow_terminal(PtyRequest::Create {
                key: key.to_owned(),
                size: PtySize {
                    rows,
                    columns: cols,
                },
            })
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;

        let receipt = held.receipt().clone();
        let shell_name = catalog
            .program
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shell")
            .to_owned();
        let shell_obj = json!({
            "path": catalog.program.to_string_lossy(),
            "name": shell_name,
            "args": catalog.arguments,
        });
        let info = json!({
            "id": key,
            "shell": shell_obj,
            "title": shell_name,
            "cwd": catalog.cwd.to_string_lossy(),
            "cols": cols,
            "rows": rows,
            "state": pty_phase_state(&receipt.terminal.phase),
            "exitCode": pty_phase_exit_code(&receipt.terminal.phase),
            "origin": "user",
            "control": "user",
        });

        {
            let mut guard = self
                .terminals
                .by_session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.entry(session_id.to_owned()).or_default().insert(
                key.to_owned(),
                TerminalEntry {
                    key: key.to_owned(),
                    native_id: receipt.terminal.id.clone(),
                    info: info.clone(),
                    screen_tail: String::new(),
                    sequence: 0,
                    lease: Some(held),
                },
            );
        }
        self.terminals.notify(session_id);
        Ok(info)
    }

    async fn terminal_close(
        &self,
        caller: &CallOrigin,
        session_id: &str,
        key: &str,
    ) -> Result<Value, RemoteError> {
        let removed = self
            .terminals
            .by_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_id)
            .and_then(|m| m.remove(key));
        if let Some(entry) = removed {
            drop(entry.lease);
            if let Ok(sid) = SessionId::new(session_id)
                && let Ok(handle) = self.ingress.scoped(caller.clone()).attach(&sid).await
            {
                let _ = handle
                    .terminal(PtyRequest::CloseKey {
                        key: entry.key,
                    })
                    .await;
            }
            self.terminals.notify(session_id);
        }
        Ok(Value::Null)
    }

    fn open_terminal_watch(self: &Arc<Self>, session_id: String) -> BoxJsonStream {
        let ctrl = self.clone();
        let mut rx = self
            .terminals
            .roster_tx
            .as_ref()
            .expect("terminal broadcast")
            .subscribe();
        Box::pin(stream! {
            yield Ok(Value::Array(ctrl.terminals.list_session(&session_id)));
            loop {
                match rx.recv().await {
                    Ok(changed) if changed == session_id => {
                        yield Ok(Value::Array(ctrl.terminals.list_session(&session_id)));
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        yield Ok(Value::Array(ctrl.terminals.list_session(&session_id)));
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    fn open_terminal_retain(
        self: &Arc<Self>,
        session_id: String,
        tid: String,
        stop: CancellationToken,
    ) -> Result<BoxJsonStream, RemoteError> {
        let exists = self
            .terminals
            .by_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&session_id)
            .is_some_and(|m| m.contains_key(&tid));
        if !exists {
            return Err(RemoteError::new(
                "terminal/unavailable",
                "Terminal is closing or unavailable",
                json!({}),
            ));
        }
        Ok(Box::pin(stream! {
            yield Ok(json!({ "type": "retained" }));
            stop.cancelled().await;
        }))
    }

    fn open_terminal_attach(
        self: &Arc<Self>,
        caller: CallOrigin,
        session_id: String,
        tid: String,
        mut uplink: mpsc::Receiver<Value>,
        stop: CancellationToken,
    ) -> Result<BoxJsonStream, RemoteError> {
        let (native_id, initial_info, initial_screen, initial_seq) = {
            let guard = self
                .terminals
                .by_session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = guard.get(&session_id).and_then(|m| m.get(&tid)) else {
                return Err(RemoteError::new(
                    "terminal/unavailable",
                    "Terminal no longer exists in this Session",
                    json!({}),
                ));
            };
            (
                entry.native_id.clone(),
                entry.info.clone(),
                entry.screen_tail.clone(),
                entry.sequence,
            )
        };

        let ctrl = self.clone();
        Ok(Box::pin(stream! {
            let sid = SessionId::new(&session_id)
                .map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
            let handle = ctrl
                .ingress
                .scoped(caller)
                .attach(&sid)
                .await
                .map_err(|_| RemoteError::bad_request("session unavailable"))?;
            let held = handle
                .borrow_terminal(PtyRequest::Operate {
                    operation: PtyOperation::Attach {
                        terminal: native_id.clone(),
                    },
                })
                .await
                .map_err(|e| RemoteError::new("terminal/unavailable", e.to_string(), json!({})))?;
            let attachment_id = held.receipt().id.clone();
            let mut stream_epoch = held.receipt().stream_epoch;
            let mut cursor = 0_u64;

            let taken_over = handle
                .terminal(PtyRequest::Operate {
                    operation: PtyOperation::Takeover {
                        terminal: native_id.clone(),
                        attachment: attachment_id.clone(),
                    },
                })
                .await;
            let mut controller_epoch = match taken_over {
                Ok(PtyReply::Terminal(t)) => t.controller_epoch,
                _ => held.receipt().terminal.controller_epoch,
            };
            let mut input_seq = 0_u64;
            let mut out_seq = initial_seq;
            let mut client_cmd_seq = 0_u64;

            yield Ok(json!({
                "type": "snapshot",
                "sequence": out_seq,
                "screen": initial_screen,
                "info": initial_info,
                "writable": true,
                "inputWindow": 64,
            }));

            let (frame_tx, mut frame_rx) = mpsc::channel::<Value>(64);
            let inner_stop = stop.child_token();

            let handle_up = handle.clone();
            let ctrl_up = ctrl.clone();
            let sid_up = session_id.clone();
            let tid_up = tid.clone();
            let nid_up = native_id.clone();
            let aid_up = attachment_id.clone();
            let tx_up = frame_tx.clone();
            let stop_up = inner_stop.clone();
            let uplink_task = tokio::spawn(async move {
                loop {
                    let cmd_opt = tokio::select! {
                        biased;
                        () = stop_up.cancelled() => break,
                        c = uplink.recv() => c,
                    };
                    let Some(cmd) = cmd_opt else {
                        break;
                    };
                    client_cmd_seq += 1;
                    let cmd_seq = cmd
                        .get("sequence")
                        .and_then(Value::as_u64)
                        .unwrap_or(client_cmd_seq);
                    let cmd_type = cmd.get("type").and_then(Value::as_str).unwrap_or("");
                    match cmd_type {
                        "write" => {
                            let data = cmd.get("data").and_then(Value::as_str).unwrap_or("");
                            input_seq += 1;
                            let _ = handle_up
                                .terminal(PtyRequest::Operate {
                                    operation: PtyOperation::Input {
                                        terminal: nid_up.clone(),
                                        attachment: aid_up.clone(),
                                        epoch: controller_epoch,
                                        sequence: input_seq,
                                        bytes: data.as_bytes().to_vec(),
                                    },
                                })
                                .await;
                            if tx_up
                                .send(json!({ "type": "ack", "sequence": cmd_seq }))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        "resize" => {
                            let cols = cmd.get("cols").and_then(Value::as_u64).unwrap_or(80) as u16;
                            let rows = cmd.get("rows").and_then(Value::as_u64).unwrap_or(24) as u16;
                            if let Ok(PtyReply::Terminal(t)) = handle_up
                                .terminal(PtyRequest::Operate {
                                    operation: PtyOperation::Resize {
                                        terminal: nid_up.clone(),
                                        attachment: aid_up.clone(),
                                        epoch: controller_epoch,
                                        size: PtySize {
                                            rows,
                                            columns: cols,
                                        },
                                    },
                                })
                                .await
                            {
                                controller_epoch = t.controller_epoch;
                                if let Some(info) = update_terminal_entry_info(
                                    &ctrl_up.terminals,
                                    &sid_up,
                                    &tid_up,
                                    Some((cols, rows)),
                                    &t,
                                ) {
                                    let _ = tx_up
                                        .send(json!({ "type": "state", "info": info, "writable": true }))
                                        .await;
                                }
                            }
                            if tx_up
                                .send(json!({ "type": "ack", "sequence": cmd_seq }))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        _ => {
                            if tx_up
                                .send(json!({ "type": "ack", "sequence": cmd_seq }))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });

            let handle_rd = handle;
            let ctrl_rd = ctrl;
            let sid_rd = session_id;
            let tid_rd = tid;
            let nid_rd = native_id;
            let aid_rd = attachment_id;
            let tx_rd = frame_tx;
            let stop_rd = inner_stop.clone();
            let reader_task = tokio::spawn(async move {
                let mut transient_errs = 0_u8;
                loop {
                    let read_res = tokio::select! {
                        biased;
                        () = stop_rd.cancelled() => break,
                        res = handle_rd.terminal(PtyRequest::Operate {
                            operation: PtyOperation::Read {
                                terminal: nid_rd.clone(),
                                attachment: aid_rd.clone(),
                                stream_epoch,
                                cursor,
                            },
                        }) => res,
                    };
                    match read_res {
                        Ok(PtyReply::Output(page)) => {
                            transient_errs = 0;
                            stream_epoch = page.stream_epoch;
                            cursor = page.next_cursor;
                            if !page.text.is_empty() {
                                out_seq += 1;
                                append_terminal_screen(
                                    &ctrl_rd.terminals,
                                    &sid_rd,
                                    &tid_rd,
                                    out_seq,
                                    &page.text,
                                );
                                if tx_rd
                                    .send(json!({
                                        "type": "output",
                                        "sequence": out_seq,
                                        "data": page.text,
                                    }))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            if !matches!(page.terminal.phase, PtyPhase::Running) {
                                if let Some(info) = update_terminal_entry_info(
                                    &ctrl_rd.terminals,
                                    &sid_rd,
                                    &tid_rd,
                                    None,
                                    &page.terminal,
                                ) {
                                    let _ = tx_rd
                                        .send(json!({ "type": "state", "info": info, "writable": false }))
                                        .await;
                                }
                                stop_rd.cancel();
                                break;
                            }
                        }
                        Ok(_) => break,
                        Err(_) if transient_errs < 3 => {
                            transient_errs += 1;
                            tokio::task::yield_now().await;
                        }
                        Err(_) => {
                            stop_rd.cancel();
                            break;
                        }
                    }
                }
            });

            loop {
                let next_frame = tokio::select! {
                    biased;
                    () = stop.cancelled() => None,
                    f = frame_rx.recv() => f,
                };
                let Some(frame) = next_frame else {
                    break;
                };
                yield Ok(frame);
            }

            inner_stop.cancel();
            uplink_task.abort();
            reader_task.abort();
            let _ = tokio::join!(uplink_task, reader_task);
            drop(held);
        }))
    }

    // ── Commands & Presets & Settings & Credentials ──

    async fn commands_execute(
        self: &Arc<Self>,
        caller: &CallOrigin,
        args: &Value,
    ) -> Result<Value, RemoteError> {
        let req = unwrap_request_obj(args);
        let sid_str = extract_scope_session_id(args).unwrap_or_default();
        let line_opt = args
            .get("line")
            .or_else(|| req.get("line"))
            .and_then(Value::as_str);
        let (parsed_name, parsed_input) = if let Some(line) = line_opt {
            let trimmed = line.trim().trim_start_matches('/');
            match trimmed.find(char::is_whitespace) {
                Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
                None => (trimmed, ""),
            }
        } else {
            let n = req
                .get("name")
                .or_else(|| req.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start_matches('/');
            let inp = req
                .get("rawInput")
                .or_else(|| req.get("arguments"))
                .and_then(Value::as_str)
                .unwrap_or("");
            (n, inp)
        };

        let mut exec_command_id = format!("cmd-{}", random_uuid_v4());
        let result_obj = match parsed_name {
            "export" => {
                if !parsed_input.is_empty() {
                    json!({
                        "kind": "error",
                        "text": "The Web /export command does not accept a path.",
                    })
                } else {
                    json!({
                        "kind": "success",
                        "text": "Session log download requested.",
                    })
                }
            }
            "compact" => {
                let sid = SessionId::new(&sid_str)
                    .map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
                let handle = self
                    .ingress
                    .scoped(caller.clone())
                    .attach(&sid)
                    .await
                    .map_err(|_| RemoteError::bad_request("session unavailable"))?;
                let _ = self
                    .history
                    .ensure_projected(caller, &sid_str, true)
                    .await;
                exec_command_id = format!("compact-{}", random_uuid_v4());
                let req_id = DomainRequestId::new(exec_command_id.clone())
                    .map_err(|e| RemoteError::internal(e.to_string()))?;
                handle
                    .compact(req_id)
                    .await
                    .map_err(|e| RemoteError::internal(e.to_string()))?;
                json!({
                    "kind": "success",
                    "text": "Conversation context compacted.",
                })
            }
            _ => json!({
                "kind": "success",
                "text": "",
            }),
        };
        Ok(json!({
            "commandId": exec_command_id,
            "result": result_obj,
        }))
    }

    async fn agent_presets_list(&self, caller: &CallOrigin) -> Value {
        if let Some(dispatch) = self
            .context
            .lookup_local::<rsi_api_protocol::ApiDispatchContract>()
        {
            let spec = rsi_configuration_api::agent_presets::AgentPresetsOperation::List.spec();
            if let Ok(invocation) = dispatch.admit(&spec.call(), caller.clone())
                && let Ok(req_bytes) = dispatch
                    .input_budget(spec.class)
                    .encode(&json!({}), spec.maximum_request_bytes)
                && let Ok(out) = invocation.invoke(req_bytes).await
                && let rsi_api_protocol::ApiOutput::Reply(msg) = out
                && let Ok(parsed) = serde_json::from_slice::<Value>(msg.json.as_bytes())
                && let Some(rows) = parsed.get("presets").and_then(Value::as_array)
            {
                let mapped: Vec<Value> = rows
                    .iter()
                    .filter_map(|row| {
                        let id = row.get("id")?.as_str()?;
                        let is_default = row
                            .get("is_default")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut entry = json!({
                            "id": id,
                            "isDefault": is_default,
                        });
                        if let Some(name) = row.get("name").and_then(Value::as_str) {
                            entry["name"] = json!(name);
                        } else {
                            entry["name"] = json!(id);
                        }
                        if let Some(desc) = row.get("description").and_then(Value::as_str) {
                            entry["description"] = json!(desc);
                        }
                        if let Some(broken) = row.get("broken").and_then(Value::as_str) {
                            entry["broken"] = json!(broken);
                        }
                        Some(entry)
                    })
                    .collect();
                if !mapped.is_empty() {
                    return json!({ "presets": mapped });
                }
            }
        }
        if let Some(comp) = self
            .context
            .lookup_local::<rsi_agent_composition_protocol::AgentCompositionContract>()
            && let Ok(default_id) = comp.default_preset_id().await
        {
            return json!({
                "presets": [{
                    "id": default_id.as_str(),
                    "isDefault": true,
                    "name": "Default",
                    "description": "Standard RSIversi coding agent",
                }],
            });
        }
        json!({
            "presets": [{
                "id": "default",
                "isDefault": true,
                "name": "Default",
                "description": "Standard RSIversi coding agent",
            }],
        })
    }

    async fn agent_presets_select(
        self: &Arc<Self>,
        caller: &CallOrigin,
        session_id: &str,
        preset_str: &str,
    ) -> Result<Value, RemoteError> {
        let sid = SessionId::new(session_id)
            .map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
        let preset_id = AgentPresetId::new(preset_str)
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;
        let handle = self
            .ingress
            .scoped(caller.clone())
            .attach(&sid)
            .await
            .map_err(|_| RemoteError::bad_request("session unavailable"))?;
        let _ = handle
            .select_agent_preset(preset_id)
            .await
            .map_err(|e| RemoteError::new("agent-preset/locked", e.to_string(), json!({})))?;
        let _ = self.history.ensure_projected(caller, session_id, false).await;
        Ok(json!(preset_str))
    }

    async fn settings_describe(&self, args: &Value) -> Value {
        let requested_ns = args
            .get("ns")
            .and_then(Value::as_str)
            .or_else(|| args.get(0).and_then(Value::as_str));
        let guard = self
            .ui_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let build_view = |ns: &str, val: &Value| {
            let rev = guard.revisions.get(ns).copied().unwrap_or(1);
            json!({
                "ns": ns,
                "autoGenerate": true,
                "schema": { "type": "object" },
                "value": val,
                "base": val,
                "user": val,
                "applies": "live",
                "secrets": [],
                "revision": rev,
            })
        };
        if let Some(ns) = requested_ns {
            let val = guard.values.get(ns).cloned().unwrap_or_else(|| json!({}));
            return build_view(ns, &val);
        }
        let views: Vec<Value> = guard
            .values
            .iter()
            .map(|(ns, val)| build_view(ns, val))
            .collect();
        json!({
            "writable": true,
            "hasDocument": true,
            "namespaces": views,
        })
    }

    async fn settings_write(&self, endpoint: &str, args: &Value) -> Result<Value, RemoteError> {
        let ns = req_field_str(args, "ns")
            .or_else(|_| arg_str(args, 0, "ns"))?;
        let patch = if endpoint == "settings/mutate" {
            args.get("ops").cloned().unwrap_or_else(|| json!([]))
        } else {
            args.get("patch")
                .or_else(|| args.get("section"))
                .or_else(|| args.get("value"))
                .or_else(|| args.get(1))
                .cloned()
                .unwrap_or_else(|| json!({}))
        };

        let view = {
            let mut guard = self
                .ui_settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let rev_num = *guard
                .revisions
                .entry(ns.clone())
                .and_modify(|r| *r += 1)
                .or_insert(2);
            let current = guard
                .values
                .entry(ns.clone())
                .or_insert_with(|| json!({}));
            if endpoint == "settings/replace" {
                *current = patch;
            } else if endpoint == "settings/mutate"
                && let Some(ops) = patch.as_array()
            {
                for op in ops {
                    let kind = op.get("op").and_then(Value::as_str).unwrap_or("");
                    let path_arr = op.get("path").and_then(Value::as_array);
                    if let Some(segs) = path_arr
                        && segs.len() == 1
                        && let Some(key) = segs[0].as_str()
                        && let Some(dst) = current.as_object_mut()
                    {
                        if kind == "set" {
                            dst.insert(
                                key.to_owned(),
                                op.get("value").cloned().unwrap_or(Value::Null),
                            );
                        } else if kind == "unset" {
                            dst.remove(key);
                        }
                    }
                }
            } else if let (Some(dst), Some(src)) = (current.as_object_mut(), patch.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            } else {
                *current = patch;
            }
            let updated_val = current.clone();
            if let Some(boot) = &self.boot_assets {
                boot.update_synced_settings(&ns, &updated_val);
            }
            json!({
                "ns": ns,
                "autoGenerate": true,
                "schema": { "type": "object" },
                "value": updated_val,
                "base": updated_val,
                "user": updated_val,
                "applies": "live",
                "secrets": [],
                "revision": rev_num,
            })
        };

        if ns == "agent-loop"
            && let Some(max_par) = view
                .get("value")
                .and_then(|v| v.get("maxParallelToolCalls"))
                .and_then(Value::as_u64)
            && let Some(access) = self.context.lookup_local::<SettingsAccessContract>()
            && let Some(reg) = self.context.lookup_local::<SettingsContract>()
            && let Ok(scope) = reg.scope("rsi.agent-loop")
            && let Ok((ver, _)) = scope.user_value(None).await
        {
            let _ = access
                .set_fields(
                    "rsi.agent-loop",
                    &ver,
                    [("max_parallel_tool_calls".to_owned(), json!(max_par))]
                        .into_iter()
                        .collect(),
                )
                .await;
        }

        Ok(view)
    }

    async fn credentials_describe(&self, args: &Value) -> Result<Value, RemoteError> {
        let refs_arr = args
            .get("refs")
            .and_then(Value::as_array)
            .or_else(|| args.get(0).and_then(Value::as_array))
            .ok_or_else(|| RemoteError::bad_request("invalid payload for credentials.describe"))?;
        if refs_arr.len() > 64 {
            return Err(RemoteError::bad_request("too many credential refs"));
        }
        let creds_svc = self.context.lookup_local::<CredentialsStatusContract>();
        let mem_creds = self
            .ui_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .credentials
            .clone();

        let mut out = Map::new();
        for item in refs_arr {
            let Some(r) = item.as_str() else {
                return Err(RemoteError::bad_request("invalid credential ref"));
            };
            if !is_valid_credential_ref(r) {
                return Err(RemoteError::bad_request("invalid credential ref syntax"));
            };
            let mut configured = false;
            let mut source = None;
            if mem_creds.contains_key(r) {
                configured = true;
                source = Some("user");
            } else if std::env::var_os(r).is_some_and(|v| !v.is_empty()) {
                configured = true;
                source = Some("env");
            } else if let Some(svc) = &creds_svc
                && let Ok(key) = map_credential_ref(r)
                && let Ok(status) = svc.status(&key).await
                && matches!(status.availability, CredentialAvailability::Configured { .. })
            {
                configured = true;
                source = Some("store");
            }
            let mut info = json!({
                "configured": configured,
                "writable": true,
            });
            if let Some(src) = source {
                info["source"] = json!(src);
            }
            out.insert(r.to_owned(), info);
        }
        Ok(Value::Object(out))
    }

    async fn credentials_set(&self, args: &Value) -> Result<Value, RemoteError> {
        let (r, val) = extract_cred_set(args)?;
        if !is_valid_credential_ref(&r) || val.is_empty() {
            return Err(RemoteError::bad_request("invalid payload for credentials.set"));
        }
        if let Some(svc) = self.context.lookup_local::<CredentialsAdminContract>()
            && let Ok(key) = map_credential_ref(&r)
            && let Ok(secret) = SecretValue::new(val.clone())
        {
            let _ = svc.set(&key, secret).await;
        }
        self.ui_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .credentials
            .insert(r, val);
        Ok(Value::Null)
    }

    async fn credentials_unset(&self, args: &Value) -> Result<Value, RemoteError> {
        let r = req_field_str(args, "ref")
            .or_else(|_| arg_str(args, 0, "ref"))?;
        if !is_valid_credential_ref(&r) {
            return Err(RemoteError::bad_request("invalid credential ref syntax"));
        }
        if let Some(svc) = self.context.lookup_local::<CredentialsAdminContract>()
            && let Ok(key) = map_credential_ref(&r)
        {
            let _ = svc.unset(&key).await;
        }
        self.ui_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .credentials
            .remove(&r);
        Ok(Value::Null)
    }

    fn plugin_inventory_list(&self) -> Value {
        let Some(boot) = &self.boot_assets else {
            return json!({
                "managementAvailable": true,
                "entries": [],
            });
        };
        let graph = boot.current_graph();
        let entries: Vec<Value> = graph
            .entries
            .iter()
            .map(|e| {
                json!({
                    "entryId": e.id,
                    "moduleName": e.id,
                    "enabled": true,
                    "fiberPhase": "active",
                })
            })
            .collect();
        json!({
            "managementAvailable": true,
            "entries": entries,
        })
    }

    fn plugin_manager_list_plugins(&self) -> Value {
        let Some(boot) = &self.boot_assets else {
            return json!([]);
        };
        let graph = boot.current_graph();
        let entries: Vec<Value> = graph
            .entries
            .iter()
            .map(|e| {
                json!({
                    "entryId": e.id,
                    "moduleName": e.id,
                    "enabled": true,
                    "fiberPhase": "active",
                    "readOnlyReason": "unaddressable",
                })
            })
            .collect();
        Value::Array(entries)
    }

    fn plugin_manager_list_bundles(&self) -> Value {
        let profile_opt = self
            .profile_dir
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(profile_dir) = profile_opt else {
            return json!([]);
        };
        let Ok(bytes) = std::fs::read(profile_dir.join("package.json")) else {
            return json!([]);
        };
        let Ok(manifest) = serde_json::from_slice::<Value>(&bytes) else {
            return json!([]);
        };
        let enabled_set: std::collections::HashSet<&str> = manifest
            .pointer("/dsh/profile/bundles")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut bundles = Vec::new();
        if let Some(deps) = manifest.get("dependencies").and_then(Value::as_object) {
            for (name, spec_val) in deps {
                if name == "@rsiversi/dsh-workbench" {
                    continue;
                }
                let raw_spec = spec_val.as_str().unwrap_or_default();
                let is_local = raw_spec.starts_with("file:");
                let mut entry = json!({
                    "name": name,
                    "official": false,
                    "availability": "profile",
                    "listedByDefault": true,
                    "enabled": enabled_set.contains(name.as_str()),
                    "installed": true,
                    "optional": false,
                    "removable": true,
                    "rows": [],
                    "overrides": [],
                });
                if is_local {
                    entry["source"] = json!(raw_spec);
                } else if !raw_spec.is_empty() {
                    entry["version"] = json!(raw_spec);
                    entry["source"] = json!(format!("{name}@{raw_spec}"));
                    entry["update"] = json!("registry");
                }
                bundles.push(entry);
            }
        }
        Value::Array(bundles)
    }
}

/// Arc-holding `StreamOpener` adapter around `Arc<GatewayControllers>`.
#[derive(Clone, Debug)]
pub(crate) struct GatewayStreamOpener(pub Arc<GatewayControllers>);

impl StreamOpener for GatewayStreamOpener {
    #[allow(clippy::too_many_lines)]
    fn open_stream(
        &self,
        endpoint: &str,
        payload: Value,
        uplink: mpsc::Receiver<Value>,
        stop: CancellationToken,
        caller: CallOrigin,
    ) -> Result<BoxJsonStream, RemoteError> {
        let ctrl = &self.0;
        if endpoint == "$events" {
            return ctrl.event_hub.open_events_stream(&payload);
        }
        let args = payload
            .get("args")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let req_obj = unwrap_request_obj(&args);

        match endpoint {
            "pluginEvents/follow" => {
                let graph = ctrl
                    .boot_assets
                    .as_ref()
                    .map(|b| serde_json::to_value(b.current_graph()).unwrap_or_else(|_| json!({})))
                    .unwrap_or_else(|| json!({ "rev": "0", "release": { "version": "0.2.3-alpha.3" }, "entries": [], "batches": [] }));
                let mut rx = ctrl.boot_assets.as_ref().map(|b| b.subscribe_graph());
                Ok(Box::pin(stream! {
                    yield Ok(json!({ "type": "baseline", "graph": graph }));
                    if let Some(ref mut r) = rx {
                        while let Ok(ev) = r.recv().await {
                            yield Ok(ev);
                        }
                    } else {
                        stop.cancelled().await;
                    }
                }))
            }
            "remoteAccess/follow" => Ok(Box::pin(stream! {
                yield Ok(json!({ "type": "baseline", "owner": true }));
                stop.cancelled().await;
            })),
            "sessionStatus/follow" => {
                let initial = ctrl.event_hub.session_status_baseline();
                let mut rx = ctrl.event_hub.session_status_tx.subscribe();
                Ok(Box::pin(stream! {
                    yield Ok(json!({ "type": "baseline", "items": initial }));
                    while let Ok(ev) = rx.recv().await {
                        yield Ok(ev);
                    }
                }))
            }
            "workspace/follow" => Ok(ctrl.workspace_follow_stream(caller)),
            "session/control" => {
                let initial = ctrl.history.control_baseline();
                let mut rx = ctrl.event_hub.projection_tx.subscribe();
                Ok(Box::pin(stream! {
                    yield Ok(json!({ "type": "baseline", "value": initial }));
                    while let Ok((_, frame)) = rx.recv().await {
                        yield Ok(frame);
                    }
                }))
            }
            "session/follow" => {
                Ok(ctrl.history.follow_session_stream(caller, req_obj.clone()))
            }
            "session/observeEvent" => {
                let target_sid = req_obj
                    .get("address")
                    .and_then(|a| {
                        a.get("sessionId")
                            .or_else(|| a.get("childSessionId"))
                            .and_then(Value::as_str)
                    })
                    .or_else(|| req_obj.get("sessionId").and_then(Value::as_str))
                    .ok_or_else(|| RemoteError::bad_request("missing session address"))?
                    .to_owned();
                let mut rx = ctrl.event_hub.session_event_tx.subscribe();
                Ok(Box::pin(stream! {
                    yield Ok(json!({ "type": "ready" }));
                    while let Ok((sid, ev)) = rx.recv().await {
                        if sid == target_sid {
                            yield Ok(json!({ "type": "event", "event": ev }));
                        }
                    }
                }))
            }
            "session/observeProjections" => {
                let target_sid = req_field_str(&args, "sessionId")?;
                let mut rx = ctrl.event_hub.projection_tx.subscribe();
                Ok(Box::pin(stream! {
                    yield Ok(json!({ "type": "ready" }));
                    while let Ok((sid, frame)) = rx.recv().await {
                        if sid == target_sid {
                            yield Ok(json!({
                                "type": "projection",
                                "seq": frame.get("seq").cloned().unwrap_or_else(|| json!(0)),
                                "changes": frame.get("changes").cloned().unwrap_or_else(|| json!([])),
                            }));
                        }
                    }
                }))
            }
            "session/observeState" => {
                let target_sid = req_field_str(&args, "sessionId")?;
                Ok(ctrl.history.observe_state_stream(caller, target_sid))
            }
            "workspaceFiles/changes" => {
                let sid = extract_scope_session_id(&args)?;
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .or_else(|| args.get(1).and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                Ok(ctrl.workspace_files.watch_changes(caller, sid, path))
            }
            "terminal/watch" => {
                let sid = extract_scope_session_id(&args)?;
                Ok(ctrl.open_terminal_watch(sid))
            }
            "terminal/retain" => {
                let sid = extract_scope_session_id(&args)?;
                let tid = arg_str(&args, 1, "id")?;
                ctrl.open_terminal_retain(sid, tid, stop)
            }
            "terminal/attach" => {
                let sid = extract_scope_session_id(&args)?;
                let tid = arg_str(&args, 1, "id")?;
                ctrl.open_terminal_attach(caller, sid, tid, uplink, stop)
            }
            "mcpManager/watch" | "schedule/watch" => {
                Ok(Box::pin(stream! {
                    yield Ok(json!([]));
                    stop.cancelled().await;
                }))
            }
            "connectors/watchServers" => Ok(Box::pin(stream! {
                yield Ok(json!({ "available": false }));
                stop.cancelled().await;
            })),
            "connectorAccounts/watch" => Ok(Box::pin(stream! {
                yield Ok(json!({ "accounts": [] }));
                stop.cancelled().await;
            })),
            "account/watch" => Ok(Box::pin(stream! {
                yield Ok(json!({
                    "type": "snapshot",
                    "state": default_account_view(),
                }));
                stop.cancelled().await;
            })),
            "productAnalytics/watchPolicy" => Ok(Box::pin(stream! {
                yield Ok(json!(false));
                stop.cancelled().await;
            })),
            "job/list" => Ok(Box::pin(stream! {
                yield Ok(json!({ "type": "baseline", "items": [] }));
                stop.cancelled().await;
            })),
            "readAloud/follow" => Ok(Box::pin(stream! {
                yield Ok(json!({ "state": "unavailable" }));
                stop.cancelled().await;
            })),
            "speech/follow" => Ok(Box::pin(stream! {
                yield Ok(json!({
                    "providers": [],
                    "selection": { "mode": "auto", "providerId": "", "language": "auto" },
                    "maxAudioBytes": 26_214_400,
                    "maxDurationSeconds": 600,
                }));
                stop.cancelled().await;
            })),
            "account/watchExpiry"
            | "toolResults/watch"
            | "job/follow"
            | "userQuestions/attachWait"
            | "frameForwarding/events"
            | "officePreview/events"
            | "forgePanel/extensions"
            | "forgePanel/reviewCount"
            | "forgePanel/changeRequestStates" => Ok(Box::pin(stream! {
                if false {
                    yield Ok(Value::Null);
                }
                stop.cancelled().await;
            })),
            _ => Err(RemoteError::unavailable(
                endpoint,
                format!("stream endpoint \"{endpoint}\" is not registered"),
            )),
        }
    }
}

fn default_account_view() -> Value {
    json!({
        "status": "signed-out",
        "attempt": Value::Null,
        "links": {
            "usageUrl": "https://platform.deepseek.com/usage",
            "topUpUrl": "https://platform.deepseek.com/top_up",
        }
    })
}

fn pty_phase_state(phase: &PtyPhase) -> &'static str {
    match phase {
        PtyPhase::Running => "running",
        PtyPhase::Exited { .. } => "exited",
        PtyPhase::Failed { .. } => "failed",
    }
}

fn pty_phase_exit_code(phase: &PtyPhase) -> Value {
    match phase {
        PtyPhase::Exited { exit_code, .. } => json!(exit_code),
        _ => Value::Null,
    }
}

fn map_credential_ref(raw: &str) -> rsi_credentials_protocol::Result<CredentialRef> {
    if raw.eq_ignore_ascii_case("DEEPSEEK_API_KEY") {
        CredentialRef::new(rsi_meta::PluginId::from("rsi.ai.deepseek"), "api_key")
    } else {
        CredentialRef::new(rsi_meta::PluginId::from("dsh.credentials"), raw)
    }
}

fn update_terminal_entry_info(
    reg: &TerminalRegistry,
    session_id: &str,
    tid: &str,
    dims: Option<(u16, u16)>,
    term: &PtyTerminal,
) -> Option<Value> {
    let out = {
        let mut guard = reg
            .by_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_mut(session_id)?.get_mut(tid)?;
        if let Some((cols, rows)) = dims {
            entry.info["cols"] = json!(cols);
            entry.info["rows"] = json!(rows);
        }
        entry.info["state"] = json!(pty_phase_state(&term.phase));
        entry.info["exitCode"] = pty_phase_exit_code(&term.phase);
        entry.info.clone()
    };
    reg.notify(session_id);
    Some(out)
}

fn append_terminal_screen(
    reg: &TerminalRegistry,
    session_id: &str,
    tid: &str,
    seq: u64,
    chunk: &str,
) {
    let mut guard = reg
        .by_session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = guard.get_mut(session_id).and_then(|m| m.get_mut(tid)) {
        entry.sequence = seq;
        entry.screen_tail.push_str(chunk);
        if entry.screen_tail.len() > 256 * 1024 {
            let mut cut = entry.screen_tail.len() - 192 * 1024;
            while !entry.screen_tail.is_char_boundary(cut) {
                cut += 1;
            }
            entry.screen_tail.drain(..cut);
        }
    }
}

async fn wait_optional_watch(
    rx: &mut Option<tokio::sync::watch::Receiver<u64>>,
) -> Result<(), tokio::sync::watch::error::RecvError> {
    match rx {
        Some(r) => r.changed().await,
        None => std::future::pending().await,
    }
}

fn unwrap_request_obj(args: &Value) -> &Value {
    if let Some(req) = args.get("request")
        && req.is_object()
    {
        return req;
    }
    if let Some(req) = args.get("_request")
        && req.is_object()
    {
        return req;
    }
    if let Some(first) = args.get(0) {
        return first;
    }
    args
}

fn extract_scope_session_id(args: &Value) -> Result<String, RemoteError> {
    for key in ["workspaceFileScopeId", "agentId", "sessionId", "childSessionId"] {
        if let Some(s) = args.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return Ok(s.to_owned());
        }
    }
    let req = unwrap_request_obj(args);
    for key in ["workspaceFileScopeId", "agentId", "sessionId", "childSessionId"] {
        if let Some(s) = req.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return Ok(s.to_owned());
        }
    }
    if let Some(s) = req.as_str().filter(|s| !s.is_empty()) {
        return Ok(s.to_owned());
    }
    Err(RemoteError::bad_request("missing sessionId"))
}

fn req_field_str(args: &Value, field: &str) -> Result<String, RemoteError> {
    if let Some(s) = args.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Ok(s.to_owned());
    }
    let req = unwrap_request_obj(args);
    if let Some(s) = req.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Ok(s.to_owned());
    }
    Err(RemoteError::bad_request(format!("missing {field}")))
}

fn arg_str(args: &Value, positional_idx: usize, field: &str) -> Result<String, RemoteError> {
    if let Some(s) = args.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Ok(s.to_owned());
    }
    if let Some(s) = args
        .get(positional_idx)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Ok(s.to_owned());
    }
    req_field_str(args, field)
}

fn is_valid_credential_ref(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn extract_cred_set(args: &Value) -> Result<(String, String), RemoteError> {
    if let Some(r) = args.get("ref").and_then(Value::as_str)
        && let Some(v) = args.get("value").and_then(Value::as_str)
    {
        return Ok((r.to_owned(), v.to_owned()));
    }
    if let Some(r) = args.get(0).and_then(Value::as_str)
        && let Some(v) = args.get(1).and_then(Value::as_str)
    {
        return Ok((r.to_owned(), v.to_owned()));
    }
    if let Some(obj) = args.get(0)
        && let Some(r) = obj.get("ref").and_then(Value::as_str)
        && let Some(v) = obj.get("value").and_then(Value::as_str)
    {
        return Ok((r.to_owned(), v.to_owned()));
    }
    Err(RemoteError::bad_request("invalid credentials.set payload"))
}
