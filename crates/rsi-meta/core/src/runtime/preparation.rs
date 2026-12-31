#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use crate::Requirement;
use crate::plugin::{LocalRequirement, PreparedState};
use crate::service::LeaseGuard;
use limits::ResourceReservation;
use std::ops::Deref;

/// Opaque Runtime-bound proof that identity capture, resource reservation, and
/// one attempt preparation completed successfully exactly once.
///
/// The proof retains Runtime admission and its pessimistic reservations until
/// it is consumed by `apply_prepared` or dropped. Shutdown remains incomplete
/// while an unapplied proof is still live.
pub struct PreparedPlugin {
    pub(super) runtime: Weak<RuntimeInner>,
    pub(super) admission: LeaseGuard,
    pub(super) identity: FactoryIdentity,
    pub(super) update_mode: UpdateMode,
    pub(super) factory: RetainedFactory,
    pub(super) desired: DesiredConfig,
    pub(super) attempt: PreparedAttempt,
    pub(super) fiber_reservation: FiberReservation,
    pub(super) notify: Option<Arc<Notify>>,
}

impl PreparedPlugin {
    pub(super) fn for_runtime(self, runtime: &Runtime) -> Result<Self> {
        rsi_counters::observe!(Verification);
        if std::ptr::eq(self.runtime.as_ptr(), Arc::as_ptr(&runtime.inner)) {
            Ok(self)
        } else {
            Err(MetaError::PreparedForDifferentRuntime)
        }
    }

    /// Wake a composing owner after this Fiber publishes a lifecycle change.
    ///
    /// Several prepared plugins can share one wakeup. It coalesces changes,
    /// so read each member's latest snapshot after waking.
    #[must_use]
    pub fn notify_on_change(mut self, notify: &Arc<Notify>) -> Self {
        self.notify = Some(Arc::clone(notify));
        self
    }
}

impl fmt::Debug for PreparedPlugin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedPlugin")
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

pub(super) struct RetainedFactory {
    value: Option<Arc<dyn PluginFactory>>,
}

impl RetainedFactory {
    fn prepare_desired(&self, desired: &RetainedConfig) -> Result<crate::PreparedActivation> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.prepare(desired.as_value())
        }))
        .map_err(|payload| {
            drop_catching_unwind(payload);
            MetaError::InvalidConfig("plugin preparation panicked".to_owned())
        })?
    }

    pub(super) fn new(value: Arc<dyn PluginFactory>) -> Self {
        Self { value: Some(value) }
    }
}

impl Clone for RetainedFactory {
    fn clone(&self) -> Self {
        Self {
            value: Some(Arc::clone(
                self.value
                    .as_ref()
                    .expect("retained factory remains available until destruction"),
            )),
        }
    }
}

impl Deref for RetainedFactory {
    type Target = dyn PluginFactory;

    fn deref(&self) -> &Self::Target {
        self.value
            .as_deref()
            .expect("retained factory remains available until destruction")
    }
}

impl Drop for RetainedFactory {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            drop_catching_unwind(value);
        }
    }
}

pub(super) struct DesiredConfig {
    pub(super) revision: u64,
    pub(super) value: Arc<RetainedConfig>,
}

pub(super) struct PreparedAttempt {
    pub(super) id: u64,
    pub(super) desired_revision: u64,
    pub(super) requirements: Box<[Requirement]>,
    pub(super) local_requirements: Box<[LocalRequirement]>,
    pub(super) config: Arc<RetainedConfig>,
    pub(super) state: Option<PreparedState>,
    pub(super) consumed: bool,
    // Retains the declared state charge even after `state` moves into
    // activation: the plugin may move that value into generation-owned work.
    _reservations: AttemptReservations,
}

impl PreparedAttempt {
    pub(super) fn required_services(&self) -> impl Iterator<Item = &ServiceKey> {
        self.requirements.iter().map(|requirement| &requirement.key)
    }

    pub(super) fn required_local_services(&self) -> impl Iterator<Item = &LocalRequirement> {
        self.local_requirements.iter()
    }
}

pub(super) struct FiberReservation {
    _fiber: ResourceReservation,
    _identity: ResourceReservation,
}

pub(super) struct AttemptReservations {
    retained_plugin_bytes: ResourceReservation,
    dependency_edges: ResourceReservation,
}

pub(super) struct PreparationAdmission {
    // Return the slot before the final Runtime admission can drain.
    _permit: tokio::sync::OwnedSemaphorePermit,
    runtime: LeaseGuard,
}

