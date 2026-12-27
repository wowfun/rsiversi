use super::*;
use crate::settlement::PendingReply;
use rsi_agent_session_protocol::{
    AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId, TurnId,
};
use rsi_agent_turn_protocol::TurnClaimIssuer;
use rsi_api_protocol::{AuthenticatedDevice, DeviceId};
use rsi_execution::ExecutionLocation;
use rsi_execution::{ExecutionLease, ExecutionTargetId};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio_util::sync::CancellationToken;

#[allow(dead_code)]
#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
mod metadata;

#[derive(Debug, Default)]
struct Access {
    granted: AtomicBool,
}
impl ExecutionResolver for Access {
    fn visibility(
        &self,
        _: &rsi_api_protocol::CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        panic!("unexpected enumeration in focused resolver fixture")
    }

    fn admit_for(
        &self,
        origin: &CallOrigin,
        _: &ExecutionLocation,
        _: rsi_execution::ExecutionAdmissionKind,
    ) -> Result<ExecutionOperation> {
        match origin {
            CallOrigin::Local => panic!("history borrowed Service Local authority"),
            CallOrigin::Device(device)
                if !device.revoked.is_cancelled() && self.granted.load(Ordering::SeqCst) =>
            {
                Ok(ExecutionOperation::new(()))
            }
            CallOrigin::Device(_) | CallOrigin::Ingress(_) => Err(ApiError::Unauthorized),
        }
    }
    fn lease(&self, _: CallOrigin, _: &ExecutionLocation) -> Result<ExecutionLease> {
        panic!("history attempted an online execution connection")
    }
}
fn coordinates(path: &str) -> ExecutionCoordinates {
    ExecutionCoordinates::new(
        ExecutionLocation::Ssh {
            target: ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        },
        path,
    )
    .unwrap()
}
#[test]
fn discovery_principals_use_canonical_device_identity() {
    use sha2::{Digest as _, Sha256};
    let device = DeviceId::from_bytes([0xab; 16]);
    let authority = |id| {
        HistoryAuthority::Caller(CallOrigin::Device(AuthenticatedDevice {
            id,
            revoked: CancellationToken::new(),
        }))
    };
    let principal = authority(device.clone()).principal();
    let identity = format!("device:{}", device.as_str());
    assert_eq!(
        principal.digest(),
        hex::encode(Sha256::digest(identity.as_bytes()))
    );
    assert_eq!(principal, authority(device).principal());
    assert_ne!(
        principal,
        authority(DeviceId::from_bytes([0xac; 16])).principal()
    );
    assert_ne!(
        principal,
        HistoryAuthority::Caller(CallOrigin::Local).principal()
    );
}
#[test]
fn offline_history_rechecks_the_actual_principal_without_opening_a_connection() {
    let access = Access::default();
    let revoked = CancellationToken::new();
    let authority = HistoryAuthority::Caller(CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([1; 16]),
        revoked: revoked.clone(),
    }));
    let coords = coordinates("/remote-only");
    assert!(matches!(
        authority.admit(&access, &coords, ExecutionAdmissionKind::Scope),
        Err(ApiError::Unauthorized)
    ));
    access.granted.store(true, Ordering::SeqCst);
    assert!(
        authority
            .admit(&access, &coords, ExecutionAdmissionKind::Scope)
            .is_ok()
    );
    access.granted.store(false, Ordering::SeqCst);
    assert!(matches!(
        authority.admit(&access, &coords, ExecutionAdmissionKind::Scope),
        Err(ApiError::Unauthorized)
    ));
    access.granted.store(true, Ordering::SeqCst);
    revoked.cancel();
    assert!(matches!(
        authority.admit(&access, &coords, ExecutionAdmissionKind::Scope),
        Err(ApiError::Unauthorized)
    ));
}
fn caller_header(coords: ExecutionCoordinates) -> Arc<SessionHeader> {
    Arc::new(
        SessionHeader::new(
            SessionId::new("history-caller").unwrap(),
            1,
            coords,
            AgentPresetId::new("fixture").unwrap(),
            FrozenAgentSettings::new(
                "fixture",
                "system",
                rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap(),
    )
}

#[test]
fn agent_history_uses_its_original_lease_and_rejects_other_workspaces() {
    let coords = coordinates("/remote-only");
    let header = caller_header(coords.clone());
    let issuer = TurnClaimIssuer::new();
    let claim = issuer.issue(
        "fixture".into(),
        1,
        header.session_id().clone(),
        TurnId::new("turn").unwrap(),
        header,
        1,
        1,
        1,
    );
    let gate = Arc::new(metadata::Gate {
        maximum: Some(1),
        ..metadata::Gate::default()
    });
    let missing = HistoryAuthority::Agent(Arc::new(issuer.agent_caller(&claim).unwrap()));
    assert!(matches!(
        missing.admit(&Access::default(), &coords, ExecutionAdmissionKind::Scope),
        Err(ApiError::Unauthorized)
    ));
    let claim = issuer
        .bind_execution(
            claim,
            Some(metadata::lease(coords.location().clone(), gate.clone(), 1)),
            None,
        )
        .unwrap();
    let authority = HistoryAuthority::Agent(Arc::new(issuer.agent_caller(&claim).unwrap()));
    let workspace = rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coords);
    assert!(
        authority
            .narrow(&rsi_history_api::QueryScope::Workspace {
                workspace: workspace.clone()
            })
            .is_ok()
    );
    assert!(matches!(
        authority.narrow(&rsi_history_api::QueryScope::AccessibleHost),
        Err(ApiError::Unauthorized)
    ));
    assert!(matches!(
        authority.narrow(&rsi_history_api::QueryScope::Workspace {
            workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates(
                "/another-workspace"
            )),
        }),
        Err(ApiError::Unauthorized)
    ));
    for (requested, allowed) in [
        (workspace, true),
        (
            rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates(
                "/another-workspace",
            )),
            false,
        ),
    ] {
        let scope = rsi_history_api::QueryScope::Conversation {
            source: rsi_history_api::Scope {
                workspace: requested,
                conversation: rsi_history_api::ConversationIdentity::Native(
                    SessionId::new("another-source").unwrap(),
                ),
            },
        };
        assert_eq!(authority.narrow(&scope).is_ok(), allowed);
    }
    let held = authority
        .admit(&Access::default(), &coords, ExecutionAdmissionKind::Scope)
        .unwrap();
    assert!(matches!(
        authority.admit(&Access::default(), &coords, ExecutionAdmissionKind::Scope),
        Err(ApiError::Capacity)
    ));
    authority.recheck(&Access::default(), &coords).unwrap();
    assert_eq!(gate.active.load(Ordering::SeqCst), 1);
    assert!(matches!(
        authority.admit(
            &Access::default(),
            &coordinates("/another-workspace"),
            ExecutionAdmissionKind::Scope
        ),
        Err(ApiError::Unauthorized)
    ));
    gate.revoked.store(true, Ordering::SeqCst);
    assert!(matches!(
        authority.recheck(&Access::default(), &coords),
        Err(ApiError::Unauthorized)
    ));
    drop(held);
    assert_eq!(gate.active.load(Ordering::SeqCst), 0);
    assert!(matches!(
        authority.admit(&Access::default(), &coords, ExecutionAdmissionKind::Scope),
        Err(ApiError::Unauthorized)
    ));
}

