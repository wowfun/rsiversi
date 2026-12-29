#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::supplies::{Supplied, SupplyEffect};
use super::*;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct LocalSlot {
    pub(super) contract: TypeId,
    pub(super) isolation: LocalIsolationId,
}

pub(super) struct LocalBinding {
    pub(super) supply: LocalSupplyId,
    pub(super) key: &'static str,
    pub(super) slot: LocalSlot,
    value: Box<dyn Any + Send + Sync>,
}

impl LocalBinding {
    fn new<C: LocalContract>(
        supply: LocalSupplyId,
        scope: &ContextScope,
        service: Arc<C::Service>,
    ) -> Self {
        Self {
            supply,
            key: C::KEY,
            slot: scope.local_slot(TypeId::of::<C>()),
            value: Box::new(service),
        }
    }

    fn service<C: LocalContract>(&self) -> Arc<C::Service> {
        Arc::clone(
            self.value
                .downcast_ref::<Arc<C::Service>>()
                .expect("a Local binding is retrieved only by its nominal marker TypeId"),
        )
    }
}

/// Sorted by the nominal marker for lookup from the plan and inspection.
#[derive(Clone, Default)]
pub(crate) struct LocalBindings(Arc<[Arc<LocalBinding>]>);

impl LocalBindings {
    pub(super) fn selected(bindings: &mut [&Arc<LocalBinding>]) -> Self {
        if bindings.is_empty() {
            return Self::default();
        }
        bindings.sort_unstable_by_key(|binding| binding.slot.contract);
        Self(bindings.iter().copied().cloned().collect())
    }

    pub(super) fn get(&self, contract: TypeId) -> Option<&LocalBinding> {
        let index = self
            .0
            .binary_search_by_key(&contract, |b| b.slot.contract)
            .ok()?;
        Some(&self.0[index])
    }

    pub(crate) fn service<C: LocalContract>(&self) -> Option<Arc<C::Service>> {
        self.get(TypeId::of::<C>()).map(LocalBinding::service::<C>)
    }

    pub(super) fn remain_active(&self, state: &RuntimeState) -> bool {
        self.0.iter().all(|binding| {
            state
                .local_providers
                .get(&binding.slot)
                .is_some_and(|entry| {
                    entry.visibility == SupplyVisibility::Active
                        && Arc::ptr_eq(&entry.binding, binding)
                })
        })
    }
}

impl fmt::Debug for LocalBindings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(self.0.iter().map(|b| b.slot.contract))
            .finish()
    }
}

/// Cloneable generation-owned handle for one exact Local service supply.
#[derive(Clone)]
pub struct LocalSupplyHandle {
    id: LocalSupplyId,
    key: &'static str,
    effect: SupplyEffect,
}

impl LocalSupplyHandle {
    /// Returns the exact non-repeating Local supply identity.
    pub fn id(&self) -> LocalSupplyId {
        self.id
    }

    /// Returns the stable Host/Profile key of the supplied Local contract.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// Withdraws this exact supply and joins hard-dependent convergence.
    ///
    /// Escaped `Arc`s remain ordinary Rust values and are deliberately not
    /// drained or revoked by this operation.
    pub async fn dispose(&self) -> CleanupReport {
        self.effect.dispose().await
    }
}

impl fmt::Debug for LocalSupplyHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalSupplyHandle")
            .field("id", &self.id)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl ActivationPlan {
    /// Installs a Local service for this generation during setup.
    /// Use [`Context::provide_local`] to retain a handle for early withdrawal.
    pub fn provide_local<C: LocalContract>(&self, service: Arc<C::Service>) -> Result<()> {
        let context = self.context();
        let runtime = &context.runtime;
        let (_admission, binding) = runtime.admit_local::<C>(context, service)?;
        let setup = context
            .setup_effect
            .as_ref()
            .expect("activation owns setup");
        Supplied::Local(Arc::clone(&binding)).register(runtime, |_, _| {
            setup.append(runtime, effects::EffectCleanup::LocalSupply(binding))?;
            Ok(())
        })
    }
}

impl Runtime {
    fn admit_local<C: LocalContract>(
        &self,
        context: &Context,
        service: Arc<C::Service>,
    ) -> Result<(
        crate::service::LeaseGuard<&AdmissionLease>,
        Arc<LocalBinding>,
    )> {
        self.inner
            .limits
            .payloads
            .check_identifier("Local contract", C::KEY.len())?;
        let admission = self.begin_admission()?;
        let owner = context.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot provide a Local service".to_owned())
        })?;
        let token = self
            .inner
            .next_local_supply
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| MetaError::CapacityExhausted {
                resource: "Local supply identities",
            })?
            + 1;
        let id = LocalSupplyId::new(owner.fiber, owner.generation, token);
        let binding = Arc::new(LocalBinding::new::<C>(id, &context.scope, service));
        Ok((admission, binding))
    }

    pub(super) fn provide_local<C: LocalContract>(
        &self,
        context: &Context,
        service: Arc<C::Service>,
    ) -> Result<LocalSupplyHandle> {
        let (_admission, binding) = self.admit_local::<C>(context, service)?;
        let id = binding.supply;
        let effect = Supplied::Local(binding).publish(context)?;
        Ok(LocalSupplyHandle {
            id,
            key: C::KEY,
            effect,
        })
    }

    pub(super) fn lookup_local<C: LocalContract>(
        &self,
        context: &Context,
    ) -> Option<Arc<C::Service>> {
        let slot = context.scope.local_slot(TypeId::of::<C>());
        let state = self.inner.state.lock().expect("runtime state poisoned");
        let entry = state.local_providers.get(&slot)?;
        if let Some(setup) = &context.setup_effect {
            setup.live_generation()?;
        } else if let Some(owner) = context.owner {
            drop(owner.live_in(&state.fibers).ok()?);
        }
        let visible = entry.visibility == SupplyVisibility::Active
            || context.owner.is_some_and(|owner| {
                (owner.fiber, owner.generation) == entry.binding.supply.owner()
            });
        visible.then(|| entry.binding.service::<C>())
    }

    pub(super) async fn withdraw_local_supply(
        &self,
        owner: Owner,
        binding: &Arc<LocalBinding>,
    ) -> std::result::Result<(), String> {
        let slot = binding.slot;
        let (tickets, action) = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            if let Some(fiber) = state.fibers.get(&owner.fiber) {
                let mut data = fiber.data.lock().expect("fiber state poisoned");
                if data.generation == owner.generation
                    && let Some(active) = data.active.as_mut()
                    && active
                        .local_services
                        .get(&slot)
                        .is_some_and(|current| Arc::ptr_eq(current, binding))
                {
                    active.local_services.remove(&slot);
                }
            }
            let visibility = state
                .local_providers
                .get(&slot)
                .filter(|current| Arc::ptr_eq(&current.binding, binding))
                .map(|current| current.visibility);
            if visibility.is_some() {
                state.local_providers.remove(&slot);
                state.advance_revision();
            }
            if visibility == Some(SupplyVisibility::Active) {
                Self::request_withdrawals_locked(
                    &mut state,
                    &[],
                    std::slice::from_ref(&slot),
                    Some(owner.fiber),
                )
            } else {
                (Vec::new(), SchedulerAction::None)
            }
        };
        self.start_reconciliation_requests(action);
        self.join_reconciliation_requests(tickets).await;
        Ok(())
    }
}
