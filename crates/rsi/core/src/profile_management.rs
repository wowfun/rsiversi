//! Product-owned reviewed source changes; Settings grants do not authorize them.
mod api;
mod enhancements;
mod grants;
mod source;
mod tools;
pub(crate) use tools::Factory as ToolsFactory;

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi_api_protocol::{ApiError, CallOrigin, HostEpoch};
use rsi_configuration_access::{ConfigurationAccess, ConfigurationAccessContract};
use rsi_configuration_api::leaf::{self as wire, Failure, Grant, Principal, Reply};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, LocalContract, MetaError, PluginFactory,
    PreparedActivation,
};
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::Semaphore;
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

pub(crate) const STORAGE_REQUIREMENT: &str = "Profile grant storage version 4 is required; older rsi.profile-leaves stores require an explicit reset or fresh state";
pub(crate) const STORAGE_UNAVAILABLE: &str =
    "Profile grant storage could not be opened; inspect storage availability and integrity";

pub(crate) fn register(
    builder: &mut crate::StandardAddonBuilder,
    composition: crate::StandardComposition,
    catalog: crate::ProfileCatalog,
    local_api: Option<String>,
) -> rsi_host::Result<()> {
    builder.register_local_contract::<Contract>()?;
    builder.register_linked(
        "rsi.profile-leaves",
        env!("CARGO_PKG_VERSION"),
        rsi_meta::UpdateMode::RestartRequired,
        Arc::new(Factory {
            source: Arc::new(source::Source {
                composition,
                catalog,
                local_api,
            }),
        }),
    )?;
    builder.register_fragment(rsi_host::ProfileFragment::new(
        "rsi.standard.profile-leaves",
        [rsi_host::ProfileEntry::new(
            "rsi.profile-leaves",
            "rsi.profile-leaves",
            ConfigValue::Null,
        )],
    ))?;
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Contract;
impl LocalContract for Contract {
    const KEY: &'static str = "rsi.profile-leaves";
    type Service = Manager;
}
#[derive(Debug)]
struct Factory {
    source: Arc<source::Source>,
}
#[async_trait]
impl PluginFactory for Factory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Profile leaf owner requires null configuration".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<DomainFacilityContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<rsi_api_protocol::DeviceAdministrationContract>()
            .requiring_local::<rsi_api_protocol::ConnectionDescriptionContract>()
            .requiring_local::<rsi_api_protocol::ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                DomainSpec {
                    id: "rsi.profile-leaves".into(),
                    backend: "base".into(),
                    version: STORAGE_VERSION,
                    maximum_records: 1,
                    maximum_bytes: 256 * 1024,
                    ..DomainSpec::default()
                },
                Schema::default()
                    .global::<GrantDocument>()
                    .map_err(|_| activation())?,
            )
            .await
            .map_err(|error| {
                MetaError::Activation(
                    match error {
                        rsi_storage_domain::StorageError::DomainVersionMismatch { .. } => {
                            STORAGE_REQUIREMENT
                        }
                        _ => STORAGE_UNAVAILABLE,
                    }
                    .into(),
                )
            })?;
        let document = domain
            .global::<GrantDocument>()
            .and_then(|global| global.get())
            .map_err(|_| activation())?
            .unwrap_or_else(|| {
                Arc::new(GrantDocument(wire::Grants {
                    revision: "0".into(),
                    scopes: vec![],
                }))
            });
        let gates = document
            .0
            .scopes
            .iter()
            .cloned()
            .map(|scope| (scope, Gate::open()))
            .collect();
        let owner = Arc::new(Manager {
            source: self.source.clone(),
            context: plan.context().clone(),
            configuration: plan.local::<ConfigurationAccessContract>()?,
            administration: plan.local::<rsi_api_protocol::DeviceAdministrationContract>()?,
            epoch: plan
                .local::<rsi_api_protocol::ConnectionDescriptionContract>()?
                .host_epoch
                .clone(),
            domain,
            state: Mutex::new(State {
                closed: false,
                visibility_revision: 0,
                document,
                gates,
            }),
            slots: std::array::from_fn(|_| Arc::new(Semaphore::new(2))),
            read_slots: std::array::from_fn(|_| Arc::new(Semaphore::new(2))),
            writer: Arc::new(Semaphore::new(1)),
            grant_changes: Arc::new(Semaphore::new(4)),
            tasks: TaskTracker::new(),
        });
        let registrations = api::register(
            plan.local::<rsi_api_protocol::ApiRegistrarContract>()?
                .as_ref(),
            owner.clone(),
        )
        .map_err(|_| activation())?;
        let supply = plan.context().provide_local::<Contract>(owner.clone())?;
        plan.defer(
            "drain Profile leaf management",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    owner.close().await;
                    for registration in registrations {
                        registration.close().await;
                    }
                    Ok(())
                })
            }),
        )
    }
}
fn activation() -> MetaError {
    MetaError::Activation("Profile leaf management unavailable".into())
}