pub(super) struct PluginPreparation {
    admission: PreparationAdmission,
    fiber: ResourceReservation,
}

impl Runtime {
    /// Retains bounded resolved identity, reserves retained resources, and
    /// prepares one attempt from the unchanged desired configuration.
    ///
    /// The returned proof belongs to this Runtime and can be consumed by
    /// [`Context::apply_prepared`] without invoking preparation again.
    /// Shared input retains its allocation and undergoes the same admission.
    pub fn prepare(
        &self,
        factory: ResolvedFactory,
        config: impl Into<Arc<ConfigValue>>,
    ) -> Result<PreparedPlugin> {
        let config = configuration::OwnedJsonValue::new(config);
        let preparation = self.begin_plugin_preparation()?;
        let (identity, update_mode, implementation) = factory.into_parts();
        let factory = RetainedFactory::new(implementation);
        self.prepare_admitted(identity, update_mode, factory, config, preparation)
    }

    pub(super) fn begin_preparation(&self) -> Result<PreparationAdmission> {
        let runtime = self.begin_owned_admission()?;
        let permit = self
            .inner
            .resources
            .preparations
            .try_acquire()
            .ok_or(MetaError::Busy {
                operation: "plugin preparation",
            })?;
        Ok(PreparationAdmission {
            _permit: permit,
            runtime,
        })
    }

    pub(super) fn begin_plugin_preparation(&self) -> Result<PluginPreparation> {
        let admission = self.begin_preparation()?;
        let fiber = self
            .inner
            .resources
            .fibers
            .try_reserve(1)
            .ok_or(MetaError::CapacityExhausted { resource: "fibers" })?;
        Ok(PluginPreparation { admission, fiber })
    }

    pub(super) async fn wait_for_attempt_preparation(
        &self,
    ) -> Result<(PreparationAdmission, AttemptReservations)> {
        let runtime = self.begin_owned_admission()?;
        let admission = PreparationAdmission {
            _permit: self.inner.resources.preparations.acquire().await,
            runtime,
        };
        Ok((admission, self.reserve_attempt_resources(0)?))
    }

    fn reserve_attempt_resources(&self, input_bytes: usize) -> Result<AttemptReservations> {
        let limits = &self.inner.limits;
        let resources = &self.inner.resources;
        // The validated limits cover identity, two desired values and two attempts.
        let retained_plugin_bytes = resources
            .retained_plugin_bytes
            .try_reserve(input_bytes + limits.maximum_attempt_bytes)
            .ok_or(MetaError::CapacityExhausted {
                resource: "retained plugin bytes",
            })?;
        let dependency_edges = resources
            .dependency_edges
            .try_reserve(limits.topology.maximum_requirements_per_fiber)
            .ok_or(MetaError::CapacityExhausted {
                resource: "dependency edges",
            })?;
        Ok(AttemptReservations {
            retained_plugin_bytes,
            dependency_edges,
        })
    }

    fn reserve_desired(
        &self,
        desired: configuration::OwnedJsonValue,
        revision: u64,
        identity_bytes: usize,
    ) -> Result<(DesiredConfig, AttemptReservations)> {
        let desired_bytes = Self::validate_config(desired.as_value(), &self.inner.limits.payloads)?;
        let mut reservations = self.reserve_attempt_resources(identity_bytes + desired_bytes)?;
        let value = RetainedConfig::new_validated(
            desired.into_inner(),
            reservations.retained_plugin_bytes.split(desired_bytes),
        );
        Ok((
            DesiredConfig {
                revision,
                value: Arc::new(value),
            },
            reservations,
        ))
    }

    pub(super) fn prepare_admitted(
        &self,
        identity: FactoryIdentity,
        update_mode: UpdateMode,
        factory: RetainedFactory,
        config: configuration::OwnedJsonValue,
        preparation: PluginPreparation,
    ) -> Result<PreparedPlugin> {
        let identity_bytes = validate_factory_identity(
            &identity,
            self.inner.limits.payloads.maximum_identifier_bytes,
        )?;
        let (desired, mut reservations) = self.reserve_desired(config, 1, identity_bytes)?;
        let fiber_reservation = FiberReservation {
            _fiber: preparation.fiber,
            _identity: reservations.retained_plugin_bytes.split(identity_bytes),
        };
        let attempt =
            self.prepare_attempt(&factory, &desired.value, desired.revision, reservations)?;
        Ok(PreparedPlugin {
            runtime: Arc::downgrade(&self.inner),
            admission: preparation.admission.runtime,
            identity,
            update_mode,
            factory,
            desired,
            attempt,
            fiber_reservation,
            notify: None,
        })
    }

