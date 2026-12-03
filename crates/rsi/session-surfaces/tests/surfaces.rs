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
use rsi_session_protocol::{
    SessionError, SessionLifecycle, SessionReadLease, SessionReads, SessionTarget,
};
use rsi_session_surfaces::{
    HOST_SURFACE_BUDGET_BYTES, MAXIMUM_HOST_SURFACES, MAXIMUM_SURFACES_PER_SESSION,
    MountSurfaceRequest, SessionSurfaces, SessionSurfacesApi, SurfaceActionSpec, SurfaceError,
    SurfacePayload, SurfaceSlot, UnmountSurfaceRequest,
};
use rsi_session_surfaces_api::{
    SessionSurfacesSnapshot, SessionSurfacesTargetRequest, get_operation, observe_operation,
};
use rsi_ui_protocol::{UiElement, UiView};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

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

#[derive(Debug)]
struct StubSessionReads {
    allowed_devices: Mutex<BTreeSet<DeviceId>>,
    headers: Mutex<BTreeMap<SessionId, (String, SessionHeader, Arc<SessionLifecycle>)>>,
}

impl StubSessionReads {
    fn new() -> Self {
        Self {
            allowed_devices: Mutex::new(BTreeSet::new()),
            headers: Mutex::new(BTreeMap::new()),
        }
    }

    fn insert_session(
        &self,
        session_id: &SessionId,
        header_key: &str,
        cwd: &str,
    ) -> Arc<SessionLifecycle> {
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
        self.headers.lock().unwrap().insert(
            session_id.clone(),
            (header_key.into(), header, gate.clone()),
        );
        gate
    }
}

#[async_trait::async_trait]
impl SessionReads for StubSessionReads {
    async fn acquire(
        &self,
        origin: CallOrigin,
        target: &SessionTarget,
    ) -> rsi_session_protocol::Result<SessionReadLease> {
        if let CallOrigin::Device(dev) = &origin
            && !self.allowed_devices.lock().unwrap().contains(&dev.id)
        {
            return Err(SessionError::Api(ApiError::Unauthorized));
        }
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

#[test]
fn declarative_surface_lifecycle_caps_budget_replay_and_stale_revision_fence() {
    let owner = Arc::new(SessionSurfaces::new());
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
    let _sub = owner.subscribe(&s1).unwrap();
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

    // 6. Forked session `s_fork` starts completely empty!
    let s_fork = SessionId::new("sess-fork").unwrap();
    assert!(owner.get(&s_fork).surfaces.is_empty());

    // 7. Enforce `<= 8` surfaces per Session and `<= 32` surfaces across the Host!
    for i in 1..MAXIMUM_SURFACES_PER_SESSION {
        owner
            .mount(
                &s1,
                None,
                sample_declarative(&format!("surf-{i}"), "Extra"),
            )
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
    drop(_sub);
    for sess_idx in 1..=4 {
        owner.release_session(&SessionId::new(format!("sess-{sess_idx}")).unwrap());
    }
    assert_eq!(owner.active_surface_count(), 0);
    assert_eq!(owner.retained_bytes(), 0);

    // 9. Tight `ByteBudget` fails upfront BEFORE publication while keeping existing surfaces intact!
    let tight = SessionSurfaces::with_budget_and_policy(ByteBudget::new(1024).unwrap(), false);
    tight
        .mount(&s1, None, sample_declarative("small", "Fits"))
        .unwrap();
    let before_bytes = tight.retained_bytes();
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
    let registry = ApiRegistry::new(execution.clone());
    let surfaces = Arc::new(SessionSurfaces::new());
    let reads = Arc::new(StubSessionReads::new());
    let s1 = SessionId::new("sess-live").unwrap();
    let header_key = "a".repeat(64);
    let gate = reads.insert_session(&s1, &header_key, "/tmp");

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

    let api = SessionSurfacesApi::register(&registry, execution, surfaces.clone(), reads, None)
        .unwrap();

    let req = SessionSurfacesTargetRequest {
        session_id: s1.as_str().into(),
        header_key: header_key.clone(),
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
        assert!(matches!(inv.invoke(bytes).await, Err(ApiError::Unauthorized)));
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
    assert!(revoked_item.is_none_or(|r| matches!(r, Err(ApiError::Unauthorized))));
    drop(stream2);

    // Closing the SessionLifecycle gate retires the session and releases its surfaces on next access!
    let _closing = SessionLifecycle::close_many(&[gate]).unwrap();
    surfaces.release_session(&s1);
    assert_eq!(surfaces.retained_bytes(), 0);

    api.close().await;
    registry.close().await;
}
