#![allow(clippy::too_many_lines)]

use futures_util::StreamExt as _;
use rsi_agent_session_protocol::{
    AgentPresetId, EffectId, FrozenAgentSettings, SessionHeader, SessionId,
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiDispatch as _, ApiError, ApiOutput, AuthenticatedDevice, ByteBudget, CallOrigin, DeviceId,
};
use rsi_meta::Execution;
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{SessionError, SessionLifecycle, SessionReadLease, SessionReads};
use rsi_session_surfaces::{
    HOST_SURFACE_BUDGET_BYTES, MAXIMUM_HOST_SURFACES, MAXIMUM_SURFACES_PER_SESSION,
    MountSurfaceRequest, SessionSurfaces, SessionSurfacesApi, SurfaceActionSpec, SurfaceError,
    SurfacePayload, SurfaceSlot, UnmountSurfaceRequest,
};
use rsi_session_surfaces_api::{
    ReadWorkspaceTextReply, ReadWorkspaceTextRequest, SandboxCapability, SessionSurfacesSnapshot,
    SessionSurfacesTargetRequest, SurfaceDomainError, get_operation, observe_operation,
    read_workspace_text_operation,
};
use rsi_ui_protocol::{UiElement, UiView};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct ReadAccess(Arc<tokio::sync::Semaphore>);

impl ReadAccess {
    fn new() -> Arc<Self> {
        Arc::new(Self(Arc::new(tokio::sync::Semaphore::new(1))))
    }
}

impl rsi_execution::ExecutionResolver for ReadAccess {
    fn visibility(
        &self,
        _: &CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        panic!("a local file read does not enumerate targets")
    }

