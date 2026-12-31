//! Durable Local-owned configuration grants and Settings mutation admission.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi_api_protocol::{
    ApiError, CallOrigin, DeviceAdministration, DeviceAdministrationContract, DeviceId, Result,
};
use rsi_configuration_api::GrantSnapshot;
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, LocalContract, LocalService, MetaError, PluginFactory,
    PreparedActivation,
};
use rsi_settings_api::{
    SettingsMutation, SettingsMutationLease, SettingsMutationPolicy, SettingsMutationPolicyContract,
};
use rsi_settings_protocol::{SettingsAccess, SettingsAccessContract};
use rsi_storage_domain::storage_error;
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use tokio_util::task::{TaskTracker, task_tracker::TaskTrackerToken};

mod credentials;
mod endpoint;
mod plugins;
pub use credentials::ProviderCredentialWrite;
pub use plugins::register_plugin_status;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Document {
    revision: u64,
    #[serde(deserialize_with = "deserialize_grants")]
    devices: BTreeSet<DeviceId>,
}
impl Document {
    fn snapshot(&self) -> GrantSnapshot {
        GrantSnapshot {
            revision: self.revision.to_string(),
            devices: self.devices.iter().cloned().collect(),
        }
    }
}

const STORAGE_VERSION: u32 = 2;
fn deserialize_grants<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeSet<DeviceId>, D::Error> {
    let devices = BTreeSet::<DeviceId>::deserialize(deserializer)?;
    if devices.len() > 64 {
        return Err(serde::de::Error::custom(
            "configuration grant count exceeds 64",
        ));
    }
    Ok(devices)
}
#[derive(Debug, Default)]
struct Gate {
    operations: TaskTracker,
    observers: std::sync::OnceLock<CancellationToken>,
}
impl Gate {
    // Closing and acquiring operation tokens both run under the admission lock.
    fn close(&self) -> TaskTracker {
        self.operations.close();
        if let Some(observers) = self.observers.get() {
            observers.cancel();
        }
        self.operations.clone()
    }
}
#[derive(Debug)]
struct Admission {
    closed: bool,
    local: Gate,
    devices: BTreeMap<DeviceId, Gate>,
    provider_writes: BTreeSet<rsi_credentials_protocol::CredentialRef>,
}

impl Admission {
    fn active(&self, origin: &CallOrigin) -> Option<&Gate> {
        let gate = match origin {
            CallOrigin::Local => &self.local,
            CallOrigin::Device(device) if !device.revoked.is_cancelled() => {
                self.devices.get(&device.id)?
            }
            CallOrigin::Device(_) | CallOrigin::Ingress(_) => return None,
        };
        (!gate.operations.is_closed()).then_some(gate)
    }
}

/// Authority retained until an admitted configuration operation has completed.
#[derive(Debug)]
pub struct ConfigurationLease {
    _token: TaskTrackerToken,
    _capacity: OwnedSemaphorePermit,
}

/// Ordinary Host-owned configuration authority; it cannot resolve credentials.
#[derive(Debug)]
pub struct ConfigurationAccess {
    domain: Domain,
    administration: Arc<dyn DeviceAdministration>,
    browser_slot: &'static str,
    settings: Arc<dyn SettingsAccess>,
    admission: Mutex<Admission>,
    slots: Arc<Semaphore>,
    writer: Arc<Semaphore>,
    tasks: TaskTracker,
    execution: Execution,
}
impl ConfigurationAccess {
    fn open(
        browser_slot: &'static str,
        execution: Execution,
        domain: Domain,
        administration: Arc<dyn DeviceAdministration>,
        settings: Arc<dyn SettingsAccess>,
    ) -> Result<Arc<Self>> {
        let owner = Arc::new(Self {
            browser_slot,
            domain,
            administration,
            settings,
            admission: Mutex::new(Admission {
                closed: false,
                local: Gate::default(),
                devices: BTreeMap::new(),
                provider_writes: BTreeSet::new(),
            }),
            slots: Arc::new(Semaphore::new(8)),
            writer: Arc::new(Semaphore::new(1)),
            tasks: TaskTracker::new(),
            execution,
        });
        let document = owner.document()?;
        owner
            .admission
            .lock()
            .expect("configuration admission poisoned")
            .devices = document
            .devices
            .iter()
            .cloned()
            .map(|id| (id, Gate::default()))
            .collect();
        Ok(owner)
    }

