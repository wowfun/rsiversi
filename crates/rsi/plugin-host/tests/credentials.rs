use async_trait::async_trait;
use rsi_api::ApiRegistry;
use rsi_api_protocol::{AuthenticatedDevice, CallOrigin, DeviceId};
use rsi_credentials_protocol::{
    CredentialRef, CredentialSource, CredentialsResolve, ResolvedCredential, SecretValue,
};
use rsi_extension::Handler as _;
use rsi_plugin_host::{HostReverseRouter, RequestScopedHandle};
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Credentials(Notify);

#[async_trait]
impl CredentialsResolve for Credentials {
    async fn resolve(
        &self,
        _: &CredentialRef,
    ) -> rsi_credentials_protocol::Result<ResolvedCredential> {
        self.0.notified().await;
        Ok(ResolvedCredential {
            secret: SecretValue::new("fixture").unwrap(),
            source: CredentialSource::File,
        })
    }
}

#[tokio::test]
async fn pending_credential_read_requires_a_live_owner_until_delivery() {
    let runtime = rsi_meta::Runtime::default();
    let store = Arc::new(Credentials(Notify::new()));
    let router = HostReverseRouter::with_credentials(
        Arc::default(),
        Arc::default(),
        Some(store.clone()),
        BTreeSet::from([CredentialRef::new("ext.allowed", "api-key").unwrap()]),
    );
    for stop in ["request", "device", "peer", "none"] {
        let owner = DeviceId::from_bytes([1; 16]);
        let device = CancellationToken::new();
        let request = CancellationToken::new();
        let peer = CancellationToken::new();
        router.request_handles().insert(
            "req".into(),
            RequestScopedHandle::new(
                Arc::new(ApiRegistry::new(runtime.execution().clone())),
                CallOrigin::Device(AuthenticatedDevice::new(owner.clone(), device.clone())),
                Some(owner),
                request.clone(),
            ),
        );
        let read = router.call(
            "plugin.credentials.read",
            json!({ "owner":"ext.allowed", "slot":"api-key", "request_id":"req" }),
            peer.clone(),
        );
        tokio::pin!(read);
        assert!(futures_util::poll!(&mut read).is_pending());
        match stop {
            "request" => request.cancel(),
            "device" => device.cancel(),
            "peer" => peer.cancel(),
            _ => {}
        }
        store.0.notify_waiters();
        if stop == "none" {
            assert_eq!(read.await.unwrap()["secret"], "fixture");
        } else {
            assert!(
                read.await.is_err(),
                "delivered a credential after {stop} cancellation"
            );
        }
        router.request_handles().remove("req");
    }
}
