//! Single-use browser invitations. The listener owns the lifetime of its offer.
use crate::{DeviceApi, Never, Revoke};
use rsi_api_protocol::{
    ApiError, ApiRegistrar, CallOrigin, DeviceAdministration, DeviceRecord, OperationAccess,
    OperationClass, OperationEffect, OperationId, OperationSpec, RegisteredDevice, RequestEncoding,
    Result, json_handler,
};
use rsi_credentials_protocol::SecretValue;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq as _;

const LIFETIME: Duration = Duration::from_mins(3);
const ATTEMPTS: u8 = 5;

fn number() -> Result<String> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|_| ApiError::Backend("OS entropy failed".into()))?;
    Ok(format!("{:06}", u64::from_le_bytes(bytes) % 1_000_000))
}

/// Optional shared invitation owner supplied to the deployment's browser listeners.
#[derive(Debug)]
pub struct BrowserPairingContract;
impl rsi_meta::LocalContract for BrowserPairingContract {
    const KEY: &'static str = "rsi.api.browser-pairing";
    type Service = BrowserPairing;
}

/// Process-local pairing state. Only the existing Device registry persists credentials.
pub struct BrowserPairing {
    devices: Arc<dyn DeviceAdministration>,
    slot: &'static str,
    state: Mutex<State>,
}

impl std::fmt::Debug for BrowserPairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserPairing").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    sequence: u64,
    listeners: BTreeMap<u64, Listener>,
}

struct Listener {
    origin: String,
    invitation: Option<Invitation>,
    previous: Vec<Delivery>,
}

struct Delivery {
    expires: Instant,
    key: SecretValue,
    device: RegisteredDevice,
}

fn key_matches(key: &SecretValue, supplied: &str) -> bool {
    bool::from(key.expose_secret().as_bytes().ct_eq(supplied.as_bytes()))
}

struct Invitation {
    id: u64,
    label: String,
    expires: Instant,
    phase: Phase,
}

enum Phase {
    Waiting {
        code: String,
        left: u8,
    },
    Pending {
        key: SecretValue,
        confirmation: String,
        approving: bool,
    },
    Approved(Delivery),
    Cancelled,
    Exhausted,
    Expired,
    Revoked,
}

impl Invitation {
    fn expire(&mut self, now: Instant) {
        if now >= self.expires {
            self.phase = Phase::Expired;
        }
    }

    fn view(&mut self, now: Instant) -> Offer {
        self.expire(now);
        let phase = match &self.phase {
            Phase::Waiting { code, .. } => Display::Waiting { code: code.clone() },
            Phase::Pending {
                confirmation,
                approving: false,
                ..
            } => Display::Pending {
                confirmation: confirmation.clone(),
            },
            Phase::Pending {
                approving: true, ..
            } => Display::Saving,
            Phase::Approved(delivery) => Display::Approved {
                device: delivery.device.record.id.clone(),
            },
            Phase::Cancelled => Display::Cancelled,
            Phase::Exhausted => Display::Exhausted,
            Phase::Expired => Display::Expired,
            Phase::Revoked => Display::Revoked,
        };
        Offer {
            id: self.id,
            label: self.label.clone(),
            remaining_ms: self.expires.saturating_duration_since(now).as_millis(),
            phase,
        }
    }

    fn exchange(&mut self, action: GuestAction<'_>, supplied: &str) -> Result<PairingReply> {
        use PairingReply as Reply;
        self.expire(Instant::now());
        Ok(match &mut self.phase {
            Phase::Waiting { code, left } => {
                let GuestAction::Claim(attempt) = action else {
                    return Ok(Reply::Expired);
                };
                if attempt == code {
                    let confirmation = number()?;
                    self.phase = Phase::Pending {
                        key: SecretValue::new(supplied).map_err(|_| ApiError::Unauthorized)?,
                        confirmation: confirmation.clone(),
                        approving: false,
                    };
                    Reply::Pending { confirmation }
                } else {
                    *left -= 1;
                    if *left == 0 {
                        self.phase = Phase::Exhausted;
                        Reply::Exhausted
                    } else {
                        Reply::Invalid
                    }
                }
            }
            Phase::Pending {
                key,
                confirmation,
                approving,
            } if key_matches(key, supplied) => {
                if !*approving && matches!(action, GuestAction::Cancel) {
                    self.phase = Phase::Cancelled;
                    Reply::Cancelled
                } else {
                    Reply::Pending {
                        confirmation: confirmation.clone(),
                    }
                }
            }
            Phase::Approved(delivery) if key_matches(&delivery.key, supplied) => Reply::Completed {
                token: delivery.device.token.clone(),
            },
            Phase::Pending { .. } | Phase::Approved(_) => Reply::Used,
            Phase::Cancelled => Reply::Cancelled,
            Phase::Exhausted => Reply::Exhausted,
            Phase::Expired => Reply::Expired,
            Phase::Revoked => Reply::Revoked,
        })
    }
}