    /// Checks owner identity in addition to a configuration grant.
    pub fn require_owner(&self, origin: &CallOrigin) -> Result<()> {
        if self
            .administration
            .owns_managed_slot(self.browser_slot, origin)?
        {
            Ok(())
        } else {
            Err(ApiError::Unauthorized)
        }
    }

    fn with_grant<T>(
        &self,
        origin: &CallOrigin,
        use_gate: impl FnOnce(&Gate) -> Result<T>,
    ) -> Result<T> {
        let admission = self
            .admission
            .lock()
            .expect("configuration admission poisoned");
        if admission.closed {
            return Err(ApiError::ShuttingDown);
        }
        self.domain.ensure_available().map_err(storage_error)?;
        use_gate(admission.active(origin).ok_or(ApiError::Unauthorized)?)
    }

    /// Observes this grant until it closes, without consuming a mutation slot.
    /// The caller also observes its device's own revocation token.
    ///
    /// # Panics
    /// Panics if admission state was poisoned.
    pub fn until_revoked(&self, origin: &CallOrigin) -> Result<CancellationToken> {
        self.with_grant(origin, |gate| {
            Ok(gate
                .observers
                .get_or_init(CancellationToken::new)
                .child_token())
        })
    }

    /// Admits one bounded mutation using trusted connection identity.
    ///
    /// # Panics
    /// Panics if an earlier owner panic poisoned admission state.
    pub fn admit(&self, origin: &CallOrigin) -> Result<ConfigurationLease> {
        self.with_grant(origin, |gate| {
            let permit = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| ApiError::Capacity)?;
            Ok(ConfigurationLease {
                _token: gate.operations.token(),
                _capacity: permit,
            })
        })
    }

    /// Retains actual configuration admission through owned asynchronous completion.
    /// Losing the reply does not release the grant or operation capacity early.
    pub fn retained<T: Send + 'static>(
        self: &Arc<Self>,
        origin: &CallOrigin,
        future: impl std::future::Future<Output = Result<T>> + Send + 'static,
    ) -> Result<BoxFuture<'static, Result<T>>> {
        let lease = self.admit(origin)?;
        let task = self.execution.spawn(self.tasks.track_future(async move {
            let _lease = lease;
            future.await
        }));
        Ok(Box::pin(async move {
            task.await.map_err(|_| ApiError::OutcomeUnknown)?
        }))
    }

    /// Reports effective current-generation authority without granting it.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub fn allowed(&self, origin: &CallOrigin) -> Result<bool> {
        let admission = self
            .admission
            .lock()
            .expect("configuration admission poisoned");
        if admission.closed {
            return Ok(false);
        }
        self.domain.ensure_available().map_err(storage_error)?;
        Ok(admission.active(origin).is_some())
    }

    /// Reads the durable grant state; callers reconcile this after an uncertain write.
    pub fn snapshot(&self) -> Result<GrantSnapshot> {
        Ok(self.document()?.snapshot())
    }
    fn document(&self) -> Result<Arc<Document>> {
        Ok(self
            .domain
            .global::<Document>()
            .map_err(storage_error)?
            .get()
            .map_err(storage_error)?
            .unwrap_or_default())
    }

    /// Observed revision for a Local launch that has yet to select its device.
    pub fn grant_revision(&self) -> Result<u64> {
        Ok(self.document()?.revision)
    }

    /// Ensures the selected Local principal has effective configuration access.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub async fn ensure_local_grant(
        self: &Arc<Self>,
        device: DeviceId,
        expected: u64,
    ) -> Result<()> {
        let change = {
            let (admission, permit) = self.grant_writer()?;
            if admission
                .devices
                .get(&device)
                .is_some_and(|gate| !gate.operations.is_closed())
            {
                drop(admission);
                return self.check_change(&device, expected, true).map(|_| ());
            }
            self.start_change(permit, device, expected, true)
        };
        change.await.map(|_| ())
    }

    /// Starts one Local-only expected-revision grant change before returning its waiter.
    /// Dropping the waiter leaves the exact admitted operation owned by this plugin.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub fn set_grant(
        self: &Arc<Self>,
        origin: &CallOrigin,
        device: DeviceId,
        expected: &str,
        granted: bool,
    ) -> Result<BoxFuture<'static, Result<GrantSnapshot>>> {
        if !matches!(origin, CallOrigin::Local) {
            return Err(ApiError::Unauthorized);
        }
        let revision = expected
            .parse::<u64>()
            .ok()
            .filter(|revision| revision.to_string() == expected)
            .ok_or_else(|| ApiError::Invalid("invalid configuration revision".into()))?;
        let (_admission, permit) = self.grant_writer()?;
        let change = self.start_change(permit, device, revision, granted);
        Ok(Box::pin(async move { Ok(change.await?.snapshot()) }))
    }

    fn grant_writer(&self) -> Result<(std::sync::MutexGuard<'_, Admission>, OwnedSemaphorePermit)> {
        let admission = self
            .admission
            .lock()
            .expect("configuration admission poisoned");
        if admission.closed {
            return Err(ApiError::ShuttingDown);
        }
        self.domain.ensure_available().map_err(storage_error)?;
        let permit = self
            .writer
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        Ok((admission, permit))
    }

    fn start_change(
        self: &Arc<Self>,
        permit: OwnedSemaphorePermit,
        device: DeviceId,
        expected: u64,
        granted: bool,
    ) -> impl Future<Output = Result<Arc<Document>>> + use<> {
        let owner = self.clone();
        let task = self.execution.spawn(self.tasks.track_future(async move {
            let _permit = permit;
            owner.change_grant(device, expected, granted).await
        }));
        async move { task.await.map_err(|_| ApiError::OutcomeUnknown)? }
    }

    fn check_change(
        &self,
        device: &DeviceId,
        expected: u64,
        granted: bool,
    ) -> Result<Arc<Document>> {
        let current = self.document()?;
        if current.revision != expected {
            return Err(ApiError::Invalid(
                "configuration revision conflict; refresh grants".into(),
            ));
        }
        if granted && !self.administration.contains(device)? {
            return Err(ApiError::Invalid(
                "configuration grants require a registered device".into(),
            ));
        }
        if granted && current.devices.len() == 64 && !current.devices.contains(device) {
            return Err(ApiError::Capacity);
        }
        Ok(current)
    }

    async fn change_grant(
        &self,
        device: DeviceId,
        expected: u64,
        granted: bool,
    ) -> Result<Arc<Document>> {
        let current = self.check_change(&device, expected, granted)?;
        let mut document = current.as_ref().clone();
        if granted {
            document.devices.insert(device.clone());
        } else {
            let gate = self
                .admission
                .lock()
                .expect("configuration admission poisoned")
                .devices
                .get(&device)
                .map(Gate::close);
            if let Some(draining) = gate {
                draining.wait().await;
            }
            document.devices.remove(&device);
        }
        document.revision = document
            .revision
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("configuration revision exhausted".into()))?;
        let document = self
            .domain
            .global::<Document>()
            .map_err(storage_error)?
            .set(document)
            .await
            .map_err(storage_error)?;
        let mut admission = self
            .admission
            .lock()
            .expect("configuration admission poisoned");
        if granted && !admission.closed {
            // A failed revocation may have left the prior generation closed. Explicit
            // grant publication is the only operation that may replace that gate.
            admission
                .devices
                .entry(device)
                .and_modify(|gate| {
                    if gate.operations.is_closed() {
                        *gate = Gate::default();
                    }
                })
                .or_default();
        } else {
            admission.devices.remove(&device);
        }
        Ok(document)
    }
    async fn close(&self) {
        let gates = {
            let mut admission = self
                .admission
                .lock()
                .expect("configuration admission poisoned");
            admission.closed = true;
            self.writer.close();
            self.slots.close();
            self.tasks.close();
            std::iter::once(admission.local.close())
                .chain(admission.devices.values().map(Gate::close))
                .collect::<Vec<_>>()
        };
        futures_util::future::join_all(gates.iter().map(TaskTracker::wait)).await;
        self.tasks.wait().await;
        self.domain.close().await;
    }
}
#[async_trait]
impl SettingsMutationPolicy for ConfigurationAccess {
    async fn admit(
        &self,
        origin: &CallOrigin,
        namespace: &str,
        mutation: SettingsMutation<'_>,
    ) -> Result<Box<dyn SettingsMutationLease>> {
        let lease = self.admit(origin)?;
        if matches!(origin, CallOrigin::Device(_)) {
            match namespace {
                "rsi.agent"
                | "rsi.client"
                | "rsi.retrieval"
                | "rsi.agent-loop"
                | "rsi.shell"
                | "rsi.auxiliary-models" => {}
                "rsi.history" | "rsi.auto-review" | "rsi.subagent" => self.require_owner(origin)?,
                "rsi.agent-presets" => match mutation {
                    SettingsMutation::SetFields {
                        parent: None,
                        fields,
                    } if fields.keys().all(|key| key == "default") => {}
                    SettingsMutation::Replace(value) => {
                        let fields = value.as_object().ok_or(ApiError::Unauthorized)?;
                        if fields.keys().any(|key| {
                            key != "default" && key != "roots" && key != "legacy_enabled"
                        }) {
                            return Err(ApiError::Unauthorized);
                        }
                        let current = self
                            .settings
                            .read(namespace)
                            .await
                            .map_err(|_| ApiError::Unavailable)?;
                        if fields.get("roots") != current.value.get("roots")
                            || fields
                                .get("legacy_enabled")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false)
                                != current
                                    .value
                                    .get("legacy_enabled")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false)
                        {
                            return Err(ApiError::Unauthorized);
                        }
                    }
                    _ => return Err(ApiError::Unauthorized),
                },
                _ => return Err(ApiError::Unauthorized),
            }
        }
        Ok(Box::new(lease))
    }
}

