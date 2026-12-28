#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use std::collections::BTreeMap;

/// The generation takes the table once to close admission on every live entry.
#[derive(Debug)]
pub(crate) struct GenerationCapabilitySet {
    entries: Mutex<Option<BTreeMap<u64, Weak<CapabilityEntry>>>>,
}

impl GenerationCapabilitySet {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(Some(BTreeMap::new())),
        })
    }

    fn register(&self, entry: &Arc<CapabilityEntry>) -> Result<()> {
        let mut entries = self
            .entries
            .lock()
            .expect("generation capability set poisoned");
        let entries = entries.as_mut().ok_or_else(|| entry.owner.stale())?;
        entries.insert(entry.id, Arc::downgrade(entry));
        Ok(())
    }

    fn unregister(&self, id: u64) {
        if let Some(entries) = self
            .entries
            .lock()
            .expect("generation capability set poisoned")
            .as_mut()
        {
            entries.remove(&id);
        }
    }

    pub(super) async fn revoke(&self) {
        let entries = self
            .entries
            .lock()
            .expect("generation capability set poisoned")
            .take()
            .expect("the generation owns one revocation");
        let mut draining = Vec::new();
        for entry in entries.into_values().filter_map(|entry| entry.upgrade()) {
            if entry.admission.close() {
                draining.push(entry);
            }
        }
        // Existing drivers own their use through completion. Close all entries
        // before joining any of them, so none can admit another call.
        for entry in draining {
            entry.admission.wait_drained().await;
        }
    }
}

pub(crate) struct CapabilityEntry {
    id: u64,
    owner: Owner,
    pub(crate) binding: Arc<ProviderBinding>,
    admission: AdmissionLease,
    generation: Weak<GenerationCapabilitySet>,
    _reservation: ResourceReservation,
}

#[derive(Clone)]
struct DetachedHolder {
    runtime: Weak<RuntimeInner>,
    owner: Option<Owner>,
    scope: ContextScope,
}

/// Capability possession that does not keep its holder Runtime alive.
#[derive(Clone)]
pub struct DetachedCapability {
    holder: DetachedHolder,
    entry: Arc<CapabilityEntry>,
}

impl DetachedCapability {
    /// Reconstructs the exact original holder while its Runtime still exists.
    pub fn upgrade(&self) -> Result<Capability> {
        self.entry.validate_transfer()?;
        let inner = self
            .holder
            .runtime
            .upgrade()
            .ok_or(MetaError::StaleCapability)?;
        Ok(Capability {
            holder: Context {
                runtime: Runtime { inner },
                owner: self.holder.owner,
                setup_effect: None,
                child_position: None,
                scope: self.holder.scope.clone(),
            },
            entry: Arc::clone(&self.entry),
        })
    }
}

impl fmt::Debug for DetachedCapability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DetachedCapability")
            .field("key", &self.entry.binding.key)
            .field("contract", &self.entry.binding.contract)
            .field("version", &self.entry.binding.version)
            .field(
                "provider",
                &(self.entry.binding.provider, self.entry.binding.generation),
            )
            .finish_non_exhaustive()
    }
}

impl Capability {
    /// Consumes this handle without retaining its holder Runtime lifetime.
    pub fn detach(self) -> DetachedCapability {
        let Self { holder, entry } = self;
        DetachedCapability {
            holder: DetachedHolder {
                runtime: Arc::downgrade(&holder.runtime.inner),
                owner: holder.owner,
                scope: holder.scope,
            },
            entry,
        }
    }
}

impl fmt::Debug for CapabilityEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapabilityEntry")
            .field("owner", &self.owner)
            .field("provider", &self.binding.provider)
            .field("generation", &self.binding.generation)
            .finish_non_exhaustive()
    }
}

impl CapabilityEntry {
    pub(crate) fn validate_transfer(&self) -> Result<()> {
        if self.admission.is_closed() {
            Err(MetaError::StaleCapability)
        } else {
            Ok(())
        }
    }

    pub(super) fn acquire_use(self: &Arc<Self>) -> Result<CapabilityUse> {
        if !self.admission.try_acquire() {
            return Err(MetaError::StaleCapability);
        }
        Ok(CapabilityUse(Arc::clone(self)))
    }
}

