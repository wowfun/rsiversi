use crate::{ApiError, DeviceId, EndpointId, HostEpoch, Result};
use async_trait::async_trait;
use rsi_credentials_protocol::SecretValue;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::fmt;
use tokio_util::sync::CancellationToken;

/// Non-secret device information available to the local operator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DeviceRecord {
    /// Exact registered device identity.
    pub id: DeviceId,
    /// Operator-selected display name, at most 128 UTF-8 bytes without control characters.
    pub label: String,
}
impl DeviceRecord {
    /// Validates an external or durable label at the registration boundary.
    pub fn validate_label(label: &str) -> Result<()> {
        if label.trim().is_empty()
            || label.len() > 128
            || label.chars().any(char::is_control)
        {
            return Err(ApiError::Invalid(
                "device label must be 1..=128 bytes without control characters".into(),
            ));
        }
        Ok(())
    }
}

/// One freshly generated bearer credential, returned only to its registering operator.
#[derive(Debug)]
pub struct RegisteredDevice {
    /// Safe display and revocation identity.
    pub record: DeviceRecord,
    /// Zeroizing credential; never serialized or included in formatting output.
    pub token: SecretValue,
}

/// Revocable device-authenticated actor. A browser transport can bind the
/// verified credential to the deployment's shared owner for domain operations.
#[derive(Clone, Debug)]
pub struct AuthenticatedDevice {
    /// Identity used for domain operations and draft ownership.
    pub id: DeviceId,
    /// Cancels read/stream access after revocation or authentication-provider retirement.
    pub revoked: CancellationToken,
    credential: Option<DeviceId>,
}

impl AuthenticatedDevice {
    /// A freshly authenticated caller has one identity for ownership and grants.
    #[must_use]
    pub const fn new(id: DeviceId, revoked: CancellationToken) -> Self {
        Self {
            id,
            revoked,
            credential: None,
        }
    }

    /// Share browser data without changing the credential that grants access.
    pub fn bind_browser_owner(&mut self, owner: DeviceId) {
        if self.id != owner {
            let previous = std::mem::replace(&mut self.id, owner);
            self.credential.get_or_insert(previous);
        }
    }

    /// Verified identity for per-device admission and credential-specific permissions.
    #[must_use]
    pub fn credential_id(&self) -> &DeviceId {
        self.credential.as_ref().unwrap_or(&self.id)
    }

    /// Transfer the verified identity to an operation retaining only this principal.
    #[must_use]
    pub fn into_credential_id(self) -> DeviceId {
        self.credential.unwrap_or(self.id)
    }
}

/// Revocable non-owner ingress principal bound to an operator-admitted public route generation.
#[derive(Clone, Debug)]
pub struct IngressPrincipal {
    /// Owning plugin host identifier.
    pub host_id: String,
    /// Operator-admitted ingress identifier.
    pub ingress_id: String,
    /// Monotonic route table generation at admission time.
    pub route_generation: u64,
    /// Cancels immediately when the admitted route changes/removes or the host generation retires.
    pub revoked: CancellationToken,
}

impl IngressPrincipal {
    /// Canonical provenance label surfaced to Kernel and UI (`ingress:<host_id>:<ingress_id>:<gen>`).
    #[must_use]
    pub fn provenance_label(&self) -> String {
        format!(
            "ingress:{}:{}:{}",
            self.host_id, self.ingress_id, self.route_generation
        )
    }
}

/// Read-only device authentication, independent of credential administration.
pub trait DeviceAuthentication: fmt::Debug + Send + Sync + 'static {
    /// Verifies one bounded token and returns its revocable authenticated identity.
    fn authenticate(&self, token: &SecretValue) -> Result<AuthenticatedDevice>;
}

/// Local operator authority; it is not implicitly exported as a remote domain API.
#[async_trait]
pub trait DeviceAdministration: fmt::Debug + Send + Sync + 'static {
    /// Whether the caller is Local or holds the exact current managed slot.
    fn owns_managed_slot(&self, slot: &str, origin: &crate::CallOrigin) -> Result<bool> {
        match origin {
            crate::CallOrigin::Local => Ok(true),
            crate::CallOrigin::Device(device) if device.revoked.is_cancelled() => {
                Err(ApiError::Unauthorized)
            }
            crate::CallOrigin::Device(device) => Ok(self
                .managed_device(slot)?
                .is_some_and(|owner| &owner == device.credential_id())),
            crate::CallOrigin::Ingress(ingress) if ingress.revoked.is_cancelled() => {
                Err(ApiError::Unauthorized)
            }
            crate::CallOrigin::Ingress(_) => Ok(false),
        }
    }
    /// Durably registers a device and returns its new secret once.
    async fn register(&self, label: &str) -> Result<RegisteredDevice>;
    /// Rotates a Local-owned managed slot, preserving its device identity.
    /// Implementations without managed slots return Unavailable.
    async fn rotate_managed(&self, _slot: &str, _label: &str) -> Result<RegisteredDevice> {
        Err(ApiError::Unavailable)
    }
    /// Reads only the ID reserved by a Local-owned slot, including after credential retirement.
    fn managed_device(&self, _slot: &str) -> Result<Option<DeviceId>> {
        Err(ApiError::Unavailable)
    }
    /// Rotates only if this slot still names the expected device (None requires absence).
    async fn rotate_managed_if(
        &self,
        _slot: &str,
        _label: &str,
        _expected: Option<&DeviceId>,
    ) -> Result<RegisteredDevice> {
        Err(ApiError::Unavailable)
    }
    /// Retires only this exact issued credential; a later rotation must survive.
    /// Managed slots retain their `DeviceId` for the next rotation; unmanaged records are deleted.
    /// Implementations without conditional revocation return Unavailable.
    async fn revoke_credential(&self, _device: &RegisteredDevice) -> Result<bool> {
        Err(ApiError::Unavailable)
    }
    /// Revokes a registered device after durable publication; repeated revocation is false.
    async fn revoke(&self, id: &DeviceId) -> Result<bool>;
    /// Checks registration independently of whether the device has a live credential.
    fn contains(&self, id: &DeviceId) -> Result<bool>;
    /// Returns public records in registration order, optionally excluding one managed slot.
    fn list(&self, omit_slot: Option<&str>) -> Result<Vec<DeviceRecord>>;
}

/// Stable endpoint identity supplied by the deployment owner under its exclusive lease.
#[derive(Debug)]
pub struct EndpointIdentityContract;
impl LocalContract for EndpointIdentityContract {
    const KEY: &'static str = "rsi.api.endpoint.identity";
    type Service = EndpointId;
}

/// Running generation identity supplied by the same exclusive deployment owner.
#[derive(Debug)]
pub struct HostGenerationContract;
impl LocalContract for HostGenerationContract {
    const KEY: &'static str = "rsi.api.host.generation";
    type Service = HostEpoch;
}

/// Nominal Local contract for authentication without administrative authority.
#[derive(Debug)]
pub struct DeviceAuthenticationContract;
impl LocalContract for DeviceAuthenticationContract {
    const KEY: &'static str = "rsi.api.device.authentication";
    type Service = dyn DeviceAuthentication;
}
/// Nominal Local contract for local operator administration.
#[derive(Debug)]
pub struct DeviceAdministrationContract;
impl LocalContract for DeviceAdministrationContract {
    const KEY: &'static str = "rsi.api.device.administration";
    type Service = dyn DeviceAdministration;
}
