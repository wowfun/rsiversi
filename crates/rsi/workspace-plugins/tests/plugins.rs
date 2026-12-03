#![allow(clippy::too_many_lines)]

use rsi_agent_session_protocol::{
    AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId,
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiDispatch as _, ApiError, ApiOutput, AuthenticatedDevice, CallOrigin, DeviceId,
};
use rsi_execution::ExecutionLocation;
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, PluginFactory, PreparedActivation, ResolvedFactory,
    Runtime, UpdateMode,
};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{
    SessionError, SessionLifecycle, SessionReadLease, SessionReads, SessionTarget,
};
use rsi_session_surfaces::{
    MountSurfaceRequest, SessionSurfaces, SurfaceActionSpec, SurfacePayload, SurfaceSlot,
};
use rsi_session_surfaces_api::SandboxCapability;
use rsi_settings::SettingsFactory;
use rsi_settings_protocol::{
    SettingsContract, SettingsDocument, SettingsError, SettingsProvider, SettingsProviderContract,
};
use rsi_ui_protocol::{UiElement, UiView};
use rsi_workspace_plugins::{
    GraduateSurfaceReceipt, GraduateSurfaceRequest, ListWorkspacePluginsRequest,
    LoadWorkspacePluginRequest, LoadedWorkspacePlugin, SetWorkspacePluginApprovalRequest,
    WorkspacePluginDomainError, WorkspacePluginOwnerPolicy, WorkspacePlugins,
    WorkspacePluginsApi, WorkspacePluginsListReply, settings_spec,
};
use rsi_workspace_plugins_api::{
    graduate_operation, list_operation, load_operation, set_approval_operation,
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
struct StubOwnerPolicy {
    owner_devices: BTreeSet<DeviceId>,
}

impl WorkspacePluginOwnerPolicy for StubOwnerPolicy {
    fn admit_owner(&self, origin: &CallOrigin) -> rsi_api_protocol::Result<()> {
        match origin {
            CallOrigin::Local => Ok(()),
            CallOrigin::Device(dev)
                if !dev.revoked.is_cancelled() && self.owner_devices.contains(&dev.id) =>
            {
                Ok(())
            }
            CallOrigin::Device(_) => Err(ApiError::Unauthorized),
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

    async fn rename(
        &self,
        _id: &WorkspaceId,
        _name: rsi_workspace_protocol::WorkspaceName,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        Err(WorkspaceError::Capacity)
    }

    async fn delete_registration(
        &self,
        _id: &WorkspaceId,
    ) -> rsi_workspace_protocol::Result<bool> {
        Ok(false)
    }
}

#[derive(Debug)]
struct StubWorkspaceIngress {
    registry: Arc<StubWorkspaceRegistry>,
}

#[async_trait::async_trait]
impl WorkspaceIngress for StubWorkspaceIngress {
    fn scoped(&self, _origin: CallOrigin) -> Arc<dyn WorkspaceRegistry> {
        self.registry.clone()
    }

    async fn local_coordinates(
        &self,
        _origin: CallOrigin,
        path: &Path,
    ) -> rsi_workspace_protocol::Result<ExecutionCoordinates> {
        ExecutionCoordinates::new(ExecutionLocation::Local, path.to_string_lossy().into_owned())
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

    async fn rename_distinct(
        &self,
        _origin: CallOrigin,
        _id: &WorkspaceId,
        _name: rsi_workspace_protocol::WorkspaceName,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        Err(WorkspaceError::Capacity)
    }
}

#[derive(Debug)]
struct StubSessionReads {
    headers: Mutex<BTreeMap<SessionId, (String, SessionHeader, Arc<SessionLifecycle>)>>,
}

impl StubSessionReads {
    fn new() -> Self {
        Self {
            headers: Mutex::new(BTreeMap::new()),
        }
    }

    fn insert_local(&self, session_id: &SessionId, header_key: &str, cwd: &str) {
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
            (header_key.into(), header, Arc::new(SessionLifecycle::default())),
        );
    }
}

#[async_trait::async_trait]
impl SessionReads for StubSessionReads {
    async fn acquire(
        &self,
        _origin: CallOrigin,
        target: &SessionTarget,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        let map = self.headers.lock().unwrap();
        let Some((expected_key, header, gate)) = map.get(&target.session_id) else {
            return Err(SessionError::NotFound("session".into()));
        };
        if expected_key != &target.header_key {
            return Err(SessionError::NotFound("header_key mismatch".into()));
        }
        let activity = gate.attach()?.read()?;
        Ok(SessionReadLease::new(
            header.clone(),
            CancellationToken::new(),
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
        expected: Option<&serde_json::Value>,
        replacement: Option<&serde_json::Value>,
    ) -> rsi_settings_protocol::Result<Option<serde_json::Value>> {
        let mut doc = self.document.lock().unwrap();
        if doc.get(namespace) != expected {
            return Err(SettingsError::ConcurrentDocumentChange);
        }
        match replacement {
            Some(v) => {
                doc.insert(namespace.to_owned(), v.clone());
            }
            None => {
                doc.remove(namespace);
            }
        }
        Ok(doc.get(namespace).cloned())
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

async fn boot_settings_runtime(
    provider_factory: Arc<DurableTestSettingsProvider>,
) -> Runtime {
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

#[tokio::test]
async fn graduation_delivery_hash_mtime_spoof_interrupted_stage_non_owner_403_and_restart_roundtrip()
{
    let ws_temp = tempfile::tempdir().unwrap();
    let ws_canonical = ws_temp.path().canonicalize().unwrap();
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
    let owner_policy: Arc<dyn WorkspacePluginOwnerPolicy> = Arc::new(StubOwnerPolicy {
        owner_devices: BTreeSet::from([owner_dev_id.clone()]),
    });
    let ws_ingress: Arc<dyn WorkspaceIngress> = Arc::new(StubWorkspaceIngress {
        registry: StubWorkspaceRegistry::new(ws_rec.clone()),
    });
    let reads = Arc::new(StubSessionReads::new());
    let surfaces = Arc::new(SessionSurfaces::new());
    let s1 = SessionId::new("sess-grad-1").unwrap();
    let header_key = "d".repeat(64);
    reads.insert_local(&s1, &header_key, &ws_str);

    surfaces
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
                    props: json!({ "limit": 10 }),
                    capabilities: vec![
                        SandboxCapability::PrefillPrompt,
                        SandboxCapability::WorkspaceReadText,
                    ],
                },
            },
        )
        .unwrap();

    surfaces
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
        owner1,
        owner_policy.clone(),
        ws_ingress.clone(),
        reads.clone(),
        surfaces,
    )
    .unwrap();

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
    .unwrap()
    else {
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
    let non_owner = CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([9; 16]),
        revoked: CancellationToken::new(),
    });
    let grad_spec = graduate_operation();
    let grad_req = GraduateSurfaceRequest {
        session_id: s1.as_str().into(),
        header_key: header_key.clone(),
        surface_id: "live_sbx".into(),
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
        },
    )
    .await;
    assert!(matches!(res_unauth_app, Err(ApiError::Unauthorized)));

    // 3. Rapid concurrent double-click graduation (`overwrite: false`) by `browser_owner` device serializes cleanly!
    let browser_owner = CallOrigin::Device(AuthenticatedDevice {
        id: owner_dev_id,
        revoked: CancellationToken::new(),
    });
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

    // Also graduate declarative surface!
    let decl_grad = invoke_op(
        &registry1,
        &grad_spec,
        browser_owner,
        &GraduateSurfaceRequest {
            session_id: s1.as_str().into(),
            header_key: header_key.clone(),
            surface_id: "live_decl".into(),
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

    // 4. `load/1` serves exact verified payload!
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
    .unwrap()
    else {
        panic!("expected loaded reply");
    };
    let loaded_chart: LoadedWorkspacePlugin =
        serde_json::from_slice(loaded_rep.json.as_bytes()).unwrap();
    assert_eq!(loaded_chart.content_sha256, ok_receipts[0].content_sha256);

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
        std::fs::metadata(&index_js_path).unwrap().modified().unwrap(),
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
    invoke_op(
        &registry1,
        &approve_spec,
        CallOrigin::Local,
        &SetWorkspacePluginApprovalRequest {
            workspace_id: ws_id.clone(),
            plugin_id: "latency_chart".into(),
            expected_content_sha256: drifted_sha.clone(),
            enabled: true,
        },
    )
    .await
    .unwrap();

    // 6. Shut down Host and cold-start a fresh Host instance on the same Settings provider & workspace:
    //    approved plugins remain intact and load cleanly with zero live SessionSurfaces!
    api1.close().await;
    registry1.close().await;
    drop(settings_reg1.lease);
    runtime1.shutdown().await;

    let runtime2 = boot_settings_runtime(provider_factory).await;
    let settings2 = runtime2.root().lookup_local::<SettingsContract>().unwrap();
    let settings_reg2 = settings2.register(settings_spec()).unwrap();
    let owner2 = Arc::new(WorkspacePlugins::new(settings_reg2.scope));
    let registry2 = ApiRegistry::new(Execution::native(tokio::runtime::Handle::current()));
    let api2 = WorkspacePluginsApi::register(
        &registry2,
        owner2,
        owner_policy,
        ws_ingress,
        reads,
        Arc::new(SessionSurfaces::new()),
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
    .unwrap()
    else {
        panic!("expected loaded reply after restart");
    };
    let restarted_chart: LoadedWorkspacePlugin =
        serde_json::from_slice(restarted_rep.json.as_bytes()).unwrap();
    assert_eq!(restarted_chart.content_sha256, drifted_sha);

    api2.close().await;
    registry2.close().await;
    drop(settings_reg2.lease);
    runtime2.shutdown().await;
}