impl Drop for CapabilityEntry {
    fn drop(&mut self) {
        if !self.admission.is_closed()
            && let Some(generation) = self.generation.upgrade()
        {
            generation.unregister(self.id);
        }
    }
}

pub(crate) struct CapabilityUse(Arc<CapabilityEntry>);

impl Drop for CapabilityUse {
    fn drop(&mut self) {
        self.0.admission.release();
    }
}

impl fmt::Debug for CapabilityUse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapabilityUse")
            .finish_non_exhaustive()
    }
}

impl Runtime {
    fn next_capability_entry_id(&self) -> Result<u64> {
        self.inner
            .next_capability_entry
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map(|previous| previous + 1)
            .map_err(|_| {
                self.inner.resources.capability_entries.record_rejection();
                MetaError::CapacityExhausted {
                    resource: "capability entry identities",
                }
            })
    }

    pub(super) fn mint_capability(
        &self,
        context: &Context,
        owner: Owner,
        generation: &Arc<GenerationCapabilitySet>,
        binding: Arc<ProviderBinding>,
    ) -> Result<Capability> {
        let reservation = self
            .inner
            .resources
            .capability_entries
            .try_reserve(1)
            .ok_or(MetaError::CapacityExhausted {
                resource: "capability entries",
            })?;
        let id = self.next_capability_entry_id()?;
        let entry = Arc::new(CapabilityEntry {
            id,
            owner,
            binding,
            admission: AdmissionLease::default(),
            generation: Arc::downgrade(generation),
            _reservation: reservation,
        });
        generation.register(&entry)?;
        Ok(Capability {
            holder: context.clone(),
            entry,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occupied_entry() -> (Runtime, Arc<CapabilityEntry>) {
        let runtime = Runtime::default();
        let generation = GenerationCapabilitySet::new();
        let binding = Arc::new(ProviderBinding {
            supply: SupplyId::new(FiberId(1), FiberGeneration(1), 1),
            key: ServiceKey::new("direct-entry-test"),
            contract: ContractId::new("test.direct-entry"),
            version: ContractVersion(1),
            provider: FiberId(1),
            generation: FiberGeneration(1),
            endpoint: Mutex::new(None),
            lease: Arc::new(AdmissionLease::default()),
        });
        let reservation = runtime
            .inner
            .resources
            .capability_entries
            .try_reserve(1)
            .unwrap();
        let entry = Arc::new(CapabilityEntry {
            id: 1,
            owner: Owner {
                fiber: FiberId(2),
                generation: FiberGeneration(2),
            },
            binding,
            admission: AdmissionLease::default(),
            generation: Arc::downgrade(&generation),
            _reservation: reservation,
        });
        generation.register(&entry).unwrap();
        (runtime, entry)
    }

    #[test]
    fn detached_capability_does_not_retain_its_runtime() {
        let executor = tokio::runtime::Runtime::new().unwrap();
        let _entered = executor.enter();
        let (runtime, entry) = occupied_entry();
        let weak_runtime = Arc::downgrade(&runtime.inner);
        let capability = Capability {
            holder: runtime.root(),
            entry,
        };
        let detached = capability.detach();
        assert_eq!(runtime.resource_snapshot().capability_entries.current, 1);

        drop(runtime);
        assert!(weak_runtime.upgrade().is_none());
        assert_eq!(detached.upgrade().unwrap_err(), MetaError::StaleCapability);
    }

    #[test]
    fn capability_entry_identity_exhaustion_fails_closed() {
        let executor = tokio::runtime::Runtime::new().unwrap();
        let _entered = executor.enter();
        let runtime = Runtime::default();
        runtime
            .inner
            .next_capability_entry
            .store(u64::MAX, Ordering::Release);

        assert_eq!(
            runtime.next_capability_entry_id(),
            Err(MetaError::CapacityExhausted {
                resource: "capability entry identities",
            }),
        );
        assert_eq!(runtime.resource_snapshot().capability_entries.rejected, 1);
    }
}
