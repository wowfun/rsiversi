#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct ServiceSlot {
    pub(super) key: ServiceKey,
    pub(super) isolation: IsolationId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SupplyVisibility {
    Loading,
    Active,
}

pub(super) struct SupplyEntry {
    pub(super) binding: Arc<ProviderBinding>,
    pub(super) visibility: SupplyVisibility,
}

/// Cloneable generation-fenced ownership handle for one dynamic service supply.
#[derive(Clone)]
pub struct SupplyHandle {
    id: SupplyId,
    key: ServiceKey,
    effect: SupplyEffect,
}

#[derive(Clone)]
pub(super) enum SupplyEffect {
    Setup {
        disposal: Arc<SetupSupply>,
        effect: OwnedEffect,
    },
    Dynamic(EffectHandle),
}

#[derive(Clone)]
pub(super) enum Supplied {
    Local(LocalSlot, Arc<LocalBinding>),
    Portable(ServiceSlot, Arc<ProviderBinding>),
}

pub(super) struct SetupSupply {
    runtime: Weak<RuntimeInner>,
    supplied: Supplied,
    maximum_diagnostic_entries: usize,
    maximum_diagnostic_bytes: usize,
    withdrawal: SharedRun<std::result::Result<(), String>>,
}

impl SupplyHandle {
    /// Returns the exact non-repeating supply identity.
    pub fn id(&self) -> SupplyId {
        self.id
    }

    /// Returns the logical service key occupied by this supply.
    pub fn key(&self) -> &ServiceKey {
        &self.key
    }

    /// Withdraws this exact supply and joins dependent convergence and call drain.
    ///
    /// Once this future is first polled, withdrawal remains Runtime-owned if
    /// the caller drops the future.
    pub async fn dispose(&self) -> CleanupReport {
        self.effect.dispose().await
    }
}

impl fmt::Debug for SupplyHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SupplyHandle")
            .field("id", &self.id)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Supplied {
    fn owner(&self) -> Owner {
        match self {
            Self::Local(_, b) => Owner {
                fiber: b.provider,
                generation: b.generation,
            },
            Self::Portable(_, b) => Owner {
                fiber: b.provider,
                generation: b.generation,
            },
        }
    }

    fn cleanup_label(&self) -> &'static str {
        match self {
            Self::Local(..) => "withdraw Local service",
            Self::Portable(..) => "withdraw dynamic service supply",
        }
    }

    fn register<T>(
        &self,
        runtime: &Runtime,
        install: impl FnOnce(Owner, &mut GenerationData) -> Result<T>,
    ) -> Result<T> {
        use std::collections::hash_map::Entry;
        let owner = self.owner();
        let mut guard = runtime.inner.state.lock().expect("runtime state poisoned");
        let state = &mut *guard;
        let (_, mut data) = owner.live_in(&state.fibers)?;
        let active = data.active.as_mut().ok_or_else(|| owner.stale())?;
        let visibility = if active.published {
            SupplyVisibility::Active
        } else {
            SupplyVisibility::Loading
        };
        // Only a vacant slot may consume service and undo capacity. Once
        // ownership is installed, publication has no fallible steps left.
        let admit = |active: &mut GenerationData| {
            let reservation = runtime.inner.resources.services.try_reserve(1).ok_or(
                MetaError::CapacityExhausted {
                    resource: "services",
                },
            )?;
            let undo = install(owner, active)?;
            Ok::<_, MetaError>((reservation, undo))
        };
        let undo = match self {
            Self::Local(slot, binding) => {
                let Entry::Vacant(entry) = state.local_providers.entry(*slot) else {
                    return Err(MetaError::DuplicateLocalProvider {
                        contract: binding.key.clone(),
                    });
                };
                let (reservation, undo) = admit(active)?;
                active.local_services.insert(
                    *slot,
                    StagedLocalService {
                        binding: Arc::clone(binding),
                        _reservation: reservation,
                    },
                );
                entry.insert(LocalSupplyEntry {
                    binding: Arc::clone(binding),
                    visibility,
                });
                undo
            }
            Self::Portable(slot, binding) => {
                let Entry::Vacant(entry) = state.providers.entry(slot.clone()) else {
                    return Err(MetaError::DuplicateProvider {
                        service: binding.key.clone(),
                    });
                };
                let (reservation, undo) = admit(active)?;
                active.services.insert(
                    slot.clone(),
                    StagedService {
                        binding: Arc::clone(binding),
                        _reservation: reservation,
                    },
                );
                entry.insert(SupplyEntry {
                    binding: Arc::clone(binding),
                    visibility,
                });
                undo
            }
        };
        drop(data);
        state.advance_revision();
        let wake = if visibility == SupplyVisibility::Loading {
            None
        } else {
            match self {
                Self::Local(slot, _) => {
                    Runtime::request_appearances_locked(state, [], [slot], Some(owner.fiber))
                }
                Self::Portable(slot, _) => {
                    Runtime::request_appearances_locked(state, [slot], [], Some(owner.fiber))
                }
            }
        };
        drop(guard);
        if let Some(spawn) = wake {
            runtime.start_reconciliation_requests(spawn);
        }
        Ok(undo)
    }

    pub(super) fn publish(self, context: &Context) -> Result<SupplyEffect> {
        let runtime = &context.runtime;
        let limits = &runtime.inner.limits.payloads;
        let label = diagnostics::bound_owned(
            self.cleanup_label().to_owned(),
            limits.maximum_diagnostic_bytes,
        );
        let weak = Arc::downgrade(&runtime.inner);
        if let Some(setup) = context
            .setup_effect
            .as_ref()
            .filter(|setup| setup.is_open())
        {
            let disposal = Arc::new(SetupSupply {
                runtime: weak,
                supplied: self,
                maximum_diagnostic_entries: limits.maximum_diagnostic_entries,
                maximum_diagnostic_bytes: limits.maximum_diagnostic_bytes,
                withdrawal: SharedRun::default(),
            });
            let effect = disposal.supplied.register(runtime, |_, _| {
                let cleanup = Arc::clone(&disposal);
                setup.defer_owned(
                    runtime,
                    label,
                    Box::new(move || cleanup.run_from_effect().boxed()),
                )
            })?;
            return Ok(SupplyEffect::Setup { disposal, effect });
        }

        self.register(runtime, |owner, active| {
            if !active.published {
                return Err(owner.stale());
            }
            let cleanup = self.clone();
            runtime
                .install_single_effect(
                    owner,
                    active,
                    label,
                    Box::new(move || {
                        async move {
                            let Some(inner) = weak.upgrade() else {
                                return Ok(());
                            };
                            cleanup.withdraw(&Runtime { inner }).await
                        }
                        .boxed()
                    }),
                )
                .map(SupplyEffect::Dynamic)
        })
    }

    async fn withdraw(&self, runtime: &Runtime) -> std::result::Result<(), String> {
        let outcome = match self {
            Self::Local(slot, binding) => {
                std::panic::AssertUnwindSafe(runtime.withdraw_local_supply(
                    self.owner(),
                    *slot,
                    binding,
                ))
                .catch_unwind()
                .await
            }
            Self::Portable(slot, binding) => {
                std::panic::AssertUnwindSafe(runtime.withdraw_supply(self.owner(), slot, binding))
                    .catch_unwind()
                    .await
            }
        };
        contain_panic_result(outcome).unwrap_or_else(|_| {
            let error = match self {
                Self::Local(..) => "Local service supply cleanup driver panicked",
                Self::Portable(..) => "dynamic service supply cleanup driver panicked",
            };
            runtime.mark_terminal_owned(error);
            Err(error.to_owned())
        })
    }
}

