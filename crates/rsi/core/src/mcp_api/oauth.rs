//! One pending browser authorization per configured HTTP connector.
use super::{Never, meta};
use rsi_api_protocol::{
    ApiContext, ApiError, ApiRegistrar, ApiRegistration, CallOrigin, DeviceId, Result, json_handler,
};
use rsi_configuration_access::ConfigurationAccess;
use rsi_configuration_api::McpOperation;
use rsi_credentials_protocol::{CredentialRef, CredentialsAdmin, SecretValue};
use rsi_mcp::{
    McpOwner, OAuthClient, TransportConfig,
    oauth::{Authorization, Failure},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    server: String,
    request_nonce: String,
}

#[derive(Serialize)]
struct Started {
    authorization_url: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Connected,
    Cancelled,
    Revoked,
    Denied,
    Expired,
    Changed,
    Unavailable,
}

#[derive(PartialEq)]
struct Connector {
    url: String,
    reference: CredentialRef,
    client: Box<OAuthClient>,
}

struct Pending {
    device: Option<DeviceId>,
    nonce: String,
    cancel: CancellationToken,
    result: watch::Receiver<Option<Outcome>>,
}

pub(super) struct Flows {
    owner: Arc<McpOwner>,
    access: Arc<ConfigurationAccess>,
    credentials: Arc<dyn CredentialsAdmin>,
    pending: Mutex<BTreeMap<String, Pending>>,
    pub(super) tasks: TaskTracker,
    pub(super) stop: CancellationToken,
}

fn device(context: &ApiContext) -> Result<Option<&DeviceId>> {
    match &context.origin {
        CallOrigin::Device(caller) => Ok(Some(&caller.id)),
        CallOrigin::Local => Ok(None),
        CallOrigin::Ingress(_) => Err(ApiError::Unauthorized),
    }
}