    fn admit_for(
        &self,
        _: &CallOrigin,
        location: &rsi_execution::ExecutionLocation,
        kind: rsi_execution::ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionOperation> {
        assert_eq!(*location, rsi_execution::ExecutionLocation::Local);
        assert_eq!(kind, rsi_execution::ExecutionAdmissionKind::Operation);
        let permit = self
            .0
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        Ok(rsi_execution::ExecutionOperation::new(permit))
    }

    fn lease(
        &self,
        _: CallOrigin,
        _: &rsi_execution::ExecutionLocation,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionLease> {
        panic!("a confined local read uses operation admission directly")
    }
}

async fn workspace_text(
    registry: &ApiRegistry,
    session: &SessionId,
    path: &str,
    expected_workspace_id: Option<rsi_workspace_protocol::WorkspaceId>,
) -> rsi_api_protocol::Result<ReadWorkspaceTextReply> {
    let spec = read_workspace_text_operation();
    let call = registry.admit(&spec.call(), CallOrigin::Local)?;
    let input = call.input_budget().encode(
        &ReadWorkspaceTextRequest {
            session_id: session.as_str().into(),
            path: path.into(),
            expected_workspace_id,
        },
        spec.maximum_request_bytes,
    )?;
    let ApiOutput::Reply(message) = call.invoke(input).await? else {
        panic!("expected workspace read reply");
    };
    Ok(serde_json::from_slice(message.json.as_bytes()).unwrap())
}

fn sample_declarative(id: &str, title: &str) -> MountSurfaceRequest {
    MountSurfaceRequest {
        surface_id: id.into(),
        slot: SurfaceSlot::RightDockTab,
        payload: SurfacePayload::Declarative {
            view: UiView {
                title: title.into(),
                elements: vec![
                    UiElement::Text {
                        text: "Live declarative summary".into(),
                    },
                    UiElement::Input {
                        name: "note".into(),
                        label: "Note".into(),
                        value: "ready".into(),
                        multiline: false,
                    },
                    UiElement::Button {
                        action: "prefill".into(),
                        label: "Send to Composer".into(),
                        value: json!(null),
                    },
                ],
            },
            actions: BTreeMap::from([(
                "prefill".into(),
                SurfaceActionSpec::PrefillPrompt {
                    template: "Review note: {note}".into(),
                },
            )]),
        },
    }
}

type SessionEntry = (Arc<SessionHeader>, Arc<SessionLifecycle>);

#[derive(Debug)]
struct StubSessionReads {
    allowed_devices: Mutex<BTreeSet<DeviceId>>,
    headers: Mutex<BTreeMap<SessionId, SessionEntry>>,
}

impl StubSessionReads {
    fn new() -> Self {
        Self {
            allowed_devices: Mutex::new(BTreeSet::new()),
            headers: Mutex::new(BTreeMap::new()),
        }
    }

    fn insert_session(&self, session_id: &SessionId, cwd: &str) -> Arc<SessionLifecycle> {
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
        let gate = Arc::new(SessionLifecycle::default());
        self.headers
            .lock()
            .unwrap()
            .insert(session_id.clone(), (Arc::new(header), gate.clone()));
        gate
    }
}

#[async_trait::async_trait]
impl SessionReads for StubSessionReads {
    async fn acquire(
        &self,
        origin: CallOrigin,
        target: &SessionId,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        if let CallOrigin::Device(dev) = &origin
            && !self.allowed_devices.lock().unwrap().contains(&dev.id)
        {
            return Err(SessionError::Api(ApiError::Unauthorized));
        }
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

#[tokio::test]
async fn immutable_snapshots_share_unchanged_surfaces_and_preserve_wire_shape() {
    let owner = Arc::new(SessionSurfaces::default());
    let id = SessionId::new("cards").unwrap();
    let a = sample_declarative("a", "One");
    let b = sample_declarative("b", "Two");
    let bytes = serde_json::to_vec(&a).unwrap().len() + serde_json::to_vec(&b).unwrap().len();
    owner.mount(&id, None, b).unwrap();
    owner.mount(&id, None, a).unwrap();
    let before = owner.get(&id);
    assert_eq!(owner.retained_bytes(), bytes);
    assert!(Arc::ptr_eq(&before, &owner.get(&id)));
    let held = owner.get_surface(&id, "b").unwrap();
    assert!(Arc::ptr_eq(&held, &before.surfaces[1]));
    owner
        .mount(&id, None, sample_declarative("b", "New"))
        .unwrap();
    let after = owner.get(&id);
    assert!(Arc::ptr_eq(&before.surfaces[0], &after.surfaces[0]));
    assert!(Arc::ptr_eq(
        &owner.get_surface(&id, "b").unwrap(),
        &after.surfaces[1]
    ));
    assert_eq!((held.revision, after.surfaces[1].revision), (1, 3));
    let mut sub = owner.subscribe(&id).unwrap();
    assert!(Arc::ptr_eq(&after, &sub.next_snapshot().await.unwrap()));
    let wire = serde_json::to_value(after.as_ref()).unwrap();
    assert_eq!(wire["surfaces"][0]["surface_id"], "a");
    assert_eq!(wire["surfaces"][1]["revision"], 3);
    assert_eq!(
        serde_json::from_value::<SessionSurfacesSnapshot>(wire).unwrap(),
        *after
    );
}

#[test]
fn simultaneous_effect_replays_need_room_for_one_publication() {
    let id = SessionId::new("concurrent").unwrap();
    let effect = EffectId::new("one").unwrap();
    let request = sample_declarative("status", "Live");
    let size = serde_json::to_vec(&request).unwrap().len();
    let owner = SessionSurfaces::with_budget(ByteBudget::new(size).unwrap());
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let input = request.clone();
                start.wait();
                let receipt = owner.mount(&id, Some(&effect), input).unwrap();
                assert_eq!(receipt.revision, 1);
            });
        }
    });
    assert_eq!(owner.get(&id).sequence, 1);
    assert_eq!(owner.retained_bytes(), size);
}