impl SupplyEffect {
    pub(super) async fn dispose(&self) -> CleanupReport {
        match self {
            Self::Dynamic(effect) => effect.dispose().await,
            Self::Setup { disposal, effect } => {
                disposal.start_explicit(effect);
                let mut report = CleanupReport::default();
                if let Err(error) = disposal.withdrawal.join().await {
                    report.push_bounded(
                        disposal.supplied.cleanup_label().to_owned(),
                        error,
                        disposal.maximum_diagnostic_entries,
                        disposal.maximum_diagnostic_bytes,
                    );
                }
                report
            }
        }
    }
}

impl SetupSupply {
    async fn run_from_effect(self: Arc<Self>) -> std::result::Result<(), String> {
        if self.withdrawal.try_start() {
            if let Some(inner) = self.runtime.upgrade() {
                let runtime = Runtime { inner };
                self.withdrawal
                    .finish(self.supplied.withdraw(&runtime).await);
            } else {
                self.withdrawal.finish(Ok(()));
            }
        }
        self.withdrawal.join().await
    }

    fn start_explicit(self: &Arc<Self>, effect: &OwnedEffect) {
        if !self.withdrawal.try_start() {
            return;
        }
        // If the generation has already taken this entry its driver will
        // join us and retain the result itself.
        let retention = effect.detach();
        let Some(inner) = self.runtime.upgrade() else {
            drop(retention);
            self.withdrawal.finish(Ok(()));
            return;
        };
        let runtime = Runtime { inner };
        let disposal = Arc::clone(self);
        let executor = runtime.execution().clone();
        executor.spawn_detached(async move {
            let result = disposal.supplied.withdraw(&runtime).await;
            let detached = retention.is_some();
            drop(retention);
            if detached {
                runtime.retain_detached_supply_result(
                    disposal.supplied.owner(),
                    disposal.supplied.cleanup_label(),
                    &result,
                );
            }
            disposal.withdrawal.finish(result);
        });
    }
}

impl Runtime {
    pub(super) fn provide(
        &self,
        context: &Context,
        key: ServiceKey,
        contract: ContractId,
        version: ContractVersion,
        endpoint: Arc<dyn ServiceEndpoint>,
    ) -> Result<SupplyHandle> {
        let (supply, capability) =
            self.provide_inner(context, key, contract, version, endpoint, false)?;
        debug_assert!(capability.is_none());
        Ok(supply)
    }