    pub(super) fn prepare_attempt_admitted(
        &self,
        factory: &RetainedFactory,
        desired: configuration::OwnedJsonValue,
        desired_revision: u64,
        _admission: PreparationAdmission,
    ) -> Result<(DesiredConfig, PreparedAttempt)> {
        let (desired, reservations) = self.reserve_desired(desired, desired_revision, 0)?;
        let attempt =
            self.prepare_attempt(factory, &desired.value, desired_revision, reservations)?;
        Ok((desired, attempt))
    }

    pub(super) fn prepare_retained_attempt_admitted(
        &self,
        factory: &RetainedFactory,
        desired: &Arc<RetainedConfig>,
        desired_revision: u64,
        _admission: PreparationAdmission,
        reservations: AttemptReservations,
    ) -> Result<PreparedAttempt> {
        self.prepare_attempt(factory, desired, desired_revision, reservations)
    }

    fn prepare_attempt(
        &self,
        factory: &RetainedFactory,
        desired: &Arc<RetainedConfig>,
        desired_revision: u64,
        mut reservations: AttemptReservations,
    ) -> Result<PreparedAttempt> {
        let payloads = &self.inner.limits.payloads;
        let topology = &self.inner.limits.topology;
        let crate::PreparedActivation {
            replacement,
            requirements,
            local_requirements,
            state,
        } = factory.prepare_desired(desired)?;
        let replacement = replacement.map(configuration::OwnedJsonValue::new);
        let config_bytes = match &replacement {
            Some(config) => Self::validate_config(config.as_value(), payloads)?,
            None => 0,
        };
        let requirement_count = requirements.len() + local_requirements.len();
        rsi_counters::observe!(Budgets);
        if requirement_count > topology.maximum_requirements_per_fiber {
            return Err(MetaError::InvalidInput(
                "prepared activation has too many requirements".to_owned(),
            ));
        }
        let state_bytes = if let Some(state) = &state {
            rsi_counters::observe!(Budgets);
            if state.retained_bytes() > payloads.maximum_prepared_state_bytes {
                return Err(MetaError::PayloadTooLarge {
                    maximum: payloads.maximum_prepared_state_bytes,
                });
            }
            state.retained_bytes()
        } else {
            0
        };
        // The validated policy bounds the sum once each part meets its limit.
        let non_config_bytes = state_bytes
            + validate_requirements(
                &requirements,
                &local_requirements,
                payloads.maximum_identifier_bytes,
            )?;
        reservations
            .retained_plugin_bytes
            .shrink_to(non_config_bytes + config_bytes);
        reservations.dependency_edges.shrink_to(requirement_count);
        let config = match replacement {
            Some(config) => Arc::new(RetainedConfig::new_validated(
                config.into_inner(),
                reservations.retained_plugin_bytes.split(config_bytes),
            )),
            None => Arc::clone(desired),
        };
        Ok(PreparedAttempt {
            id: self.next_attempt_id()?,
            desired_revision,
            requirements: requirements.into(),
            local_requirements: local_requirements.into(),
            config,
            state,
            consumed: false,
            _reservations: reservations,
        })
    }
}

fn validate_factory_identity(identity: &FactoryIdentity, maximum: usize) -> Result<usize> {
    rsi_counters::observe!(Verification);
    let (plugin, revision, valid) = match identity {
        FactoryIdentity::Linked { plugin, revision } => (
            plugin,
            revision,
            !revision.is_empty() && rsi_counters::observe!(Budgets, revision.len() <= maximum),
        ),
        FactoryIdentity::Native { plugin, sha256 } => (
            plugin,
            sha256,
            sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')),
        ),
    };
    let plugin = plugin.as_str();
    if plugin.is_empty() || rsi_counters::observe!(Budgets, plugin.len() > maximum) || !valid {
        return Err(MetaError::InvalidInput(
            "plugin factory provenance is empty, malformed, or exceeds its byte limit".to_owned(),
        ));
    }
    Ok(plugin.len() + revision.len())
}

fn repeats_requirement<K: Ord>(
    count: usize,
    seen: &mut BTreeSet<K>,
    key: K,
    mut prior: impl ExactSizeIterator<Item = K>,
) -> bool {
    // Short declarations need at most 28 comparisons and no scratch tree.
    if count <= 8 {
        prior.len() != 0
            && rsi_counters::observe!(Verification, prior.any(|earlier| earlier == key))
    } else {
        rsi_counters::observe!(Verification, !seen.insert(key))
    }
}

