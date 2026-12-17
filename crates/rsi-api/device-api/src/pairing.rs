//! Single-use browser invitations. The listener owns the lifetime of its offer.
use crate::{DeviceApi, Never, Revoke};
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiResponseCapacity,
    ApiStream, CallOrigin, DeviceAdministration, DeviceId, DeviceRecord, OperationAccess,
    OperationClass, OperationEffect, OperationId, OperationSpec, RegisteredDevice, RequestEncoding,
    Result, RetainedBytes, json_handler,
};
use rsi_credentials_protocol::SecretValue;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime},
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
    changes: tokio::sync::watch::Sender<()>,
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
    connected: BTreeMap<DeviceId, ActiveBrowser>,
}

/// Optional, non-authoritative display facts from the authenticated browser transport.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct BrowserDescription {
    /// Recognized browser family.
    pub name: Option<&'static str>,
    /// Major version belonging to that family.
    pub major: Option<u16>,
    /// Recognized operating system family.
    pub platform: Option<&'static str>,
    /// Coarse device class.
    pub form_factor: Option<&'static str>,
}

#[derive(Clone, Copy, Serialize)]
struct Presence {
    #[serde(flatten)]
    description: BrowserDescription,
    since_ms: u128,
    secure: bool,
}

struct ActiveBrowser {
    tabs: usize,
    presence: Presence,
}

#[derive(Serialize)]
struct ListedDevice {
    #[serde(flatten)]
    record: DeviceRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    browser: Option<Presence>,
}

/// One upgraded socket. The listener and authenticated identity outlive this lease.
#[must_use]
#[derive(Debug)]
pub struct BrowserConnection<'a> {
    service: &'a BrowserPairing,
    id: &'a DeviceId,
}

impl Drop for BrowserConnection<'_> {
    fn drop(&mut self) {
        let mut state = self.service.state();
        let active = state.connected.get_mut(self.id).expect("live connection");
        active.tabs -= 1;
        if active.tabs == 0 {
            state.connected.remove(self.id);
            self.service.changed();
        }
    }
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
        self.service.changed();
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
    /// Records a guest browser for the lifetime of its authenticated mux.
    pub fn connect<'a>(
        &'a self,
        id: &'a DeviceId,
        description: BrowserDescription,
    ) -> BrowserConnection<'a> {
        let service = self.service.as_ref();
        let mut state = service.state();
        if let Some(active) = state.connected.get_mut(id) {
            active.tabs += 1;
        } else {
            let listener = &state.listeners[&self.id];
            let presence = Presence {
                description,
                since_ms: SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
                secure: listener.origin.starts_with("https://"),
            };
            state
                .connected
                .insert(id.clone(), ActiveBrowser { tabs: 1, presence });
            service.changed();
        }
        BrowserConnection { service, id }
    }

    /// Processes one anonymous exchange on this listener. No incoming authority is persisted.
    ///
    /// # Panics
    /// A live endpoint owns its listener entry. Removing it before endpoint drop
    /// would violate this invariant and panic at lookup.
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
        let phase = std::mem::discriminant(&offer.phase);
        let reply = offer.exchange(action, key)?;
        if phase != std::mem::discriminant(&offer.phase) {
            self.service.changed();
        }
        Ok(reply)
    }
}

#[derive(Serialize)]
struct Snapshot {
    listeners: Vec<Surface>,
    devices: Vec<ListedDevice>,
    #[serde(skip)]
    expires: Option<Instant>,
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
            changes: tokio::sync::watch::channel(()).0,
        })
    }

    fn changed(&self) {
        let _ = self.changes.send(());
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
        self.changed();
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

    fn snapshot(&self) -> Result<Snapshot> {
        let records = self.devices.list(Some(self.slot))?;
        let mut state = self.state();
        let devices = records
            .into_iter()
            .map(|record| ListedDevice {
                browser: state
                    .connected
                    .get(&record.id)
                    .map(|active| active.presence),
                record,
            })
            .collect();
        let now = Instant::now();
        let mut expires = None;
        let listeners = state
            .listeners
            .iter_mut()
            .map(|(&id, listener)| {
                listener.previous.retain(|delivery| delivery.expires > now);
                Surface {
                    id,
                    origin: listener.origin.clone(),
                    invitation: listener.invitation.as_mut().map(|offer| {
                        let view = offer.view(now);
                        if matches!(offer.phase, Phase::Waiting { .. } | Phase::Pending { .. }) {
                            expires = Some(
                                expires.map_or(offer.expires, |at: Instant| at.min(offer.expires)),
                            );
                        }
                        view
                    }),
                }
            })
            .collect();
        Ok(Snapshot {
            listeners,
            devices,
            expires,
        })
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
                    self.changed();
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
            .is_some_and(|owner| owner == request.id)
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
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let service = self.clone();
        json_handler(move |context, request| {
            let service = service.clone();
            let work = service
                .authorize(&context.origin)
                .map(|()| action(service.clone(), request));
            async move {
                let result = work?.await;
                service.changed();
                result?;
                Ok(Ok::<_, Never>(()))
            }
        })
    }

    pub(super) fn install(
        self: &Arc<Self>,
        registrar: &dyn ApiRegistrar,
        api: &mut DeviceApi,
    ) -> Result<()> {
        use OperationClass::{Control, Subscription};
        use OperationEffect::{Mutation, Read};
        let handlers = [
            (
                "observe",
                Subscription,
                Read,
                Arc::new(Observe(self.clone())) as Arc<dyn ApiHandler>,
            ),
            (
                "invite",
                Control,
                Mutation,
                self.handler(|service, request| async move { service.invite(request) }),
            ),
            (
                "decide",
                Control,
                Mutation,
                self.handler(|service, request| async move { service.decide(request).await }),
            ),
            (
                "revoke",
                Control,
                Mutation,
                self.handler(|service, request| async move { service.revoke(request).await }),
            ),
        ];
        for (name, class, effect, handler) in handlers {
            api.0.push(registrar.register(
                OperationSpec {
                    protocol: rsi_api_protocol::wire_contract!(),
                    id: OperationId::new("browser-pairing", name, 1)?,
                    access: OperationAccess::Credential,
                    class,
                    effect,
                    encoding: RequestEncoding::Json,
                    maximum_request_bytes: 1024,
                    maximum_response_bytes: if class == Subscription {
                        128 * 1024
                    } else {
                        16
                    },
                },
                handler,
            )?);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Observe(Arc<BrowserPairing>);

#[async_trait::async_trait]
impl ApiHandler for Observe {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        self.0.authorize(&context.origin)?;
        serde_json::from_slice::<()>(input.as_bytes())
            .map_err(|_| ApiError::Invalid("expected null for pairing observation".into()))?;
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Backend("expected pairing subscription".into()));
        };
        let service = self.0.clone();
        let mut updates = service.changes.subscribe();
        Ok(ApiOutput::Stream(ApiStream::new(
            async_stream::try_stream! {
                loop {
                    updates.borrow_and_update();
                    let snapshot = service.snapshot()?;
                    let expires = snapshot.expires;
                    let json = budget.encode(&snapshot, maximum)?;
                    drop(snapshot);
                    yield ApiMessage { json, binary: None };
                    if let Some(at) = expires {
                        let _ = tokio::time::timeout_at(at.into(), updates.changed()).await;
                    } else {
                        let _ = updates.changed().await;
                    }
                }
            },
        )))
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
