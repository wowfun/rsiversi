//! Typed, bounded configuration-grant operations for native and browser clients.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use rsi_api_protocol::{
    ApiClient, ApiError, DeviceId, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, call_json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::sync::Arc;
/// Discovery and revision-checked authoring through the Host’s current Agent catalog.
pub mod agent_presets;
/// Read-only official enhancements catalog aggregating Host, package, profile, and runtime authority.
pub mod enhancements;
/// Reviewed Host Profile leaf management, separate from Settings grants.
pub mod leaf;
pub mod market;
/// Exact target/server MCP stdio configuration, separate from HTTP configuration.
pub mod mcp_ssh;
mod retrieval;
/// Candidate and Local-trusted SSH target management.
pub mod ssh;
pub use retrieval::*;

/// Closed grant operation identities and their exact admission policy.
#[derive(Clone, Copy, Debug)]
pub enum ConfigurationOperation {
    /// Current caller's effective authority.
    Status,
    /// Local durable grant snapshot.
    Grants,
    /// Local expected-revision grant or revocation.
    SetGrant,
    /// Flat, redacted plugin status; its handler also requires a configuration grant.
    Plugins,
}
impl ConfigurationOperation {
    /// Returns the exact negotiated wire contract.
    ///
    /// # Panics
    /// Panics if the static operation identities are invalid.
    pub fn spec(self) -> OperationSpec {
        let (name, access, effect) = match self {
            Self::Status => ("status", OperationAccess::Credential, OperationEffect::Read),
            Self::Plugins => (
                "plugins",
                OperationAccess::Credential,
                OperationEffect::Read,
            ),
            Self::Grants => ("grants", OperationAccess::Local, OperationEffect::Read),
            Self::SetGrant => (
                "set-grant",
                OperationAccess::Local,
                OperationEffect::Mutation,
            ),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "configuration",
                name,
                if matches!(self, Self::Plugins) { 3 } else { 1 },
            )
            .expect("static operation"),
            access,
            class: OperationClass::Data,
            effect,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 1024,
            maximum_response_bytes: 64 * 1024,
        }
    }
}
/// Redacted Local snapshot for exact grant reconciliation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantSnapshot {
    /// Canonical decimal revision of the durable grant document.
    pub revision: String,
    /// Durably granted registered `DeviceId` values in stable order.
    pub devices: Vec<DeviceId>,
}
impl GrantSnapshot {
    /// Validates externally decoded bounds and exact order before exposing a snapshot.
    pub fn validate(&self) -> Result<()> {
        revision(&self.revision)?;
        if self.devices.len() > 64 || self.devices.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(ApiError::Invalid(
                "invalid configuration grant roster".into(),
            ));
        }
        Ok(())
    }
}
fn revision(text: &str) -> Result<u64> {
    rsi_api_protocol::parse_decimal_u64(text)
        .ok_or_else(|| ApiError::Invalid("invalid configuration revision".into()))
}
#[derive(Serialize, Deserialize)]
enum Never {}
#[derive(Serialize)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    allowed: bool,
}
#[derive(Serialize)]
struct Change<'a> {
    device: &'a DeviceId,
    expected_revision: &'a str,
    granted: bool,
}

/// Exact negotiated configuration operations, without secret resolution authority.
#[derive(Clone, Debug)]
pub struct ConfigurationClient {
    api: Arc<dyn ApiClient>,
}
impl ConfigurationClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: ConfigurationOperation,
        request: &I,
    ) -> Result<O> {
        let spec = operation.spec();

        match call_json::<_, _, Never>(self.api.as_ref(), &spec, request).await? {
            Ok(value) => Ok(value),
            Err(never) => match never {},
        }
    }
    /// Reads this connection's effective grant without exposing other devices.
    pub async fn allowed(&self) -> Result<bool> {
        self.call::<_, Status>(ConfigurationOperation::Status, &Empty {})
            .await
            .map(|status| status.allowed)
    }
    /// Reads and validates the Host's read-only official enhancements catalog.
    pub async fn enhancements_catalog(&self) -> Result<enhancements::EnhancementCatalog> {
        let spec = enhancements::Operation::Catalog.spec();
        let catalog: enhancements::EnhancementCatalog =
            match call_json::<_, _, Never>(self.api.as_ref(), &spec, &Empty {}).await? {
                Ok(value) => value,
                Err(never) => match never {},
            };
        catalog.validate(&self.api.description().host_epoch)?;
        Ok(catalog)
    }
    /// Reads and validates the durable Local grant document.
    pub async fn grants(&self) -> Result<GrantSnapshot> {
        let snapshot: GrantSnapshot = self.call(ConfigurationOperation::Grants, &Empty {}).await?;
        snapshot.validate()?;
        Ok(snapshot)
    }
    /// Changes a Local grant once against an exact observed revision.
    pub async fn set_grant(
        &self,
        device: &DeviceId,
        expected_revision: &str,
        granted: bool,
    ) -> Result<GrantSnapshot> {
        let expected = revision(expected_revision)?
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("configuration revision exhausted".into()))?;
        let snapshot: GrantSnapshot = self
            .call(
                ConfigurationOperation::SetGrant,
                &Change {
                    device,
                    expected_revision,
                    granted,
                },
            )
            .await?;
        if snapshot.validate().is_err()
            || snapshot.revision != expected.to_string()
            || snapshot.devices.contains(device) != granted
        {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(snapshot)
    }
}

mod discovery;
mod plugins;
pub use plugins::{
    PluginAvailability, PluginDiagnostic, PluginHealth, PluginLifecycle, PluginObservation,
    PluginOrigin, PluginPresetSource, PluginStatusContext, PluginStatusPage, PluginStatusRequest,
    PluginStatusRow, PluginStatusSource, PluginStatusTarget, PluginUpdateAttempt,
    PluginUpdateFailure, PluginUpdateOrigin, PluginUpdateOutcome, PluginWatcher,
};
mod providers;
pub use discovery::{DiscoveryInput, DiscoveryRequest, DiscoverySnapshot};
pub use providers::{
    MAXIMUM_PROVIDER_DEPLOYMENTS, ManagedProvider, ManagedProvidersClient, ProviderKeyOutcome,
    ProviderKind, ProviderRemoval, ProvidersOperation, ProvidersSnapshot,
};
mod credentials;
pub use credentials::{
    CredentialOperation, CredentialReceipt, ProviderCredentialSet, ProviderCredentialsClient,
};

mod mcp;
pub use mcp::*;

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