fn validate_requirements(
    requirements: &[Requirement],
    local: &[LocalRequirement],
    maximum: usize,
) -> Result<usize> {
    let mut retained_bytes = 0;
    let mut keys = BTreeSet::new();
    for (index, requirement) in requirements.iter().enumerate() {
        let key = requirement.key.as_str();
        let contract = requirement.contract.as_str();
        if rsi_counters::observe!(Budgets, key.len() > maximum)
            || rsi_counters::observe!(Budgets, contract.len() > maximum)
        {
            return Err(MetaError::InvalidInput(
                "prepared service identifier exceeds the configured byte limit".to_owned(),
            ));
        }
        if repeats_requirement(
            requirements.len(),
            &mut keys,
            key,
            requirements[..index].iter().map(|req| req.key.as_str()),
        ) {
            return Err(MetaError::InvalidInput(format!(
                "prepared activation requires service {key} more than once",
            )));
        }
        retained_bytes += key.len() + contract.len() + size_of::<ContractVersion>();
    }
    let mut contracts = BTreeSet::new();
    for (index, requirement) in local.iter().enumerate() {
        let key = requirement.key;
        if rsi_counters::observe!(Budgets, key.len() > maximum) {
            return Err(MetaError::InvalidInput(
                "prepared Local contract identifier exceeds the configured byte limit".to_owned(),
            ));
        }
        if repeats_requirement(
            local.len(),
            &mut contracts,
            requirement.contract,
            local[..index].iter().map(|req| req.contract),
        ) {
            return Err(MetaError::InvalidInput(format!(
                "prepared activation requires Local contract {key} more than once",
            )));
        }
        retained_bytes += key.len();
    }
    Ok(retained_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PreparedActivation;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountedState(Arc<AtomicUsize>);

    impl Drop for CountedState {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    struct CountingFactory {
        prepare_calls: Arc<AtomicUsize>,
        state_drops: Arc<AtomicUsize>,
        state_bytes: usize,
    }

    impl fmt::Debug for CountingFactory {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.debug_struct("CountingFactory").finish()
        }
    }

    #[async_trait::async_trait]
    impl PluginFactory for CountingFactory {
        fn prepare(&self, desired: &ConfigValue) -> Result<PreparedActivation> {
            self.prepare_calls.fetch_add(1, Ordering::AcqRel);
            Ok(PreparedActivation::with_state(
                desired.clone(),
                CountedState(Arc::clone(&self.state_drops)),
                self.state_bytes,
            )
            .requiring(Requirement::new("x", "y", ContractVersion(1))))
        }

        async fn activate(&self, _plan: ActivationPlan) -> Result<()> {
            Ok(())
        }
    }

    struct TakingStateFactory {
        runtime: Weak<RuntimeInner>,
        retained_during_activation: Arc<AtomicUsize>,
    }

    impl fmt::Debug for TakingStateFactory {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.debug_struct("TakingStateFactory").finish()
        }
    }

    #[async_trait::async_trait]
    impl PluginFactory for TakingStateFactory {
        fn prepare(&self, desired: &ConfigValue) -> Result<PreparedActivation> {
            Ok(PreparedActivation::with_state(
                desired.clone(),
                [0_u8; 23],
                23,
            ))
        }

        async fn activate(&self, mut plan: ActivationPlan) -> Result<()> {
            let _state = plan.take_state::<[u8; 23]>()?;
            let runtime = self
                .runtime
                .upgrade()
                .expect("activation retains its Runtime");
            self.retained_during_activation.store(
                runtime.resources.snapshot().retained_plugin_bytes.current,
                Ordering::Release,
            );
            Ok(())
        }
    }

    fn counting_factory(
        state_bytes: usize,
    ) -> (Arc<CountingFactory>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let state_drops = Arc::new(AtomicUsize::new(0));
        (
            Arc::new(CountingFactory {
                prepare_calls: Arc::clone(&prepare_calls),
                state_drops: Arc::clone(&state_drops),
                state_bytes,
            }),
            prepare_calls,
            state_drops,
        )
    }

    #[test]
    fn resolved_identity_attempt_and_state_have_exact_independent_accounting() {
        let executor = tokio::runtime::Runtime::new().unwrap();
        let _entered = executor.enter();
        let runtime = Runtime::default();
        let (factory, prepare_calls, state_drops) = counting_factory(5);
        let shared = Arc::new(serde_json::json!({"shared": true}));
        let proof = runtime
            .prepare(
                ResolvedFactory::linked("counted", "1", UpdateMode::Replayable, factory),
                Arc::clone(&shared),
            )
            .expect("bounded preparation succeeds");

        assert_eq!(prepare_calls.load(Ordering::Acquire), 1);
        assert!(Arc::ptr_eq(&proof.desired.value.value, &shared));
        assert!(!Arc::ptr_eq(&proof.attempt.config.value, &shared));
        let config_bytes = serde_json::to_vec(shared.as_ref()).unwrap().len();
        let identity_bytes = "counted".len() + "1".len();
        let requirement_bytes = "x".len() + "y".len() + std::mem::size_of::<ContractVersion>();
        let snapshot = runtime.resource_snapshot();
        assert_eq!(snapshot.fibers.current, 1);
        assert_eq!(snapshot.dependency_edges.current, 1);
        assert_eq!(
            snapshot.retained_plugin_bytes.current,
            identity_bytes + 2 * config_bytes + requirement_bytes + 5
        );

        drop(proof);
        let released = runtime.resource_snapshot();
        assert_eq!(released.fibers.current, 0);
        assert_eq!(released.dependency_edges.current, 0);
        assert_eq!(released.retained_plugin_bytes.current, 0);
        assert_eq!(state_drops.load(Ordering::Acquire), 1);
    }

    #[test]
    fn oversized_declared_state_releases_every_preparation_resource() {
        let executor = tokio::runtime::Runtime::new().unwrap();
        let _entered = executor.enter();
        let mut limits = RuntimeLimits::default();
        limits.payloads.maximum_prepared_state_bytes = 1;
        let runtime = Runtime::new(limits).unwrap();
        let (factory, prepare_calls, state_drops) = counting_factory(2);

        assert_eq!(
            runtime
                .prepare(
                    ResolvedFactory::linked("counted", "1", UpdateMode::Replayable, factory),
                    ConfigValue::Null,
                )
                .unwrap_err(),
            MetaError::PayloadTooLarge { maximum: 1 }
        );
        assert_eq!(prepare_calls.load(Ordering::Acquire), 1);
        assert_eq!(state_drops.load(Ordering::Acquire), 1);
        let released = runtime.resource_snapshot();
        assert_eq!(released.preparations.current, 0);
        assert_eq!(released.fibers.current, 0);
        assert_eq!(released.dependency_edges.current, 0);
        assert_eq!(released.retained_plugin_bytes.current, 0);
    }

    #[tokio::test]
    async fn taken_state_charge_remains_until_attempt_retires() {
        let runtime = Runtime::default();
        let retained_during_activation = Arc::new(AtomicUsize::new(0));
        let factory = Arc::new(TakingStateFactory {
            runtime: Arc::downgrade(&runtime.inner),
            retained_during_activation: Arc::clone(&retained_during_activation),
        });
        let fiber = runtime
            .root()
            .apply(
                ResolvedFactory::linked("taking-state", "1", UpdateMode::Replayable, factory),
                ConfigValue::Null,
            )
            .await
            .expect("state-taking activation succeeds");

        let config_bytes = serde_json::to_vec(&ConfigValue::Null).unwrap().len();
        let expected = "taking-state".len() + "1".len() + 2 * config_bytes + 23;
        assert_eq!(retained_during_activation.load(Ordering::Acquire), expected);
        assert_eq!(
            runtime.resource_snapshot().retained_plugin_bytes.current,
            expected
        );

        assert!(fiber.dispose().await.is_clean());
        assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
        assert!(runtime.shutdown().await.is_complete());
    }

    #[tokio::test]
    async fn reprepare_reuses_the_resolver_owned_factory_identity() {
        let runtime = Runtime::default();
        let (factory, prepare_calls, _state_drops) = counting_factory(0);
        let fiber = runtime
            .root()
            .apply(
                ResolvedFactory::linked("counted", "1", UpdateMode::Replayable, factory),
                ConfigValue::Null,
            )
            .await
            .expect("initial apply is admitted");
        assert!(matches!(fiber.snapshot().state, FiberState::Pending(_)));
        fiber
            .reconfigure(serde_json::json!({"desired": 2}))
            .await
            .expect("replacement preparation settles");

        assert_eq!(prepare_calls.load(Ordering::Acquire), 2);
        assert!(fiber.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_complete());
    }
}
