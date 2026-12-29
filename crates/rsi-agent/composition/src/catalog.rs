use crate::{MAXIMUM_CATALOG_FACTORIES, MAXIMUM_CATALOG_KEY_BYTES, MAXIMUM_CATALOG_MARKERS};
use rsi_meta::{FactoryIdentity, PluginId, ResolvedFactory};
use rsi_meta_profile::{ProfileError, ProfileResolver};
use sha2::{Digest, Sha256};
use std::any::TypeId;
use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Frozen Agent-only allowlist of exact resolved contribution factories.
#[derive(Clone)]
pub struct AgentContributionCatalog {
    factories: BTreeMap<PluginId, ResolvedFactory>,
    local_contracts: BTreeMap<&'static str, TypeId>,
    local_isolations: BTreeSet<&'static str>,
    local_events: BTreeMap<&'static str, TypeId>,
    portable_isolations: BTreeSet<String>,
}

fn plugin_id(factory: &ResolvedFactory) -> &PluginId {
    match factory.identity() {
        FactoryIdentity::Linked { plugin, .. } | FactoryIdentity::Native { plugin, .. } => plugin,
    }
}

impl AgentContributionCatalog {
    pub(crate) fn replacing(
        &self,
        replacements: impl IntoIterator<Item = ResolvedFactory>,
    ) -> rsi_meta_profile::Result<Self> {
        let mut derived = self.clone();
        let mut seen = BTreeSet::new();
        for factory in replacements {
            let plugin = plugin_id(&factory).clone();
            if !seen.insert(plugin.clone()) {
                return Err(ProfileError::InvalidProgram(
                    "duplicate private factory identity".into(),
                ));
            }
            if !derived.factories.contains_key(&plugin)
                && rsi_counters::observe!(
                    Budgets,
                    derived.factories.len() == MAXIMUM_CATALOG_FACTORIES
                )
            {
                return Err(ProfileError::CapacityExceeded {
                    resource: "Agent catalog factories",
                    maximum: MAXIMUM_CATALOG_FACTORIES,
                });
            }
            derived.factories.insert(plugin, factory);
        }
        Ok(derived)
    }
    /// Freezes exact executable identities selected by the application.
    ///
    /// Duplicate plugin identities are rejected rather than resolved by input
    /// order.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError::InvalidProgram`] when the input repeats one
    /// plugin identity, or [`ProfileError::CapacityExceeded`] above the factory bound.
    pub fn new(
        factories: impl IntoIterator<Item = ResolvedFactory>,
    ) -> rsi_meta_profile::Result<Self> {
        let mut by_plugin = BTreeMap::new();
        for factory in factories {
            if rsi_counters::observe!(Budgets, by_plugin.len() >= MAXIMUM_CATALOG_FACTORIES) {
                return Err(ProfileError::CapacityExceeded {
                    resource: "Agent catalog factories",
                    maximum: MAXIMUM_CATALOG_FACTORIES,
                });
            }
            match by_plugin.entry(plugin_id(&factory).clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(factory);
                }
                Entry::Occupied(entry) => {
                    return Err(ProfileError::InvalidProgram(format!(
                        "Agent contribution factory `{}` appears more than once",
                        entry.key()
                    )));
                }
            }
        }
        Ok(Self {
            factories: by_plugin,
            local_contracts: BTreeMap::new(),
            local_isolations: BTreeSet::new(),
            local_events: BTreeMap::new(),
            portable_isolations: BTreeSet::new(),
        })
    }

    /// Selects a Local marker before transferring this catalog into a factory.
    ///
    /// # Errors
    /// Rejects another nominal marker at the same key or the per-lane capacity limit.
    pub fn register_local_contract<C: rsi_meta::LocalContract>(
        &mut self,
    ) -> rsi_meta_profile::Result<()> {
        register_marker(&mut self.local_contracts, C::KEY, TypeId::of::<C>())
    }

    /// Registers a generation-owned Local provider with a fresh mapping per build.
    ///
    /// # Errors
    /// Uses the nominal marker's conflict and capacity checks.
    pub fn isolate_local_contract<C: rsi_meta::LocalContract>(
        &mut self,
    ) -> rsi_meta_profile::Result<()> {
        self.register_local_contract::<C>()?;
        self.local_isolations.insert(C::KEY);
        Ok(())
    }

    /// Selects an event marker before transferring this catalog into a factory.
    ///
    /// # Errors
    /// Rejects another nominal marker at the same key or the per-lane capacity limit.
    pub fn register_local_event<E: rsi_meta::LocalEvent>(
        &mut self,
    ) -> rsi_meta_profile::Result<()> {
        register_marker(&mut self.local_events, E::KEY, TypeId::of::<E>())
    }

    /// Checks a Portable key before its owner retains or registers it.
    ///
    /// # Errors
    /// Rejects empty names and names exceeding the catalog byte limit.
    pub fn validate_portable_key(key: &str) -> rsi_meta_profile::Result<()> {
        if rsi_counters::observe!(
            Budgets,
            key.is_empty() || key.len() > MAXIMUM_CATALOG_KEY_BYTES
        ) {
            return Err(ProfileError::InvalidProgram(
                "invalid Agent Portable isolation key".into(),
            ));
        }
        Ok(())
    }

    /// Declares a Portable key shared privately by leaves in each generation.
    ///
    /// # Errors
    /// Rejects empty/oversized keys and a full declaration lane. Repeating a key
    /// is idempotent. The Runtime may impose a stricter Context budget.
    pub fn isolate_portable(&mut self, key: impl Into<String>) -> rsi_meta_profile::Result<()> {
        let key = key.into();
        Self::validate_portable_key(&key)?;
        if rsi_counters::observe!(
            Budgets,
            self.portable_isolations.len() >= MAXIMUM_CATALOG_MARKERS
        ) && !self.portable_isolations.contains(&key)
        {
            return Err(ProfileError::CapacityExceeded {
                resource: "Agent Portable isolation keys",
                maximum: MAXIMUM_CATALOG_MARKERS,
            });
        }
        self.portable_isolations.insert(key);
        Ok(())
    }

    pub(crate) fn isolate(
        &self,
        mut context: rsi_meta::Context,
    ) -> rsi_meta::Result<rsi_meta::Context> {
        for &key in &self.local_isolations {
            (context, _) = context.isolate_local_type_fresh(self.local_contracts[key], key)?;
        }
        for key in &self.portable_isolations {
            (context, _) = context.isolate_fresh(key)?;
        }
        Ok(context)
    }

    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        self.factories.len() == other.factories.len()
            && self
                .factories
                .iter()
                .zip(&other.factories)
                .all(|((a_key, a), (b_key, b))| {
                    a_key == b_key
                        && a.identity() == b.identity()
                        && a.update_mode() == b.update_mode()
                })
            && self.local_contracts == other.local_contracts
            && self.local_isolations == other.local_isolations
            && self.local_events == other.local_events
            && self.portable_isolations == other.portable_isolations
    }

    // Selection already binds the keys, in each lane's iteration order.
    // These process-local types are compared directly on every cache hit.
    pub(crate) fn hash_nominal_bindings(&self, digest: &mut Sha256) {
        for nominal in self
            .local_contracts
            .values()
            .chain(self.local_events.values())
        {
            let mut hasher = rsi_counters::observe!(Hashing, DefaultHasher::new());
            nominal.hash(&mut hasher);
            digest.update(hasher.finish().to_le_bytes());
        }
    }

    pub(crate) fn durable_digest(&self) -> String {
        let factories: Vec<_> = self
            .factories
            .values()
            .map(|factory| (factory.identity(), factory.update_mode()))
            .collect();
        let local: Vec<_> = self.local_contracts.keys().collect();
        let events: Vec<_> = self.local_events.keys().collect();
        rsi_counters::observe!(Fingerprinting);
        let mut digest = rsi_counters::observe!(Hashing, Sha256::new());
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(
            &mut digest,
            &(
                factories,
                local,
                events,
                &self.local_isolations,
                &self.portable_isolations,
            ),
        )
        .expect("declared catalog identities serialize");
        format!("{:x}", digest.finalize())
    }
}