#[test]
fn a_prepared_source_reply_is_not_published_after_use_withdrawal() {
    let coords = coordinates("/remote-only");
    let access = Access {
        granted: AtomicBool::new(true),
    };
    let authority = HistoryAuthority::Caller(CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([4; 16]),
        revoked: CancellationToken::new(),
    }));
    let admission = authority
        .admit(&access, &coords, ExecutionAdmissionKind::Scope)
        .unwrap();
    let protection = CancellationToken::new();
    let scope = rsi_history_api::Scope {
        workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coords),
        conversation: rsi_history_api::ConversationIdentity::External(
            rsi_acp_protocol::observation::ConversationId::new("saved-source").unwrap(),
        ),
    };
    let request = rsi_history_api::Request::Rebuild { scope };
    let coverage = rsi_history_api::Coverage {
        source: rsi_agent_session_protocol::ReferenceSource::Observed {
            owner: "acp".into(),
            id: "saved-source".into(),
            epoch: 1,
        },
        indexed_through: "0".into(),
        observed_through: "0".into(),
        omissions: "0".into(),
        has_more: false,
    };
    let reply = rsi_history_api::Reply::Coverage { coverage };
    assert!(
        crate::publish_source_reply(
            &authority,
            &access,
            &coords,
            Some(&protection),
            &request,
            PendingReply::ready(reply.clone())
        )
        .is_ok()
    );
    access.granted.store(false, Ordering::SeqCst);
    assert!(matches!(
        crate::publish_source_reply(
            &authority,
            &access,
            &coords,
            Some(&protection),
            &request,
            PendingReply::ready(reply.clone())
        ),
        Err(ApiError::Unauthorized)
    ));
    access.granted.store(true, Ordering::SeqCst);
    protection.cancel();
    assert!(matches!(
        crate::publish_source_reply(
            &authority,
            &access,
            &coords,
            Some(&protection),
            &request,
            PendingReply::ready(reply)
        ),
        Err(ApiError::Unauthorized)
    ));
    drop(admission);
}

