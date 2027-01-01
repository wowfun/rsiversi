#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use std::collections::hash_map::Entry;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SupplyVisibility {
    Loading,
    Active,
}

pub(super) struct SupplyEntry<B> {
    pub(super) binding: Arc<B>,
    pub(super) visibility: SupplyVisibility,
    _reservation: ResourceReservation,
}

impl<B> SupplyEntry<B> {
    // Only a vacant slot may consume service and undo capacity. Once the undo
    // is installed, linking the slot to its generation has no fallible steps.
    fn admit<T>(
        runtime: &Runtime,
        binding: &Arc<B>,
        active: &mut GenerationData,
        install: impl FnOnce(&mut GenerationData) -> Result<T>,
    ) -> Result<(Self, T)> {
        let reservation = runtime.inner.resources.services.try_reserve(1).ok_or(
            MetaError::CapacityExhausted {
                resource: "services",
            },
        )?;
        let undo = install(active)?;
        Ok((
            Self {
                binding: Arc::clone(binding),
                visibility: if active.published {
                    SupplyVisibility::Active
                } else {
                    SupplyVisibility::Loading
                },
                _reservation: reservation,
            },
            undo,
        ))
    }

    pub(super) fn withdraw<K>(
        entry: Entry<'_, K, Self>,
        binding: &Arc<B>,
    ) -> Option<SupplyVisibility> {
        let Entry::Occupied(entry) = entry else {
            return None;
        };
        Arc::ptr_eq(&entry.get().binding, binding).then(|| entry.remove().visibility)
    }

    pub(super) fn publish(&mut self, binding: &Arc<B>) {
        debug_assert_eq!(self.visibility, SupplyVisibility::Loading);
        debug_assert!(Arc::ptr_eq(&self.binding, binding));
        self.visibility = SupplyVisibility::Active;
    }
}

/// Cloneable generation-fenced ownership handle for one dynamic service supply.
#[derive(Clone)]
pub struct SupplyHandle {
    id: SupplyId,
    slot: Arc<ServiceSlot>,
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
    Local(Arc<LocalBinding>),
    Portable(Arc<ProviderBinding>),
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
        &self.slot.key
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
            .field("key", &self.slot.key)
            .finish_non_exhaustive()
    }
}

fn register_local<T>(
    runtime: &Runtime,
    providers: &mut HashMap<LocalSlot, SupplyEntry<LocalBinding>>,
    active: &mut GenerationData,
    binding: &Arc<LocalBinding>,
    install: impl FnOnce(&mut GenerationData) -> Result<T>,
) -> Result<T> {
    let Entry::Vacant(entry) = providers.entry(binding.slot) else {
        return Err(MetaError::DuplicateLocalProvider {
            contract: binding.key.into(),
        });
    };
    let (supply, undo) = SupplyEntry::admit(runtime, binding, active, install)?;
    active.local_services.push(Arc::clone(binding));
    entry.insert(supply);
    Ok(undo)
}

impl Runtime {
    pub(super) fn register_locals(
        &self,
        context: &Context,
        bindings: &[Arc<LocalBinding>],
    ) -> Result<()> {
        let owner = context
            .owner
            .expect("admitted Local services have an owner");
        let setup = context
            .setup_effect
            .as_ref()
            .expect("activation owns setup");
        let mut guard = self.inner.state.lock().expect("runtime state poisoned");
        let state = &mut *guard;
        let (_, mut data) = owner.live_in(&state.fibers)?;
        let active = data.active.as_mut().ok_or_else(|| owner.stale())?;
        let mut entries = setup.open_entries()?;
        if bindings.len() > 1 {
            active.local_services.reserve_exact(bindings.len());
            entries.reserve_storage(bindings.len());
            state.local_providers.reserve(bindings.len());
        }
        // No user code or service destructors run under these guards. The
        // caller retains every binding through success or partial failure.
        let before = active.local_services.len();
        let result = bindings.iter().try_for_each(|binding| {
            register_local(self, &mut state.local_providers, active, binding, |_| {
                entries.append_local(self, binding)
            })
        });
        let changed = active.local_services.len() != before;
        drop(entries);
        drop(data);
        if changed {
            state.advance_revision();
        }
        result
    }
}

impl Supplied {
    fn owner(&self) -> Owner {
        let (fiber, generation) = match self {
            Self::Local(binding) => binding.supply.owner(),
            Self::Portable(binding) => binding.supply.owner(),
        };
        Owner { fiber, generation }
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
        let owner = self.owner();
        let mut guard = runtime.inner.state.lock().expect("runtime state poisoned");
        let state = &mut *guard;
        let (_, mut data) = owner.live_in(&state.fibers)?;
        let active = data.active.as_mut().ok_or_else(|| owner.stale())?;
        let install = |active: &mut GenerationData| install(owner, active);
        let undo = match self {
            Self::Local(binding) => register_local(
                runtime,
                &mut state.local_providers,
                active,
                binding,
                install,
            )?,
            Self::Portable(binding) => {
                let slot = &binding.slot;
                let Entry::Vacant(entry) = state.providers.entry(Arc::clone(slot)) else {
                    return Err(MetaError::DuplicateProvider {
                        service: binding.slot.key.clone(),
                    });
                };
                let (supply, undo) = SupplyEntry::admit(runtime, binding, active, install)?;
                // Even a provider with no injections can receive a transferred capability.
                active.portable.get_or_insert_default();
                active
                    .services
                    .insert(Arc::clone(slot), Arc::clone(binding));
                entry.insert(supply);
                undo
            }
        };
        let published = active.published;
        drop(data);
        state.advance_revision();
        let wake = if published {
            match self {
                Self::Local(binding) => {
                    Runtime::request_appearances_locked(state, [], [&binding.slot], owner.fiber)
                }
                Self::Portable(binding) => Runtime::request_appearances_locked(
                    state,
                    [binding.slot.as_ref()],
                    [],
                    owner.fiber,
                ),
            }
        } else {
            SchedulerAction::None
        };
        drop(guard);
        runtime.start_reconciliation_requests(wake);
        Ok(undo)
    }