/// A single active HTTP Origin. Dropping the listener invalidates pending delivery.
#[derive(Debug)]
pub struct PairingEndpoint {
    service: Arc<BrowserPairing>,
    id: u64,
}
impl Drop for PairingEndpoint {
    fn drop(&mut self) {
        self.service.state().listeners.remove(&self.id);
    }
}

#[derive(Copy, Clone)]
enum GuestAction<'a> {
    Claim(&'a str),
    Status,
    Cancel,
}

/// Anonymous browser status. The cookie value is only for the HTTP adapter.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum PairingReply {
    /// Display this number for comparison with the owner.
    Pending {
        /// A display number independent of both credentials.
        confirmation: String,
    },
    /// The adapter checks this credential before issuing its cookie.
    Completed {
        /// Never included in the JSON status.
        #[serde(skip)]
        token: SecretValue,
    },
    /// A wrong six-digit code used one attempt.
    Invalid,
    /// Another applicant already claimed the code.
    Used,
    /// Explicit cancellation by the owner or applicant.
    Cancelled,
    /// No more attempts for this invitation.
    Exhausted,
    /// The request is no longer available.
    Expired,
    /// This credential has been revoked.
    Revoked,
}

impl PairingEndpoint {
    /// Processes one anonymous exchange on this listener. No incoming authority is persisted.
    pub fn exchange(&self, action: &str, key: &str, code: Option<&str>) -> Result<PairingReply> {
        if key.len() != 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(ApiError::Unauthorized);
        }
        let action = match (action, code) {
            ("claim", Some(value))
                if value.len() == 6 && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                GuestAction::Claim(value)
            }
            ("status", None) => GuestAction::Status,
            ("cancel", None) => GuestAction::Cancel,
            _ => return Err(ApiError::Invalid("invalid pairing request".into())),
        };
        let mut state = self.service.state();
        let listener = state
            .listeners
            .get_mut(&self.id)
            .expect("listener is registered until endpoint drop");
        if let Some(delivery) = listener.previous.iter().find(|d| key_matches(&d.key, key)) {
            return Ok(if delivery.expires > Instant::now() {
                PairingReply::Completed {
                    token: delivery.device.token.clone(),
                }
            } else {
                PairingReply::Expired
            });
        }
        let Some(offer) = &mut listener.invitation else {
            return Ok(PairingReply::Expired);
        };
        offer.exchange(action, key)
    }
}