struct Gate {
    open: bool,
    tasks: TaskTracker,
}
impl Gate {
    fn open() -> Self {
        Self {
            open: true,
            tasks: TaskTracker::new(),
        }
    }
    fn reopen(&mut self) {
        // Preserve already admitted work for the next revocation drain.
        self.open = true;
        self.tasks.reopen();
    }
    fn close(&mut self) -> TaskTracker {
        self.open = false;
        self.tasks.close();
        self.tasks.clone()
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct GrantDocument(#[serde(deserialize_with = "deserialize_grants")] wire::Grants);
fn deserialize_grants<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<wire::Grants, D::Error> {
    let grants = <wire::Grants as serde::Deserialize>::deserialize(deserializer)?;
    grants.validate().map_err(serde::de::Error::custom)?;
    Ok(grants)
}
struct State {
    visibility_revision: u64,
    closed: bool,
    document: Arc<GrantDocument>,
    gates: BTreeMap<Grant, Gate>,
}
pub(crate) struct Manager {
    source: Arc<source::Source>,
    context: Context,
    configuration: Arc<ConfigurationAccess>,
    administration: Arc<dyn rsi_api_protocol::DeviceAdministration>,
    epoch: HostEpoch,
    domain: Domain,
    state: Mutex<State>,
    slots: [Arc<Semaphore>; 3],
    read_slots: [Arc<Semaphore>; 3],
    writer: Arc<Semaphore>,
    grant_changes: Arc<Semaphore>,
    tasks: TaskTracker,
}
impl std::fmt::Debug for Manager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileLeafManager")
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}
impl Manager {
    fn capacity_class(principal: &Principal) -> usize {
        match principal {
            Principal::Local => 0,
            Principal::Device(_) => 1,
            Principal::Agent(_) => 2,
        }
    }
    fn run<T: Send + 'static>(
        self: &Arc<Self>,
        principal: &Principal,
        work: impl FnOnce(Arc<Self>) -> BoxFuture<'static, rsi_api_protocol::Result<T>>,
    ) -> rsi_api_protocol::Result<BoxFuture<'static, rsi_api_protocol::Result<T>>> {
        self.run_with(&self.slots[Self::capacity_class(principal)], None, work)
    }
    fn run_cancellable_read<T: Send + 'static>(
        self: &Arc<Self>,
        principal: &Principal,
        work: impl FnOnce(
            Arc<Self>,
            CancellationToken,
        ) -> BoxFuture<'static, rsi_api_protocol::Result<T>>,
    ) -> rsi_api_protocol::Result<BoxFuture<'static, rsi_api_protocol::Result<T>>> {
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        self.run_with(
            &self.read_slots[Self::capacity_class(principal)],
            Some(cancel),
            move |owner| work(owner, worker_cancel),
        )
    }
    fn run_grant<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(Arc<Self>) -> BoxFuture<'static, Reply<T>>,
    ) -> rsi_api_protocol::Result<BoxFuture<'static, Reply<T>>> {
        self.run_with(&self.grant_changes, None, work)
    }
    fn run_with<T: Send + 'static>(
        self: &Arc<Self>,
        slots: &Arc<Semaphore>,
        cancel: Option<CancellationToken>,
        work: impl FnOnce(Arc<Self>) -> BoxFuture<'static, rsi_api_protocol::Result<T>>,
    ) -> rsi_api_protocol::Result<BoxFuture<'static, rsi_api_protocol::Result<T>>> {
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        rsi_counters::observe!(Locking);
        let state = self.state.lock().expect("Profile leaf state");
        if state.closed {
            return Err(ApiError::ShuttingDown);
        }
        let permit = slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let future = work(self.clone());
        let task = self
            .context
            .runtime()
            .execution()
            .spawn(self.tasks.track_future(async move {
                let _permit = permit;
                future.await
            }));
        drop(state);
        Ok(Box::pin(async move {
            let _cancel_on_drop = cancel.map(CancellationToken::drop_guard);
            task.await.map_err(|_| ApiError::OutcomeUnknown)?
        }))
    }
    fn human(
        &self,
        origin: &CallOrigin,
    ) -> rsi_api_protocol::Result<(Principal, rsi_configuration_access::ConfigurationLease)> {
        let lease = self.configuration.admit(origin)?;
        let principal = match origin {
            CallOrigin::Local => Principal::Local,
            CallOrigin::Device(device) => Principal::Device(device.id.clone()),
            CallOrigin::Ingress(_) => return Err(ApiError::Unauthorized),
        };
        Ok((principal, lease))
    }
    fn scope(
        &self,
        principal: &Principal,
        target: &wire::Target,
        operation: wire::ChangeKind,
    ) -> Reply<Option<TaskTrackerToken>> {
        // Only the admitted native Tool creates an Agent principal. Its owned
        // work is already tracked by run(); durable gates belong to human clients.
        if matches!(principal, Principal::Agent(_)) {
            return Ok(Ok(None));
        }
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        let permit = self.grant_token(&Grant {
            principal: principal.clone(),
            scope: wire::GrantScope::Profile {
                target: target.clone(),
                operation,
            },
        });
        Ok(permit.map(Some).ok_or(Failure::Unauthorized))
    }
    fn grant_token(&self, grant: &Grant) -> Option<TaskTrackerToken> {
        rsi_counters::observe!(Locking);
        let state = self.state.lock().expect("Profile leaf grants");
        if state.closed {
            return None;
        }
        state
            .gates
            .get(grant)
            .filter(|gate| gate.open)
            .map(|gate| gate.tasks.token())
    }
    #[cfg(all(target_os = "linux", feature = "full"))]
    pub(crate) fn admit_execution_scope(
        &self,
        origin: &CallOrigin,
        scope: impl FnOnce() -> wire::GrantScope,
    ) -> rsi_api_protocol::Result<TaskTrackerToken> {
        rsi_counters::observe!(Verification);
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        match origin {
            CallOrigin::Local => {
                rsi_counters::observe!(Locking);
                let state = self.state.lock().expect("Local scope admission");
                if state.closed {
                    return Err(ApiError::ShuttingDown);
                }
                Ok(self.tasks.token())
            }
            CallOrigin::Device(device) => {
                if device.revoked.is_cancelled() {
                    return Err(ApiError::Unauthorized);
                }
                self.grant_token(&Grant {
                    principal: Principal::Device(device.id.clone()),
                    scope: scope(),
                })
                .ok_or(ApiError::Unauthorized)
            }
            CallOrigin::Ingress(_) => Err(ApiError::Unauthorized),
        }
    }
    async fn close(&self) {
        {
            rsi_counters::observe!(Locking);
            let mut state = self.state.lock().expect("Profile leaf retirement");
            state.closed = true;
            state.visibility_revision = state.visibility_revision.wrapping_add(1);
            for gate in state.gates.values_mut() {
                gate.close();
            }
            self.tasks.close();
        }
        self.tasks.wait().await;
        self.domain.close().await;
    }
}

const STORAGE_VERSION: u32 = 4;

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_profile_grants,
    GrantDocument,
    STORAGE_VERSION,
    format!(
        "tests/fixtures/persistence/profile_grants-v{}.json",
        STORAGE_VERSION
    ),
    {
        let samples: Vec<GrantDocument> = vec![
            GrantDocument(wire::Grants {
                revision: "0".into(),
                scopes: vec![],
            }),
            GrantDocument(wire::Grants {
                revision: "7".into(),
                scopes: vec![wire::Grant {
                    principal: wire::Principal::Local,
                    scope: wire::GrantScope::Profile {
                        target: wire::Target {
                            root: "a".repeat(64),
                            profile: "default".into(),
                            leaf: "rsi.fixture".into(),
                        },
                        operation: wire::ChangeKind::Configuration,
                    },
                }],
            }),
        ];
        for sample in &samples {
            sample.0.validate().unwrap();
        }
        samples
    }
);
