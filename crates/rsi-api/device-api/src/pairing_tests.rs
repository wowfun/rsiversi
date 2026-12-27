use super::*;
use async_trait::async_trait;
use rsi_api_protocol::{AuthenticatedDevice, CallOrigin, DeviceId};
use std::sync::{
    Barrier,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

const SECRET_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECRET_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[derive(Debug, Default)]
struct Devices(AtomicUsize);
#[async_trait]
impl DeviceAdministration for Devices {
    fn managed_device(&self, _: &str) -> Result<Option<DeviceId>> {
        Ok(Some(DeviceId::from_bytes([1; 16])))
    }
    async fn register(&self, label: &str) -> Result<RegisteredDevice> {
        self.0.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        Ok(RegisteredDevice {
            record: DeviceRecord {
                id: DeviceId::from_bytes([2; 16]),
                label: label.into(),
            },
            token: SecretValue::new("c".repeat(64)).unwrap(),
        })
    }
    fn contains(&self, _: &DeviceId) -> Result<bool> {
        panic!("pairing does not query membership separately")
    }
    fn list(&self, omit_slot: Option<&str>) -> Result<Vec<DeviceRecord>> {
        assert_eq!(omit_slot, Some("owner"));
        Ok(vec![])
    }
    async fn revoke(&self, id: &DeviceId) -> Result<bool> {
        assert_eq!(id, &DeviceId::from_bytes([2; 16]));
        Ok(true)
    }
}

fn open() -> (Arc<Devices>, PairingEndpoint) {
    let devices = Arc::new(Devices::default());
    let hub = BrowserPairing::new(devices.clone(), "owner");
    (devices, hub.listen("https://test.invalid".into()))
}

fn invite(endpoint: &PairingEndpoint) -> (u64, String) {
    let hub = &endpoint.service;
    hub.invite(Invite {
        listener: endpoint.id,
    })
    .unwrap();
    let offer = hub
        .snapshot()
        .unwrap()
        .listeners
        .pop()
        .unwrap()
        .invitation
        .unwrap();
    assert!(offer.remaining_ms <= 180_000);
    let Display::Waiting { code } = offer.phase else {
        panic!("expected open invitation")
    };
    assert_eq!(code.len(), 6);
    (offer.id, code)
}

#[tokio::test]
async fn only_the_active_owner_credential_can_manage_devices() {
    let (_, endpoint) = open();
    let hub = &endpoint.service;
    let owner = DeviceId::from_bytes([1; 16]);
    let revoked = CancellationToken::new();
    let device = |id| {
        CallOrigin::Device(AuthenticatedDevice {
            id,
            revoked: revoked.clone(),
        })
    };
    assert!(matches!(
        hub.authorize(&device(DeviceId::from_bytes([2; 16]))),
        Err(ApiError::Unauthorized)
    ));
    let caller = device(owner.clone());
    hub.authorize(&caller).unwrap();
    assert!(hub.snapshot().unwrap().devices.is_empty());
    assert!(matches!(
        hub.revoke(Revoke { id: owner }).await,
        Err(ApiError::Unauthorized)
    ));
    revoked.cancel();
    assert!(matches!(
        hub.authorize(&caller),
        Err(ApiError::Unauthorized)
    ));
}

#[tokio::test]
async fn simultaneous_applicants_and_decisions_issue_one_cookie_only_to_the_winner() {
    let (devices, endpoint) = open();
    let hub = &endpoint.service;
    let (id, code) = invite(&endpoint);
    let gate = Barrier::new(2);
    let [a, b] = std::thread::scope(|scope| {
        let claim = |key| {
            gate.wait();
            endpoint
                .exchange("claim", key, Some(&code), BrowserDescription::default())
                .unwrap()
        };
        let first = scope.spawn(move || claim(SECRET_A));
        let second = claim(SECRET_B);
        [first.join().unwrap(), second]
    });
    let (winner, loser, confirmation) = match (a, b) {
        (PairingReply::Pending { confirmation }, PairingReply::Used) => {
            (SECRET_A, SECRET_B, confirmation)
        }
        (PairingReply::Used, PairingReply::Pending { confirmation }) => {
            (SECRET_B, SECRET_A, confirmation)
        }
        other => panic!("unexpected claim results {other:?}"),
    };
    assert_eq!(devices.0.load(Ordering::Relaxed), 0);
    assert!(matches!(
        endpoint
            .exchange("cancel", loser, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Used
    ));
    assert!(
        matches!(endpoint.exchange("claim",winner,Some(&code), BrowserDescription::default()).unwrap(), PairingReply::Pending{confirmation:n} if n==confirmation)
    );
    let decide = |number: String| Decide {
        invitation: id,
        listener: endpoint.id,
        decision: Decision::Approve {
            confirmation: number,
        },
    };
    hub.decide(decide("different".into())).await.unwrap();
    assert_eq!(devices.0.load(Ordering::Relaxed), 0);
    let (left, right) = tokio::join!(
        hub.decide(decide(confirmation.clone())),
        hub.decide(decide(confirmation))
    );
    left.unwrap();
    right.unwrap();
    assert_eq!(devices.0.load(Ordering::Relaxed), 1);
    let receipt = serde_json::to_string(&hub.snapshot().unwrap()).unwrap();
    assert!(!receipt.contains(winner) && !receipt.contains(&"c".repeat(64)));
    assert!(matches!(
        endpoint
            .exchange("status", loser, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Used
    ));
    for _ in 0..2 {
        let delivered = endpoint
            .exchange("status", winner, None, BrowserDescription::default())
            .unwrap();
        assert_eq!(
            serde_json::to_string(&delivered).unwrap(),
            r#"{"status":"completed"}"#
        );
        assert!(
            matches!(delivered,PairingReply::Completed{token} if token.expose_secret()=="c".repeat(64))
        );
    }
    hub.revoke(Revoke {
        id: DeviceId::from_bytes([2; 16]),
    })
    .await
    .unwrap();
    assert!(matches!(
        endpoint
            .exchange("status", winner, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Revoked
    ));
}

#[tokio::test]
async fn inviting_the_next_browser_preserves_only_live_approved_deliveries() {
    let (devices, endpoint) = open();
    let hub = &endpoint.service;
    let (id, code) = invite(&endpoint);
    let PairingReply::Pending { confirmation } = endpoint
        .exchange(
            "claim",
            SECRET_A,
            Some(&code),
            BrowserDescription::default(),
        )
        .unwrap()
    else {
        panic!("missing comparison number")
    };
    hub.decide(Decide {
        listener: endpoint.id,
        invitation: id,
        decision: Decision::Approve { confirmation },
    })
    .await
    .unwrap();
    let (_, next) = invite(&endpoint);
    // This registry snapshot predates the approval, as when listing overlaps it.
    assert!(hub.snapshot().unwrap().devices.is_empty());
    assert!(matches!(
        endpoint
            .exchange("status", SECRET_A, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Completed { .. }
    ));
    assert!(matches!(
        endpoint
            .exchange(
                "claim",
                SECRET_B,
                Some(&next),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Pending { .. }
    ));
    hub.revoke(Revoke {
        id: DeviceId::from_bytes([2; 16]),
    })
    .await
    .unwrap();
    assert!(!matches!(
        endpoint
            .exchange("status", SECRET_A, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Completed { .. }
    ));
    assert!(matches!(
        endpoint
            .exchange("status", SECRET_B, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Pending { .. }
    ));
    assert_eq!(devices.0.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn wrong_attempts_expiry_and_cancellation_never_register_or_extend_an_invitation() {
    let (devices, endpoint) = open();
    let hub = endpoint.service.clone();
    let (first, code) = invite(&endpoint);
    let other = hub.listen("https://other.invalid".into());
    assert!(matches!(
        other
            .exchange(
                "claim",
                SECRET_A,
                Some(&code),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Expired
    ));
    drop(other);
    assert!(
        endpoint
            .exchange("claim", "short", Some(&code), BrowserDescription::default())
            .is_err()
    );
    assert!(
        endpoint
            .exchange(
                "claim",
                SECRET_A,
                Some("1234"),
                BrowserDescription::default()
            )
            .is_err()
    );
    let wrong = if code == "123456" { "654321" } else { "123456" };
    for _ in 1..ATTEMPTS {
        assert!(matches!(
            endpoint
                .exchange(
                    "claim",
                    SECRET_A,
                    Some(wrong),
                    BrowserDescription::default()
                )
                .unwrap(),
            PairingReply::Invalid
        ));
    }
    assert!(matches!(
        endpoint
            .exchange(
                "claim",
                SECRET_A,
                Some(wrong),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Exhausted
    ));
    assert!(matches!(
        endpoint
            .exchange(
                "claim",
                SECRET_A,
                Some(&code),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Exhausted
    ));
    let (second, code) = invite(&endpoint);
    hub.decide(Decide {
        listener: endpoint.id,
        invitation: first,
        decision: Decision::Cancel,
    })
    .await
    .unwrap();
    assert!(matches!(
        endpoint
            .exchange(
                "claim",
                SECRET_A,
                Some(&code),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Pending { .. }
    ));
    assert!(matches!(
        endpoint
            .exchange("cancel", SECRET_A, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Cancelled
    ));
    let (_, code) = invite(&endpoint);
    assert!(matches!(
        endpoint
            .exchange(
                "claim",
                SECRET_B,
                Some(&code),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Pending { .. }
    ));
    {
        let mut state = hub.state();
        let offer = state
            .listeners
            .get_mut(&endpoint.id)
            .unwrap()
            .invitation
            .as_mut()
            .unwrap();
        assert_ne!(second, offer.id);
        offer.expires = Instant::now();
    }
    assert!(matches!(
        endpoint
            .exchange("status", SECRET_B, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Expired
    ));
    let (last, code) = invite(&endpoint);
    hub.decide(Decide {
        listener: endpoint.id,
        invitation: last,
        decision: Decision::Cancel,
    })
    .await
    .unwrap();
    assert!(matches!(
        endpoint
            .exchange(
                "claim",
                SECRET_B,
                Some(&code),
                BrowserDescription::default()
            )
            .unwrap(),
        PairingReply::Cancelled
    ));
    drop(endpoint);
    assert!(hub.snapshot().unwrap().listeners.is_empty());
    assert_eq!(devices.0.load(Ordering::Relaxed), 0);
}

#[test]
fn overlapping_tabs_keep_one_presence_until_the_last_socket_drops() {
    let (_, endpoint) = open();
    let hub = &endpoint.service;
    let mut changes = hub.changes.subscribe();
    let id = DeviceId::from_bytes([2; 16]);
    assert!(hub.state().connected.is_empty());
    let first = endpoint.connect(
        &id,
        BrowserDescription {
            name: Some("Firefox"),
            major: Some(130),
            platform: Some("Linux"),
            form_factor: Some("desktop"),
        },
    );
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    let second = endpoint.connect(&id, BrowserDescription::default());
    drop(first);
    assert!(!changes.has_changed().unwrap());
    let presence = hub.state().connected[&id].presence;
    assert!(presence.secure && presence.since_ms > 0);
    assert_eq!(presence.description.name, Some("Firefox"));
    drop(second);
    assert!(changes.has_changed().unwrap());
    assert!(hub.state().connected.is_empty());
}

#[test]
fn guest_reads_do_not_wake_the_owner_and_deadlines_belong_to_open_invitations() {
    let (_, endpoint) = open();
    let hub = &endpoint.service;
    let (_, code) = invite(&endpoint);
    let expires = hub.snapshot().unwrap().expires.unwrap();
    let mut changes = hub.changes.subscribe();
    endpoint
        .exchange(
            "claim",
            SECRET_A,
            Some(&code),
            BrowserDescription::default(),
        )
        .unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    for _ in 0..3 {
        endpoint
            .exchange("status", SECRET_A, None, BrowserDescription::default())
            .unwrap();
    }
    assert!(!changes.has_changed().unwrap());
    assert_eq!(hub.snapshot().unwrap().expires.unwrap(), expires);
    endpoint
        .exchange("cancel", SECRET_A, None, BrowserDescription::default())
        .unwrap();
    assert!(changes.has_changed().unwrap());
    assert!(hub.snapshot().unwrap().expires.is_none());
}

#[tokio::test]
async fn anonymous_pairing_and_qr_are_independent_and_owner_approval_is_exact() {
    let (devices, endpoint) = open();
    let hub = &endpoint.service;
    let (qr, code) = invite(&endpoint);
    let browser = BrowserDescription {
        name: Some("Firefox"),
        platform: Some("Linux"),
        ..BrowserDescription::default()
    };
    let submit = || {
        endpoint
            .exchange("request", SECRET_A, None, browser)
            .unwrap()
    };
    let PairingReply::Pending { confirmation } = submit() else {
        panic!("pending")
    };
    assert_eq!(confirmation.len(), 8);
    assert!(
        confirmation
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    );
    let mut changes = hub.changes.subscribe();
    for _ in 0..3 {
        assert!(
            matches!(submit(),PairingReply::Pending { confirmation: seen } if seen == confirmation)
        );
    }
    assert!(!changes.has_changed().unwrap());
    let mut snapshot = hub.snapshot().unwrap();
    assert!(!serde_json::to_string(&snapshot).unwrap().contains(SECRET_A));
    let listener = snapshot.listeners.pop().unwrap();
    assert!(
        matches!(listener.invitation.unwrap().phase,Display::Waiting{code: seen} if seen == code)
    );
    let [direct] = listener.requests.as_slice() else {
        panic!("one request")
    };
    assert_eq!(direct.label, "Firefox on Linux");
    assert!(matches!(
        endpoint
            .exchange("request", SECRET_B, None, browser)
            .unwrap(),
        PairingReply::RateLimited
    ));
    let PairingReply::Pending {
        confirmation: comparison,
    } = endpoint
        .exchange("claim", SECRET_B, Some(&code), browser)
        .unwrap()
    else {
        panic!("QR claimant")
    };
    changes.borrow_and_update();
    let approve = |id, number: &str| Decide {
        listener: endpoint.id,
        invitation: id,
        decision: Decision::Approve {
            confirmation: number.into(),
        },
    };
    hub.decide(approve(qr, &confirmation)).await.unwrap();
    hub.decide(approve(direct.id, &comparison)).await.unwrap();
    assert_eq!(devices.0.load(Ordering::Relaxed), 0);
    assert!(!changes.has_changed().unwrap());
    let (a, b) = tokio::join!(
        hub.decide(approve(direct.id, &confirmation)),
        hub.decide(approve(direct.id, &confirmation))
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(devices.0.load(Ordering::Relaxed), 1);
    assert!(hub.snapshot().unwrap().listeners[0].requests.is_empty());
    assert!(matches!(submit(), PairingReply::Completed { .. }));
    assert!(matches!(
        endpoint
            .exchange("status", SECRET_B, None, browser)
            .unwrap(),
        PairingReply::Pending { .. }
    ));
    hub.revoke(Revoke {
        id: DeviceId::from_bytes([2; 16]),
    })
    .await
    .unwrap();
    assert!(matches!(submit(), PairingReply::Revoked));
}

#[test]
fn requests_are_limited_per_listener_and_cancellation_cannot_be_replayed() {
    let (_, endpoint) = open();
    let other = endpoint.service.listen("https://other.invalid".into());
    let send = |action: &str, key: &str| {
        endpoint
            .exchange(action, key, None, BrowserDescription::default())
            .unwrap()
    };
    for index in 0..REQUESTS_PER_LISTENER {
        let key = format!("{index:064x}");
        assert!(matches!(
            send("request", &key),
            PairingReply::Pending { .. }
        ));
        endpoint
            .service
            .state()
            .listeners
            .get_mut(&endpoint.id)
            .unwrap()
            .requests
            .last_mut()
            .unwrap()
            .expires -= REQUEST_INTERVAL;
    }
    assert!(matches!(
        send("request", SECRET_A),
        PairingReply::RateLimited
    ));
    assert!(matches!(
        other
            .exchange("request", SECRET_A, None, BrowserDescription::default())
            .unwrap(),
        PairingReply::Pending { .. }
    ));
    let first = "0".repeat(64);
    assert!(matches!(send("cancel", &first), PairingReply::Cancelled));
    assert!(matches!(send("request", &first), PairingReply::Cancelled));
    endpoint
        .service
        .state()
        .listeners
        .get_mut(&endpoint.id)
        .unwrap()
        .requests[0]
        .expires = Instant::now();
    assert!(matches!(
        send("request", SECRET_A),
        PairingReply::Pending { .. }
    ));
    assert_eq!(
        endpoint.service.state().listeners[&endpoint.id]
            .requests
            .len(),
        REQUESTS_PER_LISTENER
    );
    assert!(matches!(send("status", &first), PairingReply::Expired));
}