async fn authorize(
    exchange: impl Future<Output = std::result::Result<SecretValue, Failure>>,
    cancel: &CancellationToken,
    grant: &CancellationToken,
    caller: &CallOrigin,
) -> std::result::Result<SecretValue, Outcome> {
    rsi_counters::observe!(Verification);
    let disconnected = async {
        match caller.revoked_token() {
            Some(token) => token.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        ()=cancel.cancelled()=>Err(Outcome::Cancelled),
        ()=grant.cancelled()=>Err(Outcome::Revoked),
        ()=disconnected=>Err(Outcome::Revoked),
        ()=tokio::time::sleep(Duration::from_mins(3))=>Err(Outcome::Expired),
        result=exchange=>result.map_err(|error|match error {
            Failure::Denied=>Outcome::Denied,
            Failure::Unavailable=>Outcome::Unavailable,
        }),
    }
}

impl Flows {
    fn connector(&self, server: &str) -> Result<Connector> {
        match self
            .owner
            .http_transport(server)
            .map_err(|_| ApiError::Unavailable)?
        {
            Some(TransportConfig::StreamableHttp {
                url,
                oauth: Some(client),
                credential: Some(reference),
            }) => Ok(Connector {
                url,
                reference,
                client,
            }),
            _ => Err(ApiError::Invalid("Unknown OAuth connector".into())),
        }
    }

    async fn start(self: Arc<Self>, context: ApiContext, input: Request) -> Result<Started> {
        let revoked = self.access.until_revoked(&context.origin)?;
        let Request {
            server,
            request_nonce,
        } = input;
        if request_nonce.len() != 32
            || !request_nonce.bytes().all(|value| value.is_ascii_hexdigit())
        {
            return Err(ApiError::Invalid(
                "Invalid authorization request nonce".into(),
            ));
        }
        let config = self.connector(&server)?;
        let (flow, authorization_url) = Authorization::begin(&server, &config.client, &config.url)
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let caller_device = device(&context)?.cloned();
        let (completed, result) = watch::channel(None);
        let cancel = self.stop.child_token();
        {
            rsi_counters::observe!(Locking);
            let mut pending = self.pending.lock().expect("connector attempts");
            let std::collections::btree_map::Entry::Vacant(entry) = pending.entry(server.clone())
            else {
                return Err(ApiError::Capacity);
            };
            entry.insert(Pending {
                device: caller_device,
                nonce: request_nonce,
                cancel: cancel.clone(),
                result,
            });
        }
        let service = self.clone();
        self.tasks.spawn(async move {
            let token = authorize(
                flow.exchange(&config.client, &config.url),
                &cancel,
                &revoked,
                &context.origin,
            )
            .await;
            let outcome = match token {
                Ok(secret) => {
                    service
                        .publish(&context.origin, &server, &config, secret)
                        .await
                }
                Err(outcome) => outcome,
            };
            rsi_counters::observe!(Locking);
            service
                .pending
                .lock()
                .expect("connector attempts")
                .remove(&server);
            let _ = completed.send(Some(outcome));
        });
        Ok(Started { authorization_url })
    }

    async fn publish(
        &self,
        caller: &CallOrigin,
        server: &str,
        expected: &Connector,
        token: SecretValue,
    ) -> Outcome {
        let _lease = match self.access.admit(caller) {
            Ok(lease) => lease,
            Err(ApiError::Unauthorized) => return Outcome::Revoked,
            Err(_) => return Outcome::Unavailable,
        };
        let Ok(current) = self.connector(server) else {
            return Outcome::Changed;
        };
        if &current != expected {
            return Outcome::Changed;
        }
        match self.credentials.set(&expected.reference, token).await {
            Ok(()) => Outcome::Connected,
            Err(_) => Outcome::Unavailable,
        }
    }

    async fn observe(
        &self,
        context: &ApiContext,
        request: Request,
        cancel: bool,
    ) -> Result<Outcome> {
        let caller_device = device(context)?;
        let mut result = {
            rsi_counters::observe!(Locking);
            let pending = self.pending.lock().expect("connector attempts");
            let attempt = pending
                .get(&request.server)
                .filter(|attempt| {
                    attempt.device.as_ref() == caller_device
                        && attempt.nonce == request.request_nonce
                })
                .ok_or(ApiError::Unauthorized)?;
            if cancel {
                attempt.cancel.cancel();
            }
            attempt.result.clone()
        };
        result
            .wait_for(Option::is_some)
            .await
            .map(|outcome| outcome.expect("completed authorization"))
            .map_err(|_| ApiError::Unavailable)
    }
}

pub(super) fn register(
    owner: Arc<McpOwner>,
    access: Arc<ConfigurationAccess>,
    credentials: Arc<dyn CredentialsAdmin>,
    registrar: &dyn ApiRegistrar,
    registrations: &mut Vec<ApiRegistration>,
) -> rsi_meta::Result<Arc<Flows>> {
    let service = Arc::new(Flows {
        owner,
        access,
        credentials,
        pending: Mutex::default(),
        tasks: TaskTracker::new(),
        stop: CancellationToken::new(),
    });
    let start = service.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::OAuthStart.spec(),
                json_handler(move |context, input| {
                    let owner = start.clone();
                    async move { owner.start(context, input).await.map(Ok::<_, Never>) }
                }),
            )
            .map_err(meta)?,
    );
    for (operation, cancel) in [
        (McpOperation::OAuthWait, false),
        (McpOperation::OAuthCancel, true),
    ] {
        let owner = service.clone();
        registrations.push(
            registrar
                .register(
                    operation.spec(),
                    json_handler(move |context, input| {
                        let owner = owner.clone();
                        async move {
                            owner
                                .observe(&context, input, cancel)
                                .await
                                .map(Ok::<_, Never>)
                        }
                    }),
                )
                .map_err(meta)?,
        );
    }
    Ok(service)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn pending_authorization_expires_and_revocation_preempts_a_ready_exchange() {
        let stop = CancellationToken::new();
        let revoked = CancellationToken::new();
        let begin = tokio::time::Instant::now();
        let pending = authorize(std::future::pending(), &stop, &revoked, &CallOrigin::Local).await;
        assert_eq!(pending.unwrap_err(), Outcome::Expired);
        assert_eq!(begin.elapsed(), Duration::from_mins(3));
        revoked.cancel();
        let ready = async { Ok(SecretValue::new("fixture-only").unwrap()) };
        assert_eq!(
            authorize(ready, &stop, &revoked, &CallOrigin::Local)
                .await
                .unwrap_err(),
            Outcome::Revoked
        );
    }
}