#[tokio::test]
async fn undelivered_freezes_release_the_exact_pending_capture() {
    use crate::settlement::worker;
    use rsi_agent_references::References;
    use rsi_agent_session_protocol::{
        ReferenceContentKind, ReferenceRecord, ReferenceSelection, ReferenceSource,
    };
    use sha2::{Digest as _, Sha256};
    let runtime = rsi_meta::Runtime::default();
    let references = Arc::new(References::new(
        Arc::new(rsi_agent_testkit::MemoryStore::default()),
        runtime.execution().clone(),
    ));
    let header = caller_header(coordinates("/remote-only"));
    let source = ReferenceSource::Observed {
        owner: "acp".into(),
        id: "source".into(),
        epoch: 1,
    };
    let authority = HistoryAuthority::Caller(CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([4; 16]),
        revoked: CancellationToken::new(),
    }));
    let access = Access::default();
    let scope = rsi_history_api::Scope {
        workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(header.coordinates()),
        conversation: rsi_history_api::ConversationIdentity::External(
            rsi_acp_protocol::observation::ConversationId::new("source").unwrap(),
        ),
    };
    let selection = ReferenceSelection {
        record: ReferenceRecord {
            sequence: 1,
            kind: ReferenceContentKind::Assistant,
            content_index: 0,
        },
        through_seq: 1,
        start: 0,
        end: 4,
        text_sha256: hex::encode(Sha256::digest(b"text")),
        scanned_bytes: 128,
    };
    let invalid = rsi_history_api::Request::Rebuild {
        scope: scope.clone(),
    };
    let request = rsi_history_api::Request::Freeze {
        scope,
        hit: rsi_history_api::Hit {
            source: source.clone(),
            original: selection.clone(),
            preview: "text".into(),
        },
        target: header.session_id().clone(),
        start: 0,
        end: 4,
    };
    let capture = async |request: &rsi_history_api::Request| {
        let reply = observed_capture(&references, &header, &source, &selection).await;
        crate::publish_source_reply(
            &authority,
            &access,
            header.coordinates(),
            None,
            request,
            reply,
        )
    };
    for _ in 0..6 {
        assert!(matches!(
            capture(&request).await,
            Err(ApiError::Unauthorized)
        ));
        assert!(!references.has_pending(header.session_id()));
    }
    access.granted.store(true, Ordering::SeqCst);
    assert!(matches!(capture(&invalid).await, Err(ApiError::Invalid(_))));
    assert!(!references.has_pending(header.session_id()));
    let stop = CancellationToken::new();
    stop.cancel();
    assert!(matches!(
        worker(capture(&request), false, &stop).await,
        Err(ApiError::ShuttingDown)
    ));
    assert!(!references.has_pending(header.session_id()));
    let rsi_history_api::Reply::Frozen { reference } = capture(&request).await.unwrap().deliver()
    else {
        panic!("expected frozen reply")
    };
    assert!(references.has_pending(header.session_id()));
    references.release_pending(header.session_id(), &reference.snapshot);
    references.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

async fn observed_capture(
    references: &Arc<rsi_agent_references::References>,
    header: &Arc<SessionHeader>,
    source: &rsi_agent_session_protocol::ReferenceSource,
    selection: &rsi_agent_session_protocol::ReferenceSelection,
) -> PendingReply {
    use rsi_agent_references::{CaptureContext, ObservedReferenceText};
    let reference = references
        .capture_observed(
            ObservedReferenceText {
                source: source.clone(),
                coordinates: header.coordinates().clone(),
                text: "text".into(),
                selection: selection.clone(),
            },
            CaptureContext::new(
                source.clone(),
                header.coordinates().clone(),
                header.clone(),
                (),
                || true,
            )
            .unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    PendingReply::frozen(reference, references)
}