#[tokio::test]
async fn declarative_surface_lifecycle_caps_budget_replay_and_stale_revision_fence() {
    // 0. Verify `serde_json::from_value::<MountSurfaceRequest>` (exact path used by `ui_mount` ToolExecutor!)
    //    accepts flattened `"kind": "declarative"` / `"sandbox_esm"` with defaulted `Button::value`,
    //    while still rejecting unknown top-level fields via `SurfacePayload`'s `deny_unknown_fields`!
    let json_decl: MountSurfaceRequest = serde_json::from_value(json!({
        "surface_id": "release_checklist",
        "slot": "right_dock_tab",
        "kind": "declarative",
        "view": {
            "title": "Release Readiness",
            "elements": [
                { "kind": "field", "label": "Transport", "value": "/api/v2/mux TLS" },
                { "kind": "input", "name": "env", "label": "Env", "value": "staging-eu" },
                { "kind": "button", "action": "ship_note", "label": "Prefill Ship Note" }
            ]
        },
        "actions": {
            "ship_note": { "kind": "prefill_prompt", "template": "Ship to {{env}}" }
        }
    }))
    .expect("serde_json::from_value must accept flattened declarative ui_mount request");
    assert_eq!(
        json_decl.validate().unwrap(),
        serde_json::to_vec(&json_decl).unwrap().len()
    );

    let json_sbx: MountSurfaceRequest = serde_json::from_value(json!({
        "surface_id": "kv_cache_monitor",
        "slot": "right_dock_tab",
        "kind": "sandbox_esm",
        "title": "KV Cache Monitor",
        "capabilities": ["prefill_prompt"],
        "props": { "hitRate": "94%" },
        "module_js": "export function render(root) { root.textContent = 'ok'; }"
    }))
    .expect("serde_json::from_value must accept flattened sandbox_esm ui_mount request");
    assert_eq!(
        json_sbx.validate().unwrap(),
        serde_json::to_vec(&json_sbx).unwrap().len()
    );
    let mut duplicate = json_sbx;
    let SurfacePayload::SandboxEsm { capabilities, .. } = &mut duplicate.payload else {
        unreachable!()
    };
    capabilities.push(capabilities[0]);
    assert!(duplicate.validate().is_err());

    assert!(
        serde_json::from_value::<MountSurfaceRequest>(json!({
            "surface_id": "bad",
            "kind": "declarative",
            "view": { "title": "T", "elements": [] },
            "unexpected_top_field": true
        }))
        .is_err(),
        "unknown top-level fields must still be rejected"
    );

    let owner = Arc::new(SessionSurfaces::default());
    let s1 = SessionId::new("sess-1").unwrap();
    let eff1 = EffectId::new("eff-1").unwrap();
    let eff2 = EffectId::new("eff-2").unwrap();

    // 1. Cold reopen / fresh fork starts completely empty with 0 retained bytes.
    assert_eq!(owner.get(&s1).surfaces.len(), 0);
    assert_eq!(owner.retained_bytes(), 0);

    // 2. First mount returns `published: true`, `revision: 1`, `attached_observers: 0`.
    let r1 = owner
        .mount(
            &s1,
            Some(&eff1),
            sample_declarative("metrics", "Metrics v1"),
        )
        .unwrap();
    assert_eq!(r1.revision, 1);
    assert!(r1.published);
    assert_eq!(r1.attached_observers, 0);
    let first_bytes = owner.retained_bytes();
    assert!(first_bytes > 0 && first_bytes <= HOST_SURFACE_BUDGET_BYTES);

    // 3. Exact `(SessionId, EffectId)` replay returns cached receipt WITHOUT incrementing revision or leaking bytes!
    let replay = owner
        .mount(
            &s1,
            Some(&eff1),
            sample_declarative("metrics", "Metrics v1"),
        )
        .unwrap();
    assert_eq!(replay, r1);
    assert_eq!(owner.retained_bytes(), first_bytes);

    // 4. Duplicate `surface_id` with a new `EffectId` replaces in place and increments `revision -> 2`!
    let observer = owner.subscribe(&s1).unwrap();
    let r2 = owner
        .mount(
            &s1,
            Some(&eff2),
            sample_declarative("metrics", "Metrics v2"),
        )
        .unwrap();
    assert_eq!(r2.revision, 2);
    assert_eq!(r2.attached_observers, 1);
    assert_eq!(owner.active_surface_count(), 1);

    // 5. `ui_unmount` with mismatched `expected_revision` fails with `stale_surface_revision` and RETAINS the newer surface!
    let stale_err = owner
        .unmount(
            &s1,
            &UnmountSurfaceRequest {
                surface_id: "metrics".into(),
                expected_revision: Some(1),
            },
        )
        .unwrap_err();
    assert_eq!(stale_err.to_domain_error().code, "stale_surface_revision");
    assert_eq!(owner.get(&s1).surfaces[0].revision, 2);

    // R17 & R18: Drop observer, unmount `metrics` (pruning idle session `s1`), re-mount `metrics` with 0 observers,
    // verify `revision` is strictly > 2 (never resets to 1!), and verify a newly attached observer immediately sees it!
    drop(observer);
    owner
        .unmount(
            &s1,
            &UnmountSurfaceRequest {
                surface_id: "metrics".into(),
                expected_revision: Some(2),
            },
        )
        .unwrap();
    let r_reincarnated = owner
        .mount(&s1, None, sample_declarative("metrics", "Metrics v3"))
        .unwrap();
    assert!(
        r_reincarnated.revision > 2,
        "R18: revision must stay strictly monotonic across unmount and idle session pruning"
    );
    let mut sub_late = owner.subscribe(&s1).unwrap();
    let late_initial = sub_late.next_snapshot().await.unwrap();
    assert_eq!(
        late_initial.surfaces.len(),
        1,
        "R17: subscribing after an unobserved mount must immediately yield the authoritative live surface"
    );
    assert_eq!(late_initial.surfaces[0].revision, r_reincarnated.revision);

    // 6. Forked session `s_fork` starts completely empty!
    let s_fork = SessionId::new("sess-fork").unwrap();
    assert!(owner.get(&s_fork).surfaces.is_empty());

    // 7. Enforce `<= 8` surfaces per Session and `<= 32` surfaces across the Host!
    for i in 1..MAXIMUM_SURFACES_PER_SESSION {
        owner
            .mount(&s1, None, sample_declarative(&format!("surf-{i}"), "Extra"))
            .unwrap();
    }
    assert!(matches!(
        owner.mount(&s1, None, sample_declarative("surf-overflow", "Overflow")),
        Err(SurfaceError::Capacity(_))
    ));
    assert_eq!(owner.get(&s1).surfaces.len(), MAXIMUM_SURFACES_PER_SESSION);

    for sess_idx in 2..=4 {
        let sid = SessionId::new(format!("sess-{sess_idx}")).unwrap();
        for i in 0..MAXIMUM_SURFACES_PER_SESSION {
            owner
                .mount(
                    &sid,
                    None,
                    sample_declarative(&format!("s-{i}"), "Host Fill"),
                )
                .unwrap();
        }
    }
    assert_eq!(owner.active_surface_count(), MAXIMUM_HOST_SURFACES);
    let s5 = SessionId::new("sess-5").unwrap();
    assert!(matches!(
        owner.mount(&s5, None, sample_declarative("s-33", "Host Overflow")),
        Err(SurfaceError::Capacity(_))
    ));

    // 8. Session retirement releases all surfaces and returns `ByteBudget` to 0!
    drop(sub_late);
    for sess_idx in 1..=4 {
        owner.release_session(&SessionId::new(format!("sess-{sess_idx}")).unwrap());
    }
    assert_eq!(owner.active_surface_count(), 0);
    assert_eq!(owner.retained_bytes(), 0);

    // 9. Tight `ByteBudget` fails upfront BEFORE publication while keeping existing surfaces intact,
    //    AND R22: idempotent `(SessionId, EffectId)` replay succeeds even when `ByteBudget` has no room for a second copy!
    let tight = SessionSurfaces::with_budget(ByteBudget::new(700).unwrap());
    let eff_tight = EffectId::new("eff-tight-replay").unwrap();
    let tight_r1 = tight
        .mount(
            &s1,
            Some(&eff_tight),
            sample_declarative("small", "Fits once"),
        )
        .unwrap();
    let before_bytes = tight.retained_bytes();
    assert!(
        before_bytes > 350,
        "single surface occupies >50% of tight 700B budget"
    );
    let tight_replay = tight
        .mount(
            &s1,
            Some(&eff_tight),
            sample_declarative("small", "Fits once"),
        )
        .unwrap();
    assert_eq!(
        tight_replay, tight_r1,
        "R22: idempotent EffectId replay must succeed before ByteBudget reservation"
    );
    let big = MountSurfaceRequest {
        surface_id: "too-big".into(),
        slot: SurfaceSlot::RightDockTab,
        payload: SurfacePayload::Declarative {
            view: UiView {
                title: "Big".into(),
                elements: vec![UiElement::Code {
                    text: "x".repeat(2048),
                }],
            },
            actions: BTreeMap::new(),
        },
    };
    assert!(matches!(
        tight.mount(&s1, None, big),
        Err(SurfaceError::Capacity(_))
    ));
    assert_eq!(tight.retained_bytes(), before_bytes);
    assert_eq!(tight.get(&s1).surfaces.len(), 1);
}