fn register_marker(
    markers: &mut BTreeMap<&'static str, TypeId>,
    key: &'static str,
    nominal: TypeId,
) -> rsi_meta_profile::Result<()> {
    if let Some(existing) = markers.get(key) {
        return if *existing == nominal {
            Ok(())
        } else {
            Err(ProfileError::InvalidProgram(
                "conflicting Agent nominal marker".into(),
            ))
        };
    }
    if rsi_counters::observe!(Budgets, markers.len() >= MAXIMUM_CATALOG_MARKERS) {
        return Err(ProfileError::CapacityExceeded {
            resource: "Agent catalog markers",
            maximum: MAXIMUM_CATALOG_MARKERS,
        });
    }
    markers.insert(key, nominal);
    Ok(())
}

impl fmt::Debug for AgentContributionCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentContributionCatalog")
            .field("factories", &self.factories.keys())
            .field("local_contracts", &self.local_contracts.keys())
            .field("local_isolations", &self.local_isolations)
            .field("local_events", &self.local_events.keys())
            .field("portable_isolations", &self.portable_isolations)
            .finish()
    }
}

impl ProfileResolver for AgentContributionCatalog {
    fn resolve(&self, plugin: &PluginId) -> rsi_meta_profile::Result<Cow<'_, ResolvedFactory>> {
        self.factories
            .get(plugin)
            .map(Cow::Borrowed)
            .ok_or_else(|| ProfileError::UnknownPlugin {
                plugin: plugin.clone(),
            })
    }

    fn local_contract_type(&self, key: &str) -> rsi_meta_profile::Result<TypeId> {
        self.local_contracts
            .get(key)
            .copied()
            .ok_or_else(|| ProfileError::UnknownLocalContract {
                key: key.to_owned(),
            })
    }

    fn local_event_type(&self, key: &str) -> rsi_meta_profile::Result<TypeId> {
        self.local_events
            .get(key)
            .copied()
            .ok_or_else(|| ProfileError::UnknownLocalEvent {
                key: key.to_owned(),
            })
    }
}

pub(crate) fn hash_field(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

#[cfg(all(test, feature = "parity-counters"))]
#[test]
fn composing_a_catalog_counts_its_identity_digest_and_structured_write() {
    let catalog = AgentContributionCatalog::new([]).unwrap();
    // Other tests in the same process may add observations. Never reset theirs.
    let before = rsi_counters::snapshot(false);
    let identity = catalog.durable_digest();
    let after = rsi_counters::snapshot(false);
    assert_eq!(identity.len(), 64);
    for category in [
        rsi_counters::Category::Fingerprinting,
        rsi_counters::Category::Hashing,
        rsi_counters::Category::Serialization,
    ] {
        assert!(
            after[category as usize] > before[category as usize],
            "{category:?}"
        );
    }
}
