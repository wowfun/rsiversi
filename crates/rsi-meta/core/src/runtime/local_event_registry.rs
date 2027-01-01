#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::composition_order::OrderView;
use super::ownership::{RegistrationEffect, RegistrationRemoval, RemovalAction};
use super::*;
use crate::Waterfall;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct LocalEventSlot {
    event: TypeId,
    isolation: LocalIsolationId,
}

pub(super) struct LocalListener {
    slot: LocalEventSlot,
    removal: Arc<RegistrationRemoval>,
    _reservation: ResourceReservation,
}

pub(super) type WithdrawnListener = (PositionedListener, Option<Arc<LocalEventBindings>>);

pub(super) struct PositionedListener {
    binding: Arc<LocalEventBinding>,
    position: ChildPosition,
    prepend: bool,
}

#[derive(Default)]
pub(super) struct LocalEventListeners {
    bindings: BTreeMap<EventListenerId, PositionedListener>,
    snapshot: Option<CachedListeners>,
}

struct CachedListeners {
    revision: Option<Arc<()>>,
    members: Arc<LocalEventBindings>,
}

pub(crate) struct LocalEventBindings {
    pub(crate) bindings: Vec<Arc<LocalEventBinding>>,
    runtime: Weak<RuntimeInner>,
}

impl Drop for LocalEventBindings {
    fn drop(&mut self) {
        while let Some(binding) = self.bindings.pop() {
            if drop_catching_unwind(binding)
                && let Some(inner) = self.runtime.upgrade()
            {
                Runtime { inner }.mark_terminal_owned("Local event listener destructor panicked");
            }
        }
    }
}

impl LocalEventListeners {
    fn insert(
        &mut self,
        id: EventListenerId,
        binding: Arc<LocalEventBinding>,
        position: ChildPosition,
        prepend: bool,
    ) {
        // Every old snapshot member remains in the registry here; releasing the
        // cached Arc cannot run a final plugin destructor under the registry lock.
        self.snapshot = None;
        self.bindings.insert(
            id,
            PositionedListener {
                binding,
                position,
                prepend,
            },
        );
    }

    fn remove(&mut self, id: EventListenerId) -> Option<WithdrawnListener> {
        let removed = self.bindings.remove(&id)?;
        Some((removed, self.snapshot.take().map(|cache| cache.members)))
    }

    fn snapshot(&mut self, runtime: &Runtime) -> Arc<LocalEventBindings> {
        if self.bindings.len() == 1 {
            let cache = self.snapshot.get_or_insert_with(|| {
                let (_, entry) = self.bindings.first_key_value().expect("one listener");
                CachedListeners {
                    revision: None,
                    members: runtime.local_event_bindings(vec![entry.binding.clone()]),
                }
            });
            return cache.members.clone();
        }
        runtime
            .inner
            .composition_order
            .snapshot(|order| self.ordered_snapshot(runtime, order))
    }

    fn ordered_snapshot(
        &mut self,
        runtime: &Runtime,
        order: &OrderView<'_>,
    ) -> Arc<LocalEventBindings> {
        if let Some(cache) = &self.snapshot
            && let Some(revision) = &cache.revision
            && Arc::ptr_eq(revision, order.revision())
        {
            return cache.members.clone();
        }
        let mut entries: Vec<_> = self
            .bindings
            .iter()
            .map(|(id, entry)| {
                (
                    entry.prepend,
                    order.key(&entry.position),
                    *id,
                    &entry.binding,
                )
            })
            .collect();
        entries.sort_unstable_by(|left, right| {
            right.0.cmp(&left.0).then_with(|| {
                let declaration = left.1.cmp(&right.1).then(left.2.cmp(&right.2));
                if left.0 {
                    declaration.reverse()
                } else {
                    declaration
                }
            })
        });
        // Membership changes clear the cache. A sibling reorder can leave
        // the relative order of all listeners in this slot unchanged.
        if let Some(cache) = &mut self.snapshot
            && entries
                .iter()
                .zip(&cache.members.bindings)
                .all(|((_, _, _, current), old)| Arc::ptr_eq(current, old))
        {
            cache.revision = Some(order.revision().clone());
            return cache.members.clone();
        }
        let bindings = entries
            .into_iter()
            .map(|(_, _, _, binding)| binding.clone())
            .collect();
        let members = runtime.local_event_bindings(bindings);
        self.snapshot = Some(CachedListeners {
            revision: Some(order.revision().clone()),
            members: members.clone(),
        });
        members
    }