#[tokio::test]
async fn observe_and_get_authorize_session_access_detach_reattach_and_revoke_immediately() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = ApiRegistry::new(execution);
    let surfaces = Arc::new(SessionSurfaces::default());
    let reads = Arc::new(StubSessionReads::new());
    let s1 = SessionId::new("sess-live").unwrap();

    let gate = reads.insert_session(&s1, "/tmp");

    let dev_ok_id = DeviceId::from_bytes([1; 16]);
    let dev_revoked = CancellationToken::new();
    let origin_ok = CallOrigin::Device(AuthenticatedDevice {
        id: dev_ok_id.clone(),
        revoked: dev_revoked.clone(),
    });
    reads.allowed_devices.lock().unwrap().insert(dev_ok_id);

    let origin_denied = CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([2; 16]),
        revoked: CancellationToken::new(),
    });

    let api =
        SessionSurfacesApi::register(&registry, surfaces.clone(), reads, ReadAccess::new(), None)
            .unwrap();

    let req = SessionSurfacesTargetRequest {
        session_id: s1.as_str().into(),
    };

    // Unauthorized device rejected on both `get/1` and `observe/1`!
    let get_spec = get_operation();
    let obs_spec = observe_operation();
    for spec in [&get_spec, &obs_spec] {
        let inv = registry.admit(&spec.call(), origin_denied.clone()).unwrap();
        let bytes = inv
            .input_budget()
            .encode(&req, spec.maximum_request_bytes)
            .unwrap();
        assert!(matches!(
            inv.invoke(bytes).await,
            Err(ApiError::Unauthorized)
        ));
    }

    // Authorized `observe/1` receives initial empty snapshot, live mount update, detach, and reattach!
    let inv = registry.admit(&obs_spec.call(), origin_ok.clone()).unwrap();
    let bytes = inv
        .input_budget()
        .encode(&req, obs_spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(mut stream) = inv.invoke(bytes).await.unwrap() else {
        panic!("expected stream");
    };
    let first_msg = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let snap0: SessionSurfacesSnapshot = serde_json::from_slice(first_msg.json.as_bytes()).unwrap();
    assert!(snap0.surfaces.is_empty());

    let receipt = surfaces
        .mount(&s1, None, sample_declarative("card-1", "Live Card"))
        .unwrap();
    assert_eq!(receipt.attached_observers, 1);

    let next_msg = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let snap1: SessionSurfacesSnapshot = serde_json::from_slice(next_msg.json.as_bytes()).unwrap();
    assert_eq!(snap1.surfaces.len(), 1);
    assert_eq!(snap1.surfaces[0].surface_id, "card-1");

    // Detach stream -> `attached_observers` drops back to 0 while surface stays live on Host; reattach via `get/1` reads it!
    drop(stream);
    tokio::time::sleep(Duration::from_millis(20)).await;
    let inv_get = registry.admit(&get_spec.call(), origin_ok.clone()).unwrap();
    let get_bytes = inv_get
        .input_budget()
        .encode(&req, get_spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Reply(reply) = inv_get.invoke(get_bytes).await.unwrap() else {
        panic!("expected reply");
    };
    let snap_reattached: SessionSurfacesSnapshot =
        serde_json::from_slice(reply.json.as_bytes()).unwrap();
    assert_eq!(snap_reattached.surfaces.len(), 1);

    // Re-subscribe and revoke device -> stream terminates with Unauthorized!
    let inv2 = registry.admit(&obs_spec.call(), origin_ok).unwrap();
    let bytes2 = inv2
        .input_budget()
        .encode(&req, obs_spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(mut stream2) = inv2.invoke(bytes2).await.unwrap() else {
        panic!("expected stream");
    };
    let _ = stream2.next().await.unwrap().unwrap();
    dev_revoked.cancel();
    let revoked_item = tokio::time::timeout(Duration::from_secs(2), stream2.next())
        .await
        .unwrap();
    assert!(matches!(revoked_item, Some(Err(ApiError::Unauthorized))));
    drop(stream2);

    // R23: Tentative `close_many` exits any active observer with `Unavailable` WITHOUT destroying retained surfaces
    // if the tentative close is aborted (`reopen`); confirmed retirement (`release_session`) releases ByteBudget!
    let inv3 = registry.admit(&obs_spec.call(), CallOrigin::Local).unwrap();
    let bytes3 = inv3
        .input_budget()
        .encode(&req, obs_spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(mut stream3) = inv3.invoke(bytes3).await.unwrap() else {
        panic!("expected stream");
    };
    let _ = stream3.next().await.unwrap().unwrap();
    let closing = SessionLifecycle::close_many(std::slice::from_ref(&gate)).unwrap();
    let closed_item = tokio::time::timeout(Duration::from_secs(2), stream3.next())
        .await
        .unwrap();
    assert!(matches!(closed_item, Some(Err(ApiError::Unavailable))));
    drop(stream3);
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(closing);
    assert_eq!(
        surfaces.get(&s1).surfaces.len(),
        1,
        "R23: aborted tentative close must preserve live session surfaces"
    );
    let inv4 = registry.admit(&obs_spec.call(), CallOrigin::Local).unwrap();
    let bytes4 = inv4
        .input_budget()
        .encode(&req, obs_spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(mut stream4) = inv4.invoke(bytes4).await.unwrap() else {
        panic!("expected stream after reopen");
    };
    let reopened_snap: SessionSurfacesSnapshot =
        serde_json::from_slice(stream4.next().await.unwrap().unwrap().json.as_bytes()).unwrap();
    assert_eq!(reopened_snap.surfaces.len(), 1);
    drop(stream4);

    let confirmed_closing = SessionLifecycle::close_many(&[gate]).unwrap();
    for item in &confirmed_closing {
        item.retiring();
    }
    surfaces.release_session(&s1);
    assert_eq!(surfaces.retained_bytes(), 0);

    api.close().await;
    registry.close().await;
}

#[tokio::test]
async fn sandbox_esm_budget_caps_and_confined_workspace_read_text_enforced() {
    let owner = Arc::new(SessionSurfaces::default());
    let s1 = SessionId::new("sess-sbx").unwrap();

    // 1. Valid `sandbox_esm` charges complete `module_js + style_css + props + envelope` to ByteBudget!
    let req_ok = MountSurfaceRequest {
        surface_id: "chart-1".into(),
        slot: SurfaceSlot::RightDockTab,
        payload: SurfacePayload::SandboxEsm {
            title: "Latency Histogram".into(),
            module_js: "export function render(root) { root.textContent = 'ok'; }".into(),
            style_css: Some("#sandbox-root { color: inherit; }".into()),
            props: json!({ "buckets": [1, 2, 3] }),
            capabilities: vec![
                SandboxCapability::PrefillPrompt,
                SandboxCapability::WorkspaceReadText,
            ],
        },
    };
    let receipt = owner.mount(&s1, None, req_ok).unwrap();
    assert_eq!(receipt.revision, 1);
    assert!(owner.retained_bytes() > 100);

    // 2. Duplicate capabilities and >256 KiB module_js fail before mutating state!
    let before = owner.retained_bytes();
    let dup_caps = MountSurfaceRequest {
        surface_id: "bad-caps".into(),
        slot: SurfaceSlot::RightDockTab,
        payload: SurfacePayload::SandboxEsm {
            title: "Dup".into(),
            module_js: "export function render() {}".into(),
            style_css: None,
            props: json!(null),
            capabilities: vec![SandboxCapability::CopyText, SandboxCapability::CopyText],
        },
    };
    assert!(owner.mount(&s1, None, dup_caps).is_err());
    let oversized_js = MountSurfaceRequest {
        surface_id: "huge-js".into(),
        slot: SurfaceSlot::RightDockTab,
        payload: SurfacePayload::SandboxEsm {
            title: "Huge".into(),
            module_js: "a".repeat(256 * 1024 + 1),
            style_css: None,
            props: json!(null),
            capabilities: vec![],
        },
    };
    assert!(owner.mount(&s1, None, oversized_js).is_err());
    assert_eq!(owner.retained_bytes(), before);

    // 3. Confined `read-workspace-text/1` enforces <= 64 KiB UTF-8 boundary truncation, symlink rejection, and traversal rejection!
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("notes.txt"), "hello confined world").unwrap();
    // Create >64 KiB multi-byte UTF-8 text (`'中'` is 3 UTF-8 bytes; 65536 % 3 == 1, testing exact code-point boundary truncation!)
    let big_utf8 = "中".repeat(25_000);
    assert!(big_utf8.len() > 64 * 1024);
    std::fs::write(ws.path().join("big.txt"), big_utf8.as_bytes()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        ws.path().join("notes.txt"),
        ws.path().join("escape_link.txt"),
    )
    .unwrap();

    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = ApiRegistry::new(execution);
    let reads = Arc::new(StubSessionReads::new());

    let _gate = reads.insert_session(&s1, ws.path().to_str().unwrap());
    let api =
        SessionSurfacesApi::register(&registry, owner, reads, ReadAccess::new(), None).unwrap();
    let small = workspace_text(&registry, &s1, "notes.txt", None)
        .await
        .unwrap();
    assert_eq!(small.text, "hello confined world");
    assert!(!small.truncated);
    let expected = rsi_workspace_protocol::WorkspaceId::from_bytes([1; 32]);
    assert!(matches!(
        workspace_text(&registry, &s1, "notes.txt", Some(expected)).await,
        Err(ApiError::Unavailable)
    ));

    let big = workspace_text(&registry, &s1, "big.txt", None)
        .await
        .unwrap();
    assert!(big.truncated);
    assert_eq!(big.text, big_utf8[..65535]);

    let escaped = "\u{1f}".repeat(64 * 1024);
    std::fs::write(ws.path().join("escaped.txt"), &escaped).unwrap();
    let read = workspace_text(&registry, &s1, "escaped.txt", None)
        .await
        .unwrap();
    assert_eq!(read.text, escaped);
    assert!(!read.truncated);

    #[cfg(unix)]
    {
        let escaped_path = format!("{}file", ("\u{1f}".repeat(203) + "/").repeat(5));
        assert_eq!(escaped_path.len(), 1024);
        let target = ws.path().join(&escaped_path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, &escaped).unwrap();
        let reply = workspace_text(&registry, &s1, &escaped_path, None)
            .await
            .unwrap();
        assert_eq!(reply.path, escaped_path);
        assert_eq!(reply.text, escaped);
    }

    std::fs::write(ws.path().join("broken.txt"), [b'x', 0xe4]).unwrap();
    for (path, code) in [
        ("../notes.txt", "invalid_path"),
        ("broken.txt", "not_utf8"),
        #[cfg(unix)]
        ("escape_link.txt", "symlink_rejected"),
    ] {
        let Err(ApiError::Domain(bytes)) = workspace_text(&registry, &s1, path, None).await else {
            panic!("expected {code} for {path}");
        };
        let error: SurfaceDomainError = serde_json::from_slice(bytes.as_bytes()).unwrap();
        assert_eq!(error.code, code);
    }

    api.close().await;
    registry.close().await;
}

#[tokio::test]
async fn retirement_invalidates_a_queued_surface_snapshot_before_reattachment() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = ApiRegistry::new(execution);
    let owner = Arc::new(SessionSurfaces::default());
    let reads = Arc::new(StubSessionReads::new());
    let session = SessionId::new("unread").unwrap();
    let gate = reads.insert_session(&session, "/tmp");
    let api =
        SessionSurfacesApi::register(&registry, owner.clone(), reads, ReadAccess::new(), None)
            .unwrap();
    let effect = EffectId::new("publish").unwrap();
    let publish = || {
        owner
            .mount(&session, Some(&effect), sample_declarative("card", "Live"))
            .unwrap()
    };
    let revision = publish().revision;
    let spec = observe_operation();
    let call = registry.admit(&spec.call(), CallOrigin::Local).unwrap();
    let bytes = call
        .input_budget()
        .encode(
            &SessionSurfacesTargetRequest {
                session_id: session.as_str().into(),
            },
            spec.maximum_request_bytes,
        )
        .unwrap();
    let ApiOutput::Stream(mut stream) = call.invoke(bytes).await.unwrap() else {
        panic!("expected subscription");
    };
    assert_eq!(publish().attached_observers, 1);
    let closing = SessionLifecycle::close_many(&[gate]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while publish().attached_observers != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the unread stream retained its observer");
    assert!(matches!(
        stream.next().await,
        Some(Err(ApiError::Unavailable))
    ));
    assert!(stream.next().await.is_none());
    drop(closing);
    assert_eq!(owner.get(&session).surfaces[0].revision, revision);
    api.close().await;
}

#[test]
fn queued_workspace_read_retains_admission_and_stops_when_the_session_retires() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let ws = tempfile::tempdir().unwrap();
        let registry = ApiRegistry::new(Execution::native(tokio::runtime::Handle::current()));
        let reads = Arc::new(StubSessionReads::new());
        let id = SessionId::new("queued").unwrap();
        let gate = reads.insert_session(&id, ws.path().to_str().unwrap());
        let access = ReadAccess::new();
        let api = SessionSurfacesApi::register(
            &registry,
            Arc::new(SessionSurfaces::default()),
            reads,
            access.clone(),
            None,
        )
        .unwrap();
        let (release, occupied) = tokio::sync::oneshot::channel();
        let holder = tokio::task::spawn_blocking(move || occupied.blocking_recv());
        let request = workspace_text(&registry, &id, "missing", None);
        tokio::pin!(request);
        tokio::select! {
            reply = &mut request => panic!("read bypassed the blocked worker: {reply:?}"),
            admitted = tokio::time::timeout(Duration::from_secs(2), async {
                while access.0.available_permits() != 0 {
                    tokio::task::yield_now().await;
                }
            }) => admitted.expect("read did not retain its operation slot"),
        }
        assert!(matches!(
            workspace_text(&registry, &id, "missing", None).await,
            Err(ApiError::Capacity)
        ));
        let closing = SessionLifecycle::close_many(&[gate]).unwrap();
        assert!(futures_util::FutureExt::now_or_never(closing[0].drained()).is_none());
        release.send(()).unwrap();
        holder.await.unwrap().unwrap();
        assert!(matches!(request.await, Err(ApiError::Unavailable)));
        closing[0].drained().await;
        assert_eq!(access.0.available_permits(), 1);
        api.close().await;
    });
}
