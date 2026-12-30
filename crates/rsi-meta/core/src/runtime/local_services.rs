#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::supplies::{Supplied, SupplyEffect};
use super::*;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct LocalSlot {
    pub(super) contract: TypeId,
    pub(super) isolation: LocalIsolationId,
}

/// Coalesced Active supply changes for one Local contract and isolation.
#[derive(Debug)]
pub struct LocalChanges {
    // Drop the receiver first so the last subscriber reclaims the slot.
    changes: watch::Receiver<()>,
    _interest: LocalInterest,
}

#[derive(Debug)]
struct LocalInterest {
    runtime: Weak<RuntimeInner>,
    slot: LocalSlot,
}

impl Drop for LocalInterest {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.upgrade() {
            let mut state = runtime
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let std::collections::hash_map::Entry::Occupied(entry) =
                state.local_changes.entry(self.slot)
                && entry.get().receiver_count() == 0
            {
                entry.remove();
            }
        }
    }
}

impl LocalChanges {
    /// Waits for publication or withdrawal. An error means the Runtime was dropped.
    pub async fn changed(&mut self) -> std::result::Result<(), watch::error::RecvError> {
        self.changes.changed().await
    }
}

impl Context {
    /// Watches this scope's Active supply, including a currently absent one.
    /// Subscribe before [lookup](Self::lookup_local) and repeat the lookup after
    /// each invalidation. This creates no dependency edge and retains no services.
    pub fn subscribe_local<C: LocalContract>(&self) -> LocalChanges {
        let slot = self.scope.local_slot(TypeId::of::<C>());
        let runtime = &self.runtime.inner;
        let mut state = runtime.state.lock().expect("runtime state poisoned");
        let changes = state
            .local_changes
            .entry(slot)
            .or_insert_with(|| watch::Sender::new(()))
            .subscribe();
        LocalChanges {
            changes,
            _interest: LocalInterest {
                runtime: Arc::downgrade(runtime),
                slot,
            },
        }
    }
}

impl RuntimeState {
    pub(super) fn notify_local(&self, slot: &LocalSlot) {
        if let Some(changes) = self.local_changes.get(slot) {
            changes.send_replace(());
        }
    }
}

/// A Local service paired with its nominal contract before setup.
#[derive(Debug)]
pub struct LocalService {
    key: &'static str,
    contract: TypeId,
    value: Box<dyn Any + Send + Sync>,
}

impl LocalService {
    /// Keeps the original object for [`ActivationPlan::provide_locals`].
    pub fn new<C: LocalContract>(service: Arc<C::Service>) -> Self {
        Self {
            key: C::KEY,
            contract: TypeId::of::<C>(),
            value: Box::new(service),
        }
    }
}

pub(super) struct LocalBinding {
    pub(super) supply: LocalSupplyId,
    pub(super) key: &'static str,
    pub(super) slot: LocalSlot,
    value: Box<dyn Any + Send + Sync>,
}

impl LocalBinding {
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
        self.provide_locals([LocalService::new::<C>(service)])
    }

    /// Installs generation services in order under one setup guard.
    /// A later conflict leaves earlier registrations in the transaction.
    /// Propagate the error to roll back the activation.
    pub fn provide_locals<const N: usize>(&self, services: [LocalService; N]) -> Result<()> {
        let context = self.context();
        let runtime = &context.runtime;
        let (_admission, bindings) = runtime.admit_locals(context, services)?;
        runtime.register_locals(context, &bindings)
    }
}

impl Runtime {
    fn admit_locals<const N: usize>(
        &self,
        context: &Context,
        services: [LocalService; N],
    ) -> Result<(
        crate::service::LeaseGuard<&AdmissionLease>,
        [Arc<LocalBinding>; N],
    )> {
        for service in &services {
            self.inner
                .limits
                .payloads
                .check_identifier("Local contract", service.key.len())?;
        }
        let admission = self.begin_admission()?;
        let owner = context.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot provide a Local service".to_owned())
        })?;
        let mut token = self
            .inner
            .next_local_supply
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(N as u64)
            })
            .map_err(|_| MetaError::CapacityExhausted {
                resource: "Local supply identities",
            })?;
        let bindings = services.map(|service| {
            token += 1;
            Arc::new(LocalBinding {
                supply: LocalSupplyId::new(owner.fiber, owner.generation, token),
                key: service.key,
                slot: context.scope.local_slot(service.contract),
                value: service.value,
            })
        });
        Ok((admission, bindings))
    }

    pub(super) fn provide_local<C: LocalContract>(
        &self,
        context: &Context,
        service: Arc<C::Service>,
    ) -> Result<LocalSupplyHandle> {
        let (_admission, [binding]) =
            self.admit_locals(context, [LocalService::new::<C>(service)])?;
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
        let (tickets, action) = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            if let Some(fiber) = state.fibers.get(&owner.fiber) {
                let mut data = fiber.data.lock().expect("fiber state poisoned");
                if let Some(active) = data.active.as_mut()
                    && let Some(index) = active
                        .local_services
                        .iter()
                        .position(|service| Arc::ptr_eq(service, binding))
                {
                    active.local_services.remove(index);
                }
            }
            Self::request_withdrawals_locked(
                &mut state,
                [],
                std::slice::from_ref(binding),
                owner.fiber,
            )
        };
        self.start_reconciliation_requests(action);
        self.join_reconciliation_requests(tickets).await;
        Ok(())
    }
}