/// Nominal Local configuration authority shared by configuration endpoint owners.
#[derive(Debug)]
pub struct ConfigurationAccessContract;
impl LocalContract for ConfigurationAccessContract {
    const KEY: &'static str = "rsi.configuration.access";
    type Service = ConfigurationAccess;
}

/// Ordinary grant owner using one explicitly selected Storage backend.
#[derive(Clone, Debug)]
pub struct ConfigurationAccessFactory {
    /// Local browser slot assigned by the product.
    pub browser_slot: &'static str,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    backend: String,
}
#[async_trait]
impl PluginFactory for ConfigurationAccessFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let input: Config = Config::deserialize(config)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        if input.backend.is_empty() || input.backend.len() > 256 {
            return Err(MetaError::InvalidInput("invalid grant backend".into()));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<DomainFacilityContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsStatusContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsAdminContract>()
            .requiring_local::<DeviceAdministrationContract>()
            .requiring_local::<SettingsAccessContract>()
            .requiring_local::<rsi_api_protocol::ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let input: Config = serde::Deserialize::deserialize(plan.config().as_ref())
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                DomainSpec {
                    id: "rsi.configuration.grants".into(),
                    backend: input.backend,
                    version: STORAGE_VERSION,
                    maximum_records: 1,
                    maximum_bytes: 64 * 1024,
                    ..DomainSpec::default()
                },
                Schema::default()
                    .global::<Document>()
                    .map_err(|e| MetaError::Activation(e.to_string()))?,
            )
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let owner = ConfigurationAccess::open(
            self.browser_slot,
            plan.context().runtime().execution().clone(),
            domain,
            plan.local::<DeviceAdministrationContract>()?,
            plan.local::<SettingsAccessContract>()?,
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        let mut registrations = endpoint::register(
            plan.local::<rsi_api_protocol::ApiRegistrarContract>()?
                .as_ref(),
            owner.clone(),
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        registrations.extend(
            credentials::register(
                plan.local::<rsi_api_protocol::ApiRegistrarContract>()?
                    .as_ref(),
                owner.clone(),
                plan.local::<rsi_credentials_protocol::CredentialsStatusContract>()?,
                plan.local::<rsi_credentials_protocol::CredentialsAdminContract>()?,
            )
            .map_err(|error| MetaError::Activation(error.to_string()))?,
        );
        plan.provide_locals([
            LocalService::new::<ConfigurationAccessContract>(owner.clone()),
            LocalService::new::<SettingsMutationPolicyContract>(owner.clone()),
        ])?;
        plan.defer(
            "drain configuration authority",
            Box::new(move || {
                Box::pin(async move {
                    // Configuration leases may belong to other endpoint generations.
                    let closing = owner.close();
                    let endpoints = futures_util::future::join_all(
                        registrations
                            .into_iter()
                            .map(rsi_api_protocol::ApiRegistration::close),
                    );
                    futures_util::join!(closing, endpoints);
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence,
    Document,
    STORAGE_VERSION,
    format!("tests/fixtures/persistence/global-v{STORAGE_VERSION}.json"),
    vec![
        Document::default(),
        Document {
            revision: 9,
            devices: [DeviceId::from_bytes([2; 16]), DeviceId::from_bytes([3; 16])].into(),
        },
    ]
);