#[derive(Serialize)]
struct Snapshot {
    listeners: Vec<Surface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    devices: Option<Vec<DeviceRecord>>,
}
#[derive(Serialize)]
struct Surface {
    id: u64,
    origin: String,
    invitation: Option<Offer>,
}
#[derive(Serialize)]
struct Offer {
    id: u64,
    label: String,
    remaining_ms: u128,
    #[serde(flatten)]
    phase: Display,
}
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Display {
    Waiting { code: String },
    Pending { confirmation: String },
    Saving,
    Approved { device: rsi_api_protocol::DeviceId },
    Cancelled,
    Expired,
    Exhausted,
    Revoked,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    #[serde(default)]
    devices: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invite {
    listener: u64,
    label: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decide {
    listener: u64,
    invitation: u64,
    decision: Decision,
}
impl Decide {
    fn find<'s>(&self, state: &'s mut State) -> Option<&'s mut Invitation> {
        state
            .listeners
            .get_mut(&self.listener)?
            .invitation
            .as_mut()
            .filter(|offer| offer.id == self.invitation)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
enum Decision {
    Cancel,
    Approve { confirmation: String },
}

impl BrowserPairing {
    /// Binds approval to the exact deployment-managed browser credential.
    pub fn new(devices: Arc<dyn DeviceAdministration>, slot: &'static str) -> Arc<Self> {
        Arc::new(Self {
            devices,
            slot,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Publishes a listener after its transport validates the exact Origin.
    pub fn listen(self: &Arc<Self>, origin: String) -> PairingEndpoint {
        let mut state = self.state();
        state.sequence += 1;
        let id = state.sequence;
        state.listeners.insert(
            id,
            Listener {
                origin,
                invitation: None,
                previous: Vec::new(),
            },
        );
        PairingEndpoint {
            service: Arc::clone(self),
            id,
        }
    }

    fn authorize(&self, caller: &CallOrigin) -> Result<()> {
        if self.devices.owns_managed_slot(self.slot, caller)? {
            Ok(())
        } else {
            Err(ApiError::Unauthorized)
        }
    }

    fn snapshot(&self, devices: bool) -> Result<Snapshot> {
        let devices = if devices {
            let owner = self.devices.managed_device(self.slot)?;
            let mut devices = self.devices.list()?;
            devices.retain(|row| owner.as_ref().is_none_or(|device| device.id != row.id));
            Some(devices)
        } else {
            None
        };
        let now = Instant::now();
        let listeners = self
            .state()
            .listeners
            .iter_mut()
            .map(|(&id, listener)| {
                listener.previous.retain(|delivery| delivery.expires > now);
                Surface {
                    id,
                    origin: listener.origin.clone(),
                    invitation: listener.invitation.as_mut().map(|offer| offer.view(now)),
                }
            })
            .collect();
        Ok(Snapshot { listeners, devices })
    }

    fn invite(&self, request: Invite) -> Result<()> {
        DeviceRecord::validate_label(&request.label)?;
        let mut state = self.state();
        let now = Instant::now();
        let id = state.sequence + 1;
        let listener = state
            .listeners
            .get_mut(&request.listener)
            .ok_or(ApiError::Unavailable)?;
        if let Some(previous) = &mut listener.invitation {
            previous.expire(now);
            if matches!(
                previous.phase,
                Phase::Waiting { .. } | Phase::Pending { .. }
            ) {
                return Ok(());
            }
        }
        let previous = listener.invitation.replace(Invitation {
            id,
            label: request.label,
            expires: now + LIFETIME,
            phase: Phase::Waiting {
                code: number()?,
                left: ATTEMPTS,
            },
        });
        if let Some(Invitation {
            phase: Phase::Approved(delivery),
            ..
        }) = previous
        {
            listener.previous.retain(|delivery| delivery.expires > now);
            listener.previous.push(delivery);
        }
        state.sequence = id;
        Ok(())
    }

    async fn decide(&self, request: Decide) -> Result<()> {
        let label = {
            let mut state = self.state();
            let Some(offer) = request.find(&mut state) else {
                return Ok(());
            };
            offer.expire(Instant::now());
            match (&request.decision, &mut offer.phase) {
                (
                    Decision::Cancel,
                    Phase::Waiting { .. }
                    | Phase::Pending {
                        approving: false, ..
                    },
                ) => {
                    offer.phase = Phase::Cancelled;
                    return Ok(());
                }
                (
                    Decision::Approve { confirmation },
                    Phase::Pending {
                        confirmation: seen,
                        approving,
                        ..
                    },
                ) if !*approving && confirmation == seen => {
                    *approving = true;
                    offer.label.clone()
                }
                _ => return Ok(()),
            }
        };
        // The first approval is owned by dispatch even if its listener retires.
        let saved = self.devices.register(&label).await;
        let mut state = self.state();
        let Some(offer) = request.find(&mut state) else {
            return saved.map(drop);
        };
        if let Phase::Pending { key, .. } = std::mem::replace(&mut offer.phase, Phase::Expired) {
            match saved {
                Ok(device) => {
                    offer.phase = Phase::Approved(Delivery {
                        key,
                        device,
                        expires: offer.expires,
                    });
                }
                Err(error) => {
                    offer.phase = Phase::Cancelled;
                    return Err(error);
                }
            }
        } else {
            saved?;
        }

        Ok(())
    }

    async fn revoke(&self, request: Revoke) -> Result<()> {
        if self
            .devices
            .managed_device(self.slot)?
            .is_some_and(|owner| owner.id == request.id)
        {
            return Err(ApiError::Unauthorized);
        }
        self.devices.revoke(&request.id).await?;
        for listener in self.state().listeners.values_mut() {
            listener
                .previous
                .retain(|d| d.device.record.id != request.id);
            if let Some(offer) = &mut listener.invitation
                && matches!(&offer.phase,Phase::Approved(delivery) if delivery.device.record.id==request.id)
            {
                offer.phase = Phase::Revoked;
            }
        }
        Ok(())
    }

    fn handler<I, F, Fut>(self: &Arc<Self>, action: F) -> Arc<dyn rsi_api_protocol::ApiHandler>
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        F: Fn(Arc<Self>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Snapshot>> + Send + 'static,
    {
        let service = self.clone();
        json_handler(move |context, request| {
            let work = service
                .authorize(&context.origin)
                .map(|()| action(service.clone(), request));
            async move { Ok(Ok::<_, Never>(work?.await?)) }
        })
    }

    pub(super) fn install(
        self: &Arc<Self>,
        registrar: &dyn ApiRegistrar,
        api: &mut DeviceApi,
    ) -> Result<()> {
        use OperationEffect::{Mutation, Read};
        let handlers = [
            (
                "status",
                Read,
                self.handler(
                    |service, query: Status| async move { service.snapshot(query.devices) },
                ),
            ),
            (
                "invite",
                Mutation,
                self.handler(|service, request| async move {
                    service.invite(request)?;
                    service.snapshot(false)
                }),
            ),
            (
                "decide",
                Mutation,
                self.handler(|service, request| async move {
                    service.decide(request).await?;
                    service.snapshot(true)
                }),
            ),
            (
                "revoke",
                Mutation,
                self.handler(|service, request| async move {
                    service.revoke(request).await?;
                    service.snapshot(true)
                }),
            ),
        ];
        for (name, effect, handler) in handlers {
            api.0.push(registrar.register(
                OperationSpec {
                    protocol: rsi_api_protocol::wire_contract!(),
                    id: OperationId::new("browser-pairing", name, 1)?,
                    access: OperationAccess::Credential,
                    class: OperationClass::Control,
                    effect,
                    encoding: RequestEncoding::Json,
                    maximum_request_bytes: 1024,
                    maximum_response_bytes: 128 * 1024,
                },
                handler,
            )?);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
