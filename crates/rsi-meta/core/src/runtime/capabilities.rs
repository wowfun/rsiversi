#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

pub(crate) struct CapabilityEntry {
    owner: Owner,
    pub(crate) binding: Arc<ProviderBinding>,
    issuer: Arc<AdmissionLease>,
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
        if self.issuer.is_closed() {
            Err(MetaError::StaleCapability)
        } else {
            Ok(())
        }
    }

    pub(super) fn acquire_use(self: &Arc<Self>) -> Result<CapabilityUse> {
        if !self.issuer.try_acquire() {
            return Err(MetaError::StaleCapability);
        }
        Ok(CapabilityUse(Arc::clone(self)))
    }
}

pub(crate) struct CapabilityUse(Arc<CapabilityEntry>);

impl Drop for CapabilityUse {
    fn drop(&mut self) {
        self.0.issuer.release();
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
    pub(super) fn mint_capability(
        &self,
        context: &Context,
        owner: Owner,
        issuer: Arc<AdmissionLease>,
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
        if issuer.is_closed() {
            return Err(owner.stale());
        }
        let entry = Arc::new(CapabilityEntry {
            owner,
            binding,
            issuer,
            _reservation: reservation,
        });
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
            owner: Owner {
                fiber: FiberId(2),
                generation: FiberGeneration(2),
            },
            binding,
            issuer: Arc::new(AdmissionLease::default()),
            _reservation: reservation,
        });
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
    fn mint_racing_with_a_closed_generation_releases_capacity() {
        let executor = tokio::runtime::Runtime::new().unwrap();
        let _entered = executor.enter();
        let (runtime, entry) = occupied_entry();
        let owner = entry.owner;
        entry.issuer.close();
        let result = runtime.mint_capability(
            &runtime.root(),
            owner,
            Arc::clone(&entry.issuer),
            Arc::clone(&entry.binding),
        );
        assert_eq!(result.unwrap_err(), owner.stale());
        assert_eq!(runtime.resource_snapshot().capability_entries.current, 1);
    }
}
