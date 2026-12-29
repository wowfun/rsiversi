use super::{
    ContextScope, IsolationId, LocalIsolationId, LocalSlot, MetaError, Result, RuntimeLimits,
    ServiceKey, ServiceSlot, TypeId,
};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(super) struct IsolationUsage {
    entries: usize,
    bytes: usize,
}

impl IsolationUsage {
    pub(super) fn select<K, I>(
        &mut self,
        lane: &mut Option<Arc<BTreeMap<K::Owned, I>>>,
        key: &K,
        isolation: I,
        key_bytes: usize,
        limits: &RuntimeLimits,
    ) -> Result<()>
    where
        K: Ord + ToOwned + ?Sized,
        K::Owned: Ord + Clone,
        I: Eq + Copy,
    {
        rsi_counters::observe!(Budgets);
        if key_bytes > limits.payloads.maximum_identifier_bytes {
            return Err(MetaError::InvalidInput(
                "isolation identifier exceeds the configured byte limit".to_owned(),
            ));
        }
        if let Some(lane) = lane
            && let Some(current) = lane.get(key)
        {
            if *current != isolation {
                *Arc::make_mut(lane).get_mut(key).expect("selected key") = isolation;
            }
            return Ok(());
        }
        rsi_counters::observe!(Budgets);
        if self.entries >= limits.topology.maximum_context_entries {
            return Err(MetaError::CapacityExhausted {
                resource: "context entries",
            });
        }
        rsi_counters::observe!(Budgets);
        let maximum = limits.payloads.maximum_context_bytes;
        let added = key_bytes + std::mem::size_of::<I>();
        if added > maximum - self.bytes {
            return Err(MetaError::PayloadTooLarge { maximum });
        }
        self.entries += 1;
        self.bytes += added;
        Arc::make_mut(lane.get_or_insert_with(Arc::default)).insert(key.to_owned(), isolation);
        Ok(())
    }
}

impl ContextScope {
    pub(super) fn service_isolation(&self, key: &str) -> IsolationId {
        self.isolation
            .as_ref()
            .and_then(|lane| lane.get(key))
            .copied()
            .unwrap_or(IsolationId(0))
    }

    pub(super) fn service_slot(&self, key: impl AsRef<str>) -> ServiceSlot {
        let key = key.as_ref();
        ServiceSlot {
            key: ServiceKey::new(key),
            isolation: self.service_isolation(key),
        }
    }

    pub(super) fn local_slot(&self, contract: TypeId) -> LocalSlot {
        LocalSlot {
            contract,
            isolation: self
                .local_isolation
                .as_ref()
                .and_then(|lane| lane.get(&contract))
                .copied()
                .unwrap_or(LocalIsolationId(0)),
        }
    }

    pub(super) fn event_isolation(&self, event: TypeId) -> LocalIsolationId {
        self.event_isolation
            .as_ref()
            .and_then(|lane| lane.get(&event))
            .copied()
            .unwrap_or(LocalIsolationId(0))
    }
}