    pub(super) fn publish(self, context: &Context) -> Result<SupplyEffect> {
        let runtime = &context.runtime;
        let limits = &runtime.inner.limits.payloads;
        let label = self.cleanup_label();
        if let Some(setup) = context
            .setup_effect
            .as_ref()
            .filter(|setup| setup.is_open())
        {
            let disposal = Arc::new(SetupSupply {
                runtime: Arc::downgrade(&runtime.inner),
                supplied: self,
                maximum_diagnostic_entries: limits.maximum_diagnostic_entries,
                maximum_diagnostic_bytes: limits.maximum_diagnostic_bytes,
                withdrawal: SharedRun::default(),
            });
            let effect = disposal.supplied.register(runtime, |_, _| {
                setup.defer_owned(
                    runtime,
                    effects::EffectCleanup::SetupSupply(label, Arc::clone(&disposal)),
                )
            })?;
            return Ok(SupplyEffect::Setup { disposal, effect });
        }

        self.register(runtime, |owner, active| {
            if !active.published {
                return Err(owner.stale());
            }
            runtime
                .install_single_effect(
                    owner,
                    active,
                    Cow::Borrowed(label),
                    effects::EffectCleanup::ActiveSupply(self.clone()),
                )
                .map(SupplyEffect::Dynamic)
        })
    }

    // The generation withdrew its provisions and drained calls before retiring effects.
    // Endpoint destruction stays in the effect's original cleanup position.
    pub(super) fn retire(&self) -> std::result::Result<(), String> {
        match self {
            Self::Local(_) => Ok(()),
            Self::Portable(binding) => binding.release_endpoint(),
        }
    }

    pub(super) async fn withdraw(&self, runtime: &Runtime) -> std::result::Result<(), String> {
        let outcome = match self {
            Self::Local(binding) => {
                std::panic::AssertUnwindSafe(runtime.withdraw_local_supply(self.owner(), binding))
                    .catch_unwind()
                    .await
            }
            Self::Portable(binding) => {
                std::panic::AssertUnwindSafe(runtime.withdraw_supply(self.owner(), binding))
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
    pub(super) async fn run_from_effect(self: Arc<Self>) -> std::result::Result<(), String> {
        if self.withdrawal.try_start() {
            let result = self.supplied.retire();
            self.withdrawal.finish(result.clone());
            result
        } else {
            Box::pin(self.withdrawal.join()).await
        }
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
        key: &str,
        contract: &str,
        version: ContractVersion,
        endpoint: Arc<dyn ServiceEndpoint>,
        capture: bool,
    ) -> Result<(SupplyHandle, Option<Capability>)> {
        let payloads = &self.inner.limits.payloads;
        payloads.check_identifier("service", key.len())?;
        payloads.check_identifier("service contract", contract.len())?;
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
        let slot = Arc::new(context.scope.service_slot(key));
        let binding = Arc::new(ProviderBinding {
            supply: id,
            slot: Arc::clone(&slot),
            contract: ContractId::new(contract),
            version,
            endpoint: Mutex::new(Some(endpoint)),
            lease: Arc::new(AdmissionLease::default()),
        });

        let capability = if capture {
            let fiber = self.owner_fiber(owner)?;
            let issuer = {
                let mut data = owner.live_on(&fiber)?;
                let active = data.active.as_mut().expect("live Fiber has a generation");
                Arc::clone(&active.portable.get_or_insert_default().issuer)
            };
            Some(self.mint_capability(context, owner, issuer, Arc::clone(&binding))?)
        } else {
            None
        };
        let effect = Supplied::Portable(binding).publish(context)?;
        Ok((SupplyHandle { id, slot, effect }, capability))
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
        let Ok(mut data) = owner.generation_on(&fiber) else {
            return;
        };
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
        binding: &Arc<ProviderBinding>,
    ) -> std::result::Result<(), String> {
        let slot = &binding.slot;
        let (tickets, action) = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let fiber = state.fibers.get(&owner.fiber);
            if let Some(fiber) = fiber {
                let mut data = fiber.data.lock().expect("fiber state poisoned");
                if data.generation == owner.generation
                    && let Some(active) = data.active.as_mut()
                    && let std::collections::btree_map::Entry::Occupied(entry) =
                        active.services.entry(Arc::clone(slot))
                    && Arc::ptr_eq(entry.get(), binding)
                {
                    entry.remove();
                }
            }
            Self::request_withdrawals_locked(&mut state, [binding], &[], owner.fiber)
        };
        self.start_reconciliation_requests(action);
        self.join_reconciliation_requests(tickets).await;
        binding.lease.close();
        binding.lease.wait_drained().await;
        binding.release_endpoint()
    }
}

impl ProviderBinding {
    fn release_endpoint(&self) -> std::result::Result<(), String> {
        let endpoint = self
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
