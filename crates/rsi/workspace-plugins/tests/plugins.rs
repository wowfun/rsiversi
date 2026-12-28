#![allow(clippy::too_many_lines)]

use futures_util::StreamExt as _;
use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiDispatch as _, ApiError, ApiOutput, AuthenticatedDevice, CallOrigin, DeviceId,
};
use rsi_execution::{ExecutionLocation, ExecutionTargetId};
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, PluginFactory, PreparedActivation, ResolvedFactory,
    Runtime, UpdateMode,
};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{SessionError, SessionLifecycle, SessionReadLease, SessionReads};
use rsi_session_surfaces::{
    MountSurfaceRequest, SessionSurfaces, SurfaceActionSpec, SurfacePayload, SurfaceSlot,
};
use rsi_session_surfaces_api::SandboxCapability;
use rsi_settings::SettingsFactory;
use rsi_settings_protocol::{
    SettingsContract, SettingsDocument, SettingsError, SettingsProvider, SettingsProviderContract,
    SettingsSection,
};
use rsi_ui_protocol::{UiElement, UiView};
use rsi_workspace_plugins::{
    ConfigurationAdmission, GraduateSurfaceReceipt, GraduateSurfaceRequest,
    ListWorkspacePluginsRequest, LoadWorkspacePluginRequest, LoadedWorkspacePlugin,
    PluginApprovalState, SetWorkspacePluginApprovalRequest, WorkspacePluginApprovalReceipt,
    WorkspacePluginDomainError, WorkspacePlugins, WorkspacePluginsApi, WorkspacePluginsListReply,
    settings_spec,
};
use rsi_workspace_plugins_api::{
    graduate_operation, list_operation, load_operation, observe_operation, set_approval_operation,
};
use rsi_workspace_protocol::{
    ExecutionCoordinates, WorkspaceCursor, WorkspaceDisplayOrder, WorkspaceError, WorkspaceId,
    WorkspaceIngress, WorkspaceKey, WorkspaceOrderSeed, WorkspacePage, WorkspaceRecord,
    WorkspaceRegistry, WorkspaceStatus,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct StubOwnerAdmission {
    owner_devices: BTreeSet<DeviceId>,
    total_leases_acquired: Arc<std::sync::atomic::AtomicUsize>,
}

struct TrackedLeaseGuard(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for TrackedLeaseGuard {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

impl ConfigurationAdmission for StubOwnerAdmission {
    fn admit_owner(
        &self,
        origin: &CallOrigin,
    ) -> rsi_api_protocol::Result<Box<dyn std::any::Any + Send + Sync>> {
        match origin {
            CallOrigin::Local => Ok(Box::new(TrackedLeaseGuard(Arc::clone(
                &self.total_leases_acquired,
            )))),
            CallOrigin::Device(dev)
                if !dev.revoked.is_cancelled() && self.owner_devices.contains(&dev.id) =>
            {
                Ok(Box::new(TrackedLeaseGuard(Arc::clone(
                    &self.total_leases_acquired,
                ))))
            }
            CallOrigin::Device(_) | CallOrigin::Ingress(_) => Err(ApiError::Unauthorized),
        }
    }
}

#[derive(Debug)]
struct StubWorkspaceRegistry {
    records: Mutex<BTreeMap<WorkspaceId, WorkspaceRecord>>,
}

impl StubWorkspaceRegistry {
    fn new(record: WorkspaceRecord) -> Arc<Self> {
        Arc::new(Self {
            records: Mutex::new(BTreeMap::from([(record.id.clone(), record)])),
        })
    }
}

#[async_trait::async_trait]
impl WorkspaceRegistry for StubWorkspaceRegistry {
    async fn get(&self, id: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        self.records
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| WorkspaceError::Unknown(id.clone()))
    }

    async fn find(
        &self,
        key: &WorkspaceKey,
    ) -> rsi_workspace_protocol::Result<Option<WorkspaceRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .values()
            .find(|r| &WorkspaceKey::from_coordinates(&r.coordinates) == key)
            .cloned())
    }

    async fn list(
        &self,
        _after: Option<WorkspaceCursor>,
        _limit: usize,
    ) -> rsi_workspace_protocol::Result<WorkspacePage> {
        Ok(WorkspacePage {
            records: self.records.lock().unwrap().values().cloned().collect(),
            next: None,
        })
    }

    async fn order_seed(&self) -> rsi_workspace_protocol::Result<WorkspaceOrderSeed> {
        Err(WorkspaceError::Capacity)
    }

    async fn display_order(&self) -> rsi_workspace_protocol::Result<WorkspaceDisplayOrder> {
        Err(WorkspaceError::Capacity)
    }

    async fn insert_before(
        &self,
        _id: &WorkspaceId,
        _before: Option<&WorkspaceId>,
    ) -> rsi_workspace_protocol::Result<WorkspaceDisplayOrder> {
        Err(WorkspaceError::Capacity)
    }

    async fn register_at(
        &self,
        location: &ExecutionLocation,
        path: &Path,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        let coords =
            ExecutionCoordinates::new(location.clone(), path.to_string_lossy().into_owned())
                .unwrap();
        let rec = WorkspaceRecord::new(WorkspaceId::from_bytes([7; 32]), coords);
        self.records
            .lock()
            .unwrap()
            .insert(rec.id.clone(), rec.clone());
        Ok(rec)
    }

    async fn status(&self, _id: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceStatus> {
        Ok(WorkspaceStatus::Ok)
    }

    async fn check_folders(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<Vec<rsi_workspace_protocol::WorkspaceStatus>> {
        unreachable!("folder checks are not used by this fixture")
    }
    async fn update(
        &self,
        _id: &WorkspaceId,
        _name: Option<rsi_workspace_protocol::WorkspaceName>,
        _: Option<Vec<String>>,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        Err(WorkspaceError::Capacity)
    }

    async fn delete_registration(&self, _id: &WorkspaceId) -> rsi_workspace_protocol::Result<bool> {
        Ok(false)
    }
}

#[derive(Debug)]
struct StubWorkspaceIngress {
    registry: Arc<StubWorkspaceRegistry>,
}

#[async_trait::async_trait]
impl WorkspaceIngress for StubWorkspaceIngress {
    async fn admit_use(
        &self,
        _: &CallOrigin,
        _: &WorkspaceId,
    ) -> rsi_workspace_protocol::Result<Box<dyn Send + Sync>> {
        Err(WorkspaceError::Api(ApiError::Unauthorized))
    }

    async fn initialize_default(
        &self,
        _: CallOrigin,
        _: &dyn rsi_workspace_protocol::DefaultWorkspacePolicy,
    ) -> rsi_workspace_protocol::Result<Option<WorkspaceRecord>> {
        unreachable!("first use belongs to the default workspace operation")
    }
    fn scoped(&self, _origin: CallOrigin) -> Arc<dyn WorkspaceRegistry> {
        self.registry.clone()
    }

    async fn local_coordinates(
        &self,
        _origin: CallOrigin,
        path: &Path,
    ) -> rsi_workspace_protocol::Result<ExecutionCoordinates> {
        ExecutionCoordinates::new(
            ExecutionLocation::Local,
            path.to_string_lossy().into_owned(),
        )
        .map_err(|e| WorkspaceError::InvalidInput(e.to_string()))
    }

    async fn register_local(
        &self,
        _origin: CallOrigin,
        path: &Path,
    ) -> rsi_workspace_protocol::Result<(WorkspaceRecord, bool)> {
        let rec = self
            .registry
            .register_at(&ExecutionLocation::Local, path)
            .await?;
        Ok((rec, true))
    }
}

type SessionEntry = (Arc<SessionHeader>, Arc<SessionLifecycle>);

#[derive(Debug)]
struct StubSessionReads {
    headers: Mutex<BTreeMap<SessionId, SessionEntry>>,
}

impl StubSessionReads {
    fn new() -> Self {
        Self {
            headers: Mutex::new(BTreeMap::new()),
        }
    }

    fn insert_local(&self, session_id: &SessionId, cwd: &str) {
        let header = SessionHeader::new_local(
            session_id.clone(),
            1,
            cwd,
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "standard",
                "",
                rsi_ai_protocol::ModelRef::new("deepseek", "deepseek-chat").unwrap(),
                SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        self.headers.lock().unwrap().insert(
            session_id.clone(),
            (Arc::new(header), Arc::new(SessionLifecycle::default())),
        );
    }
}

#[async_trait::async_trait]
impl SessionReads for StubSessionReads {
    async fn acquire(
        &self,
        _origin: CallOrigin,
        target: &SessionId,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        let map = self.headers.lock().unwrap();
        let Some((header, gate)) = map.get(target) else {
            return Err(SessionError::NotFound("session".into()));
        };
        let activity = gate.attach()?.read()?;
        Ok(SessionReadLease::new(
            Arc::clone(header),
            CancellationToken::new(),
            None,
            (),
            activity,
        ))
    }
}

#[derive(Clone, Debug, Default)]
struct DurableTestSettingsProvider {
    document: Arc<Mutex<SettingsDocument>>,
}

#[async_trait::async_trait]
impl SettingsProvider for DurableTestSettingsProvider {
    fn writable(&self) -> bool {
        true
    }

    async fn load(&self) -> rsi_settings_protocol::Result<SettingsDocument> {
        Ok(self.document.lock().unwrap().clone())
    }

    async fn compare_and_set(
        &self,
        namespace: &str,
        expected: Option<SettingsSection>,
        replacement: Option<SettingsSection>,
    ) -> rsi_settings_protocol::Result<()> {
        let mut doc = self.document.lock().unwrap();
        if doc.get(namespace) != expected.as_ref() {
            return Err(SettingsError::ConcurrentDocumentChange);
        }
        match replacement {
            Some(v) => {
                doc.insert(namespace.to_owned(), v);
            }
            None => {
                doc.remove(namespace);
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl PluginFactory for DurableTestSettingsProvider {
    fn prepare(&self, _desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(serde_json::Value::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let provider: Arc<dyn SettingsProvider> = Arc::new(self.clone());
        let supply = plan
            .context()
            .provide_local::<SettingsProviderContract>(provider)?;
        plan.defer(
            "withdraw durable test Settings provider",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

async fn boot_settings_runtime(provider_factory: Arc<DurableTestSettingsProvider>) -> Runtime {
    let runtime = Runtime::default();
    for (name, factory) in [
        ("provider", provider_factory as Arc<dyn PluginFactory>),
        ("settings", Arc::new(SettingsFactory)),
    ] {
        runtime
            .root()
            .apply(
                ResolvedFactory::linked(name, "1", UpdateMode::Replayable, factory),
                json!(null),
            )
            .await
            .unwrap();
    }
    runtime
}

async fn invoke_op<Req: serde::Serialize>(
    reg: &ApiRegistry,
    spec: &rsi_api_protocol::OperationSpec,
    origin: CallOrigin,
    req: &Req,
) -> rsi_api_protocol::Result<ApiOutput> {
    let inv = reg.admit(&spec.call(), origin)?;
    let bytes = inv.input_budget().encode(req, spec.maximum_request_bytes)?;
    inv.invoke(bytes).await
}

async fn assert_remote_observation_finishes(
    registry: &ApiRegistry,
    workspaces: &StubWorkspaceRegistry,
) {
    let workspace_id = WorkspaceId::from_bytes([0xaf; 32]);
    let location = ExecutionLocation::Ssh {
        target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
    };
    let remote = WorkspaceRecord::new(
        workspace_id.clone(),
        ExecutionCoordinates::new(location, "/remote").unwrap(),
    );
    workspaces
        .records
        .lock()
        .unwrap()
        .insert(workspace_id.clone(), remote);
    let ApiOutput::Stream(mut stream) = invoke_op(
        registry,
        &observe_operation(),
        CallOrigin::Local,
        &ListWorkspacePluginsRequest {
            workspace_id: workspace_id.clone(),
        },
    )
    .await
    .unwrap() else {
        panic!("expected a stream")
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let message = stream.next().await.unwrap().unwrap();
        let inventory: WorkspacePluginsListReply =
            serde_json::from_slice(message.json.as_bytes()).unwrap();
        assert_eq!(inventory.workspace_id, workspace_id);
        assert!(!inventory.supported_location);
        assert!(inventory.plugins.is_empty());
        assert!(stream.next().await.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn graduation_delivery_hash_mtime_spoof_interrupted_stage_non_owner_403_and_restart_roundtrip()
 {
    let ws_temp = tempfile::tempdir().unwrap();
    let ws_canonical =
        rsi_workspace_protocol::canonical_native_path(ws_temp.path().canonicalize().unwrap());
    let ws_str = ws_canonical.to_str().unwrap().to_owned();
    let ws_id = WorkspaceId::from_bytes([0x11; 32]);
    let ws_rec = WorkspaceRecord::new(
        ws_id.clone(),
        ExecutionCoordinates::new(ExecutionLocation::Local, ws_str.clone()).unwrap(),
    );

    let provider_factory = Arc::new(DurableTestSettingsProvider::default());
    let runtime1 = boot_settings_runtime(provider_factory.clone()).await;
    let settings1 = runtime1.root().lookup_local::<SettingsContract>().unwrap();
    let settings_reg1 = settings1.register(settings_spec()).unwrap();
    let owner1 = Arc::new(WorkspacePlugins::new(settings_reg1.scope));

    let owner_dev_id = DeviceId::from_bytes([1; 16]);
    let lease_completions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let owner_policy: Arc<dyn ConfigurationAdmission> = Arc::new(StubOwnerAdmission {
        owner_devices: BTreeSet::from([owner_dev_id.clone()]),
        total_leases_acquired: Arc::clone(&lease_completions),
    });
    let workspaces = StubWorkspaceRegistry::new(ws_rec.clone());
    let ws_ingress: Arc<dyn WorkspaceIngress> = Arc::new(StubWorkspaceIngress {
        registry: workspaces.clone(),
    });
    let reads = Arc::new(StubSessionReads::new());
    let surfaces = Arc::new(SessionSurfaces::default());
    let s1 = SessionId::new("sess-grad-1").unwrap();

    reads.insert_local(&s1, &ws_str);

    let sbx_mount = surfaces
        .mount(
            &s1,
            None,
            MountSurfaceRequest {
                surface_id: "live_sbx".into(),
                slot: SurfaceSlot::RightDockTab,
                payload: SurfacePayload::SandboxEsm {
                    title: "Graduated Chart".into(),
                    module_js: "export function render(root) { root.textContent = 'v100'; }".into(),
                    style_css: Some("#sandbox-root { font-weight: 600; }".into()),
                    props: json!({ "limit": 10, "samples": vec![0; 28 * 1024] }),
                    capabilities: vec![
                        SandboxCapability::PrefillPrompt,
                        SandboxCapability::WorkspaceReadText,
                    ],
                },
            },
        )
        .unwrap();

    let decl_mount = surfaces
        .mount(
            &s1,
            None,
            MountSurfaceRequest {
                surface_id: "live_decl".into(),
                slot: SurfaceSlot::TranscriptCard,
                payload: SurfacePayload::Declarative {
                    view: UiView {
                        title: "Graduated Checklist".into(),
                        elements: vec![
                            UiElement::Text {
                                text: "Saved checklist".into(),
                            },
                            UiElement::Button {
                                action: "ask".into(),
                                label: "Prefill".into(),
                                value: json!(null),
                            },
                        ],
                    },
                    actions: BTreeMap::from([(
                        "ask".into(),
                        SurfaceActionSpec::PrefillPrompt {
                            template: "Run release check".into(),
                        },
                    )]),
                },
            },
        )
        .unwrap();

    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry1 = ApiRegistry::new(execution);
    let api1 = WorkspacePluginsApi::register(
        &registry1,
        Arc::clone(&owner1),
        owner_policy.clone(),
        ws_ingress.clone(),
        reads.clone(),
        surfaces,
    )
    .unwrap();

    assert_remote_observation_finishes(&registry1, &workspaces).await;

    // 1. Leave an interrupted `.stage-orphan` directory before graduation:
    //    `list/1` must ignore it AND the first graduation write must reclaim it!
    let stale_stage = ws_canonical.join(".rsi/plugins/.stage-orphan1234");
    std::fs::create_dir_all(&stale_stage).unwrap();
    std::fs::write(stale_stage.join("partial.tmp"), b"interrupted").unwrap();

    let list_spec = list_operation();
    let ApiOutput::Reply(rep_list0) = invoke_op(
        &registry1,
        &list_spec,
        CallOrigin::Local,
        &ListWorkspacePluginsRequest {
            workspace_id: ws_id.clone(),
        },
    )
    .await
    .unwrap() else {
        panic!("expected reply");
    };
    let list0: WorkspacePluginsListReply =
        serde_json::from_slice(rep_list0.json.as_bytes()).unwrap();
    assert!(list0.supported_location);
    assert!(
        list0.plugins.is_empty(),
        "dot-prefixed .stage-* must be ignored by discovery"
    );

    // 2. Paired non-owner device MUST receive 403 Unauthorized on BOTH `graduate/1` and `set-approval/1`!
    let non_owner = CallOrigin::Device(AuthenticatedDevice::new(
        DeviceId::from_bytes([9; 16]),
        CancellationToken::new(),
    ));
    let grad_spec = graduate_operation();
    let grad_req = GraduateSurfaceRequest {
        session_id: s1.as_str().into(),
        surface_id: "live_sbx".into(),
        expected_revision: sbx_mount.revision,
        plugin_id: "latency_chart".into(),
        overwrite: false,
    };
    let res_unauth_grad = invoke_op(&registry1, &grad_spec, non_owner.clone(), &grad_req).await;
    assert!(matches!(res_unauth_grad, Err(ApiError::Unauthorized)));

    let approve_spec = set_approval_operation();
    let res_unauth_app = invoke_op(
        &registry1,
        &approve_spec,
        non_owner,
        &SetWorkspacePluginApprovalRequest {
            workspace_id: ws_id.clone(),
            plugin_id: "latency_chart".into(),
            expected_content_sha256: "a".repeat(64),
            enabled: true,
            remove: false,
        },
    )
    .await;
    assert!(matches!(res_unauth_app, Err(ApiError::Unauthorized)));

    let outside = GraduateSurfaceRequest {
        plugin_id: "../outside".into(),
        ..grad_req.clone()
    };
    assert!(matches!(
        invoke_op(&registry1, &grad_spec, CallOrigin::Local, &outside).await,
        Err(ApiError::Invalid(_))
    ));

    // A stale revision must fail before staging.
    let Err(ApiError::Domain(stale_grad_bytes)) = invoke_op(
        &registry1,
        &grad_spec,
        CallOrigin::Local,
        &GraduateSurfaceRequest {
            expected_revision: sbx_mount.revision + 99,
            ..grad_req.clone()
        },
    )
    .await
    else {
        panic!("expected stale_surface_revision domain error");
    };
    let stale_grad_err: WorkspacePluginDomainError =
        serde_json::from_slice(stale_grad_bytes.as_bytes()).unwrap();
    assert_eq!(stale_grad_err.code, "stale_surface_revision");

    // 3. Rapid concurrent double-click graduation (`overwrite: false`) by `browser_owner` device serializes cleanly!
    let browser_owner = CallOrigin::Device(AuthenticatedDevice::new(
        owner_dev_id,
        CancellationToken::new(),
    ));
    let (g1, g2) = tokio::join!(
        invoke_op(&registry1, &grad_spec, browser_owner.clone(), &grad_req),
        invoke_op(&registry1, &grad_spec, browser_owner.clone(), &grad_req),
    );
    let mut ok_receipts = Vec::new();
    let mut err_codes = Vec::new();
    for g in [g1, g2] {
        match g {
            Ok(ApiOutput::Reply(rep)) => {
                let r: GraduateSurfaceReceipt =
                    serde_json::from_slice(rep.json.as_bytes()).unwrap();
                ok_receipts.push(r);
            }
            Err(ApiError::Domain(dom)) => {
                let e: WorkspacePluginDomainError = serde_json::from_slice(dom.as_bytes()).unwrap();
                assert_eq!(e.code, "already_exists", "{}", e.message);
                err_codes.push(e.code);
            }
            other => panic!("unexpected double-click graduation result: {other:?}"),
        }
    }
    assert_eq!(ok_receipts.len(), 1);
    assert_eq!(err_codes, vec!["already_exists".to_owned()]);
    assert!(
        !stale_stage.exists(),
        "interrupted .stage-* tree must be reclaimed"
    );
    assert!(
        lease_completions.load(std::sync::atomic::Ordering::Acquire) >= 3,
        "R6: ConfigurationLease must be acquired and retained through completion"
    );

    // Also graduate declarative surface!
    let decl_grad = invoke_op(
        &registry1,
        &grad_spec,
        browser_owner,
        &GraduateSurfaceRequest {
            session_id: s1.as_str().into(),
            surface_id: "live_decl".into(),
            expected_revision: decl_mount.revision,
            plugin_id: "release_checklist".into(),
            overwrite: false,
        },
    )
    .await
    .unwrap();
    let ApiOutput::Reply(decl_rep) = decl_grad else {
        panic!("expected reply");
    };
    let _decl_receipt: GraduateSurfaceReceipt =
        serde_json::from_slice(decl_rep.json.as_bytes()).unwrap();

    // The 56 KiB sample array fits the props limit but indentation alone can exceed the manifest limit.
    let ApiOutput::Reply(rep_list_approved) = invoke_op(
        &registry1,
        &list_spec,
        CallOrigin::Local,
        &ListWorkspacePluginsRequest {
            workspace_id: ws_id.clone(),
        },
    )
    .await
    .unwrap() else {
        panic!("expected list reply");
    };
    let list_approved: WorkspacePluginsListReply =
        serde_json::from_slice(rep_list_approved.json.as_bytes()).unwrap();
    assert_eq!(list_approved.plugins.len(), 2);
    for p in &list_approved.plugins {
        assert_eq!(p.approval_state, PluginApprovalState::Approved);
        assert!(
            p.loaded.is_some(),
            "S2: Approved plugin `{}` must carry verified inline loaded payload from single-read scan",
            p.plugin_id
        );
    }

    // R3: Simulate crash mid-overwrite (`latency_chart` renamed to `.backup-latency_chart` before new stage landed):
    // `load/1` (and `list/1` / `graduate/1`) MUST restore `.backup-latency_chart -> latency_chart` instead of losing it!
    let live_dir_path = ws_canonical.join(".rsi/plugins/latency_chart");
    let backup_dir_path = ws_canonical.join(".rsi/plugins/.backup-latency_chart");
    std::fs::rename(&live_dir_path, &backup_dir_path).unwrap();
    assert!(!live_dir_path.exists());

    let checklist = ws_canonical.join(".rsi/plugins/release_checklist");
    let pending = ws_canonical.join(".rsi/plugins/.backup-release_checklist");
    std::fs::rename(&checklist, &pending).unwrap();

    // 4. `load/1` restores interrupted `.backup-latency_chart` and serves exact verified payload!
    let load_spec = load_operation();
    let ApiOutput::Reply(loaded_rep) = invoke_op(
        &registry1,
        &load_spec,
        CallOrigin::Local,
        &LoadWorkspacePluginRequest {
            workspace_id: ws_id.clone(),
            plugin_id: "latency_chart".into(),
        },
    )
    .await
    .unwrap() else {
        panic!("expected loaded reply");
    };
    assert!(
        live_dir_path.exists() && !backup_dir_path.exists(),
        "R3: interrupted .backup-latency_chart must be automatically restored to latency_chart"
    );
    assert!(
        pending.is_dir() && !checklist.exists(),
        "load touched another plugin's backup"
    );
    std::fs::create_dir(&backup_dir_path).unwrap();
    let listed = owner1.list_local_sync(&ws_id, &ws_canonical).unwrap();
    assert!(
        backup_dir_path.is_dir(),
        "discovery must leave completed backups to the writer"
    );
    assert!(checklist.is_dir() && !pending.exists());
    assert_eq!(listed, list_approved);
    std::fs::remove_dir(&backup_dir_path).unwrap();
    let loaded_chart: LoadedWorkspacePlugin =
        serde_json::from_slice(loaded_rep.json.as_bytes()).unwrap();
    assert_eq!(loaded_chart.content_sha256, ok_receipts[0].content_sha256);
    let SurfacePayload::SandboxEsm { props, .. } = &*loaded_chart.payload else {
        panic!("expected the published chart");
    };
    assert_eq!(props["samples"], json!(vec![0; 28 * 1024]));

    // 5. CRITICAL P1-5 TEST: Same-size edit with restored `mtime` mounted via `load/1` *WITHOUT* `list/1` (`Rescan`)
    //    MUST fail closed with `approval_required`!
    let index_js_path = ws_canonical.join(".rsi/plugins/latency_chart/index.js");
    let orig_meta = std::fs::metadata(&index_js_path).unwrap();
    let orig_mtime = orig_meta.modified().unwrap();
    let orig_bytes = std::fs::read(&index_js_path).unwrap();
    let edited_str = String::from_utf8(orig_bytes.clone())
        .unwrap()
        .replace("v100", "v999");
    assert_eq!(
        edited_str.len(),
        orig_bytes.len(),
        "test must mutate same-size content"
    );
    std::fs::write(&index_js_path, edited_str.as_bytes()).unwrap();
    {
        let f = std::fs::File::options()
            .write(true)
            .open(&index_js_path)
            .unwrap();
        f.set_modified(orig_mtime).unwrap();
    }
    assert_eq!(
        std::fs::metadata(&index_js_path)
            .unwrap()
            .modified()
            .unwrap(),
        orig_mtime
    );

    let Err(ApiError::Domain(tamper_bytes)) = invoke_op(
        &registry1,
        &load_spec,
        CallOrigin::Local,
        &LoadWorkspacePluginRequest {
            workspace_id: ws_id.clone(),
            plugin_id: "latency_chart".into(),
        },
    )
    .await
    else {
        panic!("same-size mtime-spoofed edit MUST fail with approval_required");
    };
    let tamper_err: WorkspacePluginDomainError =
        serde_json::from_slice(tamper_bytes.as_bytes()).unwrap();
    assert_eq!(tamper_err.code, "approval_required");
    let drifted_sha = tamper_err.content_sha256.expect("drifted sha reported");
    assert_ne!(drifted_sha, ok_receipts[0].content_sha256);

    // Owner explicitly approves `drifted_sha` -> `load/1` succeeds again!
    // R19: Also subscribe a second client to `workspace-plugins/observe/1` and verify live approval & disable propagation!
    let obs_spec = observe_operation();
    let ApiOutput::Stream(mut obs_stream) = invoke_op(
        &registry1,
        &obs_spec,
        CallOrigin::Local,
        &ListWorkspacePluginsRequest {
            workspace_id: ws_id.clone(),
        },
    )
    .await
    .unwrap() else {
        panic!("expected observe stream");
    };
    let obs_init_msg = tokio::time::timeout(std::time::Duration::from_secs(2), obs_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let obs_init: WorkspacePluginsListReply =
        serde_json::from_slice(obs_init_msg.json.as_bytes()).unwrap();
    assert_eq!(
        obs_init
            .plugins
            .iter()
            .find(|p| p.plugin_id == "latency_chart")
            .unwrap()
            .approval_state,
        PluginApprovalState::ApprovalRequired
    );

    invoke_op(
        &registry1,
        &approve_spec,
        CallOrigin::Local,
        &SetWorkspacePluginApprovalRequest {
            workspace_id: ws_id.clone(),
            plugin_id: "latency_chart".into(),
            expected_content_sha256: drifted_sha.clone(),
            enabled: true,
            remove: false,
        },
    )
    .await
    .unwrap();

    let obs_approved_msg =
        tokio::time::timeout(std::time::Duration::from_secs(2), obs_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    let obs_approved: WorkspacePluginsListReply =
        serde_json::from_slice(obs_approved_msg.json.as_bytes()).unwrap();
    let obs_chart = obs_approved
        .plugins
        .iter()
        .find(|p| p.plugin_id == "latency_chart")
        .unwrap();
    assert_eq!(obs_chart.approval_state, PluginApprovalState::Approved);
    assert!(obs_chart.loaded.is_some());

    let approvals = settings1.scope(rsi_workspace_plugins::NAMESPACE).unwrap();
    let before = approvals.get().unwrap();
    let mut disabled = (*before.value).clone();
    let key = rsi_workspace_plugins::approval_key(&ws_id, "latency_chart");
    disabled["approvals"][key]["enabled"] = json!(false);
    let committed = approvals.replace(before.revision, disabled).await.unwrap();
    let since = std::time::Instant::now();
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), obs_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let changed: WorkspacePluginsListReply =
        serde_json::from_slice(message.json.as_bytes()).unwrap();
    let chart = changed
        .plugins
        .iter()
        .find(|p| p.plugin_id == "latency_chart")
        .unwrap();
    assert_eq!(chart.approval_state, PluginApprovalState::Disabled);
    assert!(chart.loaded.is_none());
    eprintln!(
        "external settings commit to observed inventory: {:?}",
        since.elapsed()
    );
    approvals
        .replace(committed.revision, before.value.into_value())
        .await
        .unwrap();

    // Remove/forget approval record for `release_checklist`, then verify `removed: true`!
    let ApiOutput::Reply(rem_rep) = invoke_op(
        &registry1,
        &approve_spec,
        CallOrigin::Local,
        &SetWorkspacePluginApprovalRequest {
            workspace_id: ws_id.clone(),
            plugin_id: "release_checklist".into(),
            expected_content_sha256: String::new(),
            enabled: false,
            remove: true,
        },
    )
    .await
    .unwrap() else {
        panic!("expected remove receipt");
    };
    let rem_receipt: WorkspacePluginApprovalReceipt =
        serde_json::from_slice(rem_rep.json.as_bytes()).unwrap();
    assert!(rem_receipt.removed);

    // 6. Shut down Host and cold-start a fresh Host instance on the same Settings provider & workspace:
    //    approved plugins remain intact and load cleanly with zero live SessionSurfaces!
    tokio::time::timeout(std::time::Duration::from_secs(2), api1.close())
        .await
        .unwrap();
    assert!(matches!(
        obs_stream.next().await,
        Some(Err(ApiError::ShuttingDown))
    ));
    assert!(obs_stream.next().await.is_none());
    registry1.close().await;
    drop(settings_reg1.lease);
    runtime1.shutdown().await;

    let runtime2 = boot_settings_runtime(provider_factory).await;
    let settings2 = runtime2.root().lookup_local::<SettingsContract>().unwrap();
    let settings_reg2 = settings2.register(settings_spec()).unwrap();
    let owner2 = Arc::new(WorkspacePlugins::new(settings_reg2.scope));
    let exec2 = Execution::native(tokio::runtime::Handle::current());
    let registry2 = ApiRegistry::new(exec2);
    let api2 = WorkspacePluginsApi::register(
        &registry2,
        owner2,
        owner_policy,
        ws_ingress,
        reads,
        Arc::new(SessionSurfaces::default()),
    )
    .unwrap();

    let ApiOutput::Reply(restarted_rep) = invoke_op(
        &registry2,
        &load_spec,
        CallOrigin::Local,
        &LoadWorkspacePluginRequest {
            workspace_id: ws_id,
            plugin_id: "latency_chart".into(),
        },
    )
    .await
    .unwrap() else {
        panic!("expected loaded reply after restart");
    };
    let restarted_chart: LoadedWorkspacePlugin =
        serde_json::from_slice(restarted_rep.json.as_bytes()).unwrap();
    assert_eq!(restarted_chart.content_sha256, drifted_sha);
    let SurfacePayload::SandboxEsm {
        props: reopened, ..
    } = &*restarted_chart.payload
    else {
        panic!("expected the chart after restart");
    };
    assert_eq!(reopened, props);

    api2.close().await;
    registry2.close().await;
    drop(settings_reg2.lease);
    runtime2.shutdown().await;
}

#[tokio::test]
async fn verified_closure_cache_reuses_exact_digest_and_rejects_drift_or_revocation() {
    let ws_temp = tempfile::tempdir().unwrap();
    let ws_canonical =
        rsi_workspace_protocol::canonical_native_path(ws_temp.path().canonicalize().unwrap());
    let ws_id = WorkspaceId::from_bytes([0x22; 32]);
    let plugin_dir = ws_canonical.join(".rsi/plugins/cached_panel");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "id": "cached_panel",
            "title": "Cached Panel",
            "slot": "right_dock_tab",
            "kind": "sandbox_esm",
            "style": "style.css",
            "capabilities": ["copy_text"]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("index.js"),
        b"export function render(root) { root.textContent = 'v001'; }",
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("style.css"),
        b"#sandbox-root { padding: 4px; }",
    )
    .unwrap();

    let provider_factory = Arc::new(DurableTestSettingsProvider::default());
    let runtime = boot_settings_runtime(provider_factory).await;
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let settings_reg = settings.register(settings_spec()).unwrap();
    let owner = WorkspacePlugins::new(Arc::clone(&settings_reg.scope));

    let list1 = owner.list_local_sync(&ws_id, &ws_canonical).unwrap();
    let sha1 = list1.plugins[0].content_sha256.clone().unwrap();
    assert_eq!(
        list1.plugins[0].approval_state,
        PluginApprovalState::ApprovalRequired
    );
    assert!(list1.plugins[0].loaded.is_none());

    let mut approval = SetWorkspacePluginApprovalRequest {
        workspace_id: ws_id.clone(),
        plugin_id: "cached_panel".into(),
        expected_content_sha256: sha1.clone(),
        enabled: true,
        remove: false,
    };
    owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap();
    let loaded1 = owner
        .load_verified_sync(&ws_id, &ws_canonical, "cached_panel")
        .unwrap();
    assert_eq!(loaded1.content_sha256, sha1);
    let list2 = owner.list_local_sync(&ws_id, &ws_canonical).unwrap();
    let listed = list2.plugins[0].loaded.as_ref().unwrap();
    assert!(Arc::ptr_eq(&loaded1.payload, &listed.payload));
    assert_eq!(listed, &loaded1);

    approval.enabled = false;
    owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap();
    let disabled = settings_reg.scope.get().unwrap();
    let key = rsi_workspace_plugins::approval_key(&ws_id, "cached_panel");
    assert_eq!(
        disabled.value["approvals"][&key]["capabilities"],
        json!(["copy_text"])
    );
    owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap();
    assert_eq!(
        settings_reg.scope.get().unwrap().revision,
        disabled.revision
    );
    let disabled_err = owner
        .load_verified_sync(&ws_id, &ws_canonical, "cached_panel")
        .unwrap_err();
    assert_eq!(disabled_err.code, "plugin_disabled");

    approval.enabled = true;
    owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap();
    let enabled = owner
        .load_verified_sync(&ws_id, &ws_canonical, "cached_panel")
        .unwrap();
    assert!(Arc::ptr_eq(&enabled.payload, &loaded1.payload));

    let other_ws = WorkspaceId::from_bytes([0x33; 32]);
    let other = owner
        .load_verified_sync(&other_ws, &ws_canonical, "cached_panel")
        .unwrap_err();
    assert_eq!(other.code, "approval_required");

    let style_path = plugin_dir.join("style.css");
    let css = std::fs::read(&style_path).unwrap();
    std::fs::write(&style_path, b"#sandbox-root { padding: 5px; }").unwrap();
    let changed = owner
        .load_verified_sync(&ws_id, &ws_canonical, "cached_panel")
        .unwrap_err();
    assert_eq!(changed.code, "approval_required");
    assert_ne!(changed.content_sha256.unwrap(), loaded1.content_sha256);
    std::fs::write(&style_path, css).unwrap();
    let restored = owner
        .load_verified_sync(&ws_id, &ws_canonical, "cached_panel")
        .unwrap();
    assert!(Arc::ptr_eq(&restored.payload, &loaded1.payload));

    let js_path = plugin_dir.join("index.js");
    let orig_mtime = std::fs::metadata(&js_path).unwrap().modified().unwrap();
    std::fs::write(
        &js_path,
        b"export function render(root) { root.textContent = 'v002'; }",
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&js_path)
        .unwrap()
        .set_modified(orig_mtime)
        .unwrap();
    let drift_err = owner
        .load_verified_sync(&ws_id, &ws_canonical, "cached_panel")
        .unwrap_err();
    assert_eq!(drift_err.code, "approval_required");
    assert_ne!(drift_err.content_sha256.unwrap(), loaded1.content_sha256);
    let stale = owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap_err();
    assert_eq!(stale.code, "content_sha256_mismatch");

    approval.remove = true;
    approval.enabled = false;
    approval.expected_content_sha256.clear();
    owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap();
    let cleared = settings_reg.scope.user_value(None).await.unwrap();
    assert!(cleared.1.is_none());
    owner
        .set_approval(&ws_id, &ws_canonical, &approval)
        .await
        .unwrap();
    assert_eq!(settings_reg.scope.user_value(None).await.unwrap(), cleared);

    drop(settings_reg.lease);
    runtime.shutdown().await;
}