    pub(super) fn provide_and_capture(
        &self,
        context: &Context,
        key: ServiceKey,
        contract: ContractId,
        version: ContractVersion,
        endpoint: Arc<dyn ServiceEndpoint>,
    ) -> Result<(SupplyHandle, Capability)> {
        let (supply, capability) =
            self.provide_inner(context, key, contract, version, endpoint, true)?;
        Ok((
            supply,
            capability.expect("capture mode returns one capability"),
        ))
    }

    fn provide_inner(
        &self,
        context: &Context,
        key: ServiceKey,
        contract: ContractId,
        version: ContractVersion,
        endpoint: Arc<dyn ServiceEndpoint>,
        capture: bool,
    ) -> Result<(SupplyHandle, Option<Capability>)> {
        let _runtime_admission = self.begin_admission()?;
        let owner = context.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot provide a service".to_owned())
        })?;
        let token = self
            .inner
            .next_supply
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| MetaError::CapacityExhausted {
                resource: "supply identities",
            })?
            + 1;
        let id = SupplyId::new(owner.fiber, owner.generation, token);
        let slot = ServiceSlot {
            key: key.clone(),
            isolation: context.scope.service_isolation(&key),
        };
        let binding = Arc::new(ProviderBinding {
            supply: id,
            key: key.clone(),
            contract,
            version,
            provider: owner.fiber,
            generation: owner.generation,
            endpoint: Mutex::new(Some(endpoint)),
            lease: Arc::new(AdmissionLease::default()),
        });

        let capability = if capture {
            let fiber = self.owner_fiber(owner)?;
            let capabilities = {
                let data = fiber.data.lock().expect("fiber state poisoned");
                if data.generation != owner.generation
                    || !matches!(data.state, FiberState::Loading | FiberState::Active)
                {
                    return Err(MetaError::StaleContext {
                        fiber: owner.fiber,
                        generation: owner.generation,
                    });
                }
                Arc::clone(
                    &data
                        .active
                        .as_ref()
                        .ok_or(MetaError::StaleContext {
                            fiber: owner.fiber,
                            generation: owner.generation,
                        })?
                        .capabilities,
                )
            };
            Some(self.mint_capability(context, owner, &capabilities, Arc::clone(&binding))?)
        } else {
            None
        };
        let effect = Supplied::Portable(slot, binding).publish(context)?;
        Ok((SupplyHandle { id, key, effect }, capability))
    }

    fn retain_detached_supply_result(
        &self,
        owner: Owner,
        label: &str,
        result: &std::result::Result<(), String>,
    ) {
        let Err(error) = result else {
            return;
        };
        let Ok(fiber) = self.owner_fiber(owner) else {
            return;
        };
        let mut data = fiber.data.lock().expect("fiber state poisoned");
        if data.generation != owner.generation {
            return;
        }
        let Some(active) = data.active.as_mut() else {
            return;
        };
        let mut report = CleanupReport::default();
        report.push_bounded(
            label.to_owned(),
            error,
            self.inner.limits.payloads.maximum_diagnostic_entries,
            self.inner.limits.payloads.maximum_diagnostic_bytes,
        );
        active.retired_owned_report.extend_bounded(
            report,
            self.inner.limits.payloads.maximum_diagnostic_entries,
            self.inner.limits.payloads.maximum_diagnostic_bytes,
        );
    }

    async fn withdraw_supply(
        &self,
        owner: Owner,
        slot: &ServiceSlot,
        binding: &Arc<ProviderBinding>,
    ) -> std::result::Result<(), String> {
        let (tickets, should_spawn) = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let fiber = state.fibers.get(&owner.fiber);
            if let Some(fiber) = fiber {
                let mut data = fiber.data.lock().expect("fiber state poisoned");
                if data.generation == owner.generation
                    && let Some(active) = data.active.as_mut()
                    && active
                        .services
                        .get(slot)
                        .is_some_and(|current| Arc::ptr_eq(&current.binding, binding))
                {
                    active.services.remove(slot);
                }
            }
            let visibility = state
                .providers
                .get(slot)
                .filter(|current| Arc::ptr_eq(&current.binding, binding))
                .map(|current| current.visibility);
            if visibility.is_some() {
                state.providers.remove(slot);
                state.advance_revision();
            }
            if visibility == Some(SupplyVisibility::Active) {
                Self::request_withdrawals_locked(
                    &mut state,
                    std::slice::from_ref(slot),
                    &[],
                    Some(owner.fiber),
                )
            } else {
                (Vec::new(), false)
            }
        };
        if !tickets.is_empty() {
            self.start_reconciliation_requests(should_spawn);
            self.join_reconciliation_requests(tickets).await;
        }
        binding.lease.close();
        binding.lease.wait_drained().await;
        let endpoint = binding
            .endpoint
            .lock()
            .expect("service endpoint state poisoned")
            .take();
        if endpoint.is_some_and(drop_catching_unwind) {
            return Err("service endpoint destructor panicked".to_owned());
        }
        Ok(())
    }
}