    fn len(&self) -> usize {
        self.bindings.len()
    }
    fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }
}

/// Cloneable generation-owned handle for one exact typed Local listener.
#[derive(Clone)]
pub struct LocalEventHandle {
    id: EventListenerId,
    ownership: RegistrationOwnership,
}

impl LocalEventHandle {
    /// Returns the exact Runtime-local listener identity.
    pub fn id(&self) -> EventListenerId {
        self.id
    }

    /// Removes this exact listener once and joins its effect cleanup.
    pub async fn dispose(&self) -> CleanupReport {
        self.ownership.dispose().await
    }
}

impl fmt::Debug for LocalEventHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalEventHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Runtime {
    fn local_event_bindings(
        &self,
        bindings: Vec<Arc<LocalEventBinding>>,
    ) -> Arc<LocalEventBindings> {
        Arc::new(LocalEventBindings {
            bindings,
            runtime: Arc::downgrade(&self.inner),
        })
    }

    pub(super) fn add_local_listener<E, H>(
        &self,
        context: &Context,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent,
        H: ?Sized + Send + Sync + 'static,
    {
        let _runtime_admission = self.begin_admission()?;
        let owner = context.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot own a Local listener".to_owned())
        })?;
        let id = EventListenerId(
            self.inner
                .next_listener
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                    value.checked_add(1)
                })
                .map_err(|_| MetaError::CapacityExhausted {
                    resource: "event listener identities",
                })?
                + 1,
        );
        let cleanup_label = Cow::Borrowed("remove Local event listener");
        let removal = RegistrationRemoval::new(
            self,
            owner,
            RemovalAction::Listener(id),
            cleanup_label.clone(),
        );
        let cleanup = effects::EffectCleanup::Registration(Arc::clone(&removal));
        let effect = if let Some(setup) = context.setup_effect.as_ref().filter(|s| s.is_open()) {
            RegistrationEffect::Setup(setup.defer_owned(self, cleanup)?)
        } else {
            RegistrationEffect::Dynamic(self.defer_active(owner, cleanup_label, cleanup)?)
        };
        let ownership = RegistrationOwnership::new(Arc::clone(&removal), effect);
        // Only once listeners need a removal claim. Its weak Runtime link
        // prevents a registry -> binding -> effect -> Runtime cycle.
        let once = options.once.then(|| Box::new(ownership.registry_clone()));
        let binding = Arc::new(LocalEventBinding::new(id, handler, once));
        let slot = LocalEventSlot {
            event: TypeId::of::<E>(),
            isolation: context.scope.event_isolation(TypeId::of::<E>()),
        };
        let maximum_slot_listeners = (TypeId::of::<E::Mode>() == TypeId::of::<Waterfall>())
            .then_some(
                self.inner
                    .limits
                    .topology
                    .maximum_waterfall_listeners_per_slot,
            );
        let publication = self.register_local_listener_entry(
            removal,
            id,
            slot,
            binding,
            options.prepend,
            maximum_slot_listeners,
        );
        if let Err(error) = publication {
            ownership.retire();
            return Err(error);
        }
        Ok(LocalEventHandle { id, ownership })
    }

    fn register_local_listener_entry(
        &self,
        removal: Arc<RegistrationRemoval>,
        id: EventListenerId,
        slot: LocalEventSlot,
        binding: Arc<LocalEventBinding>,
        prepend: bool,
        maximum_slot_listeners: Option<usize>,
    ) -> Result<()> {
        let mut state = self.inner.state.lock().expect("runtime state poisoned");
        let state = &mut *state;
        let owner = removal.owner();
        let (_, mut data) = owner.live_in(&state.fibers)?;
        let position = data
            .position
            .as_ref()
            .expect("live Fiber occupies a position")
            .position();
        let active = data.active.as_mut().ok_or(MetaError::StaleContext {
            fiber: owner.fiber,
            generation: owner.generation,
        })?;
        if maximum_slot_listeners.is_some_and(|maximum| {
            rsi_counters::observe!(Budgets);
            state
                .local_listeners
                .get(&slot)
                .is_some_and(|listeners| listeners.len() >= maximum)
        }) {
            return Err(MetaError::CapacityExhausted {
                resource: "Waterfall listeners in one event slot",
            });
        }
        let reservation =
            self.inner
                .resources
                .listeners
                .try_reserve(1)
                .ok_or(MetaError::CapacityExhausted {
                    resource: "event listeners",
                })?;
        let listeners = state.local_listeners.entry(slot).or_default();
        listeners.insert(id, binding, position, prepend);
        active.local_listeners.insert(
            id,
            LocalListener {
                slot,
                removal,
                _reservation: reservation,
            },
        );
        drop(data);
        state.advance_revision();
        Ok(())
    }

    pub(super) fn snapshot_local_event<E: LocalEvent>(
        &self,
        context: &Context,
    ) -> Result<LocalEventSnapshot> {
        let _runtime_admission = self.begin_admission()?;
        let slot = LocalEventSlot {
            event: TypeId::of::<E>(),
            isolation: context.scope.event_isolation(TypeId::of::<E>()),
        };
        let bindings = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            if let Some(owner) = context.owner {
                drop(owner.live_in(&state.fibers)?);
            }
            state
                .local_listeners
                .get_mut(&slot)
                .map(|listeners| listeners.snapshot(self))
        };
        Ok(LocalEventSnapshot::new(self.clone(), bindings))
    }

    pub(super) fn withdraw_local_listeners(&self, fiber: &Fiber) {
        let withdrawn = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let entries = {
                let mut data = fiber.data.lock().expect("fiber state poisoned");
                let active = data.active.as_mut().expect("cleanup owns the generation");
                std::mem::take(&mut active.local_listeners)
            };
            if entries.is_empty() {
                return;
            }
            let mut withdrawn = Vec::with_capacity(entries.len());
            for (id, listener) in entries {
                listener.removal.claim_withdrawal();
                withdrawn.push((listener.removal, state.withdraw_binding(listener.slot, id)));
            }
            state.advance_revision();
            withdrawn
        };
        for (removal, binding) in withdrawn {
            removal.finish_listener(None, Some(binding));
        }
    }
}

impl RuntimeState {
    pub(super) fn remove_local_listener_entry(
        &mut self,
        owner: Owner,
        id: EventListenerId,
    ) -> Option<WithdrawnListener> {
        let fiber = owner.registered(&self.fibers).ok()?;
        let mut data = owner.generation_on(fiber).ok()?;
        let registration = data.active.as_mut()?.local_listeners.remove(&id)?;
        drop(data);
        let withdrawn = self.withdraw_binding(registration.slot, id);
        self.advance_revision();
        Some(withdrawn)
    }

    fn withdraw_binding(&mut self, slot: LocalEventSlot, id: EventListenerId) -> WithdrawnListener {
        let listeners = self
            .local_listeners
            .get_mut(&slot)
            .expect("Local listener identity retains its exact slot");
        let removed = listeners
            .remove(id)
            .expect("Local listener identity retains its exact binding");
        if listeners.is_empty() {
            self.local_listeners.remove(&slot);
        }
        removed
    }
}
