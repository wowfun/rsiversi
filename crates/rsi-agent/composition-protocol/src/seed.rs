//! Opaque, bounded pre-activation Domain inputs; semantic decoding stays with owners.
use crate::{AgentCompositionError, DomainError, Result};
use rsi_agent_session_protocol::{
    DomainIdentity, DomainSnapshot, MAXIMUM_DOMAIN_BASELINE_BYTES, MAXIMUM_SESSION_DOMAINS,
};
use sha2::{Digest, Sha256};
use std::sync::{Arc, LazyLock, OnceLock};

/// Structurally validated complete Domain values supplied before catalog sealing.
#[derive(Clone, Debug)]
pub struct AgentGenerationSeed(Arc<Seed>);
#[derive(Debug, Default)]
struct Seed {
    states: Vec<DomainSnapshot>,
    sha256: OnceLock<[u8; 32]>,
}
impl Default for AgentGenerationSeed {
    fn default() -> Self {
        static EMPTY: LazyLock<Arc<Seed>> = LazyLock::new(Arc::default);
        Self(Arc::clone(&EMPTY))
    }
}
impl PartialEq for AgentGenerationSeed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.states().len() == other.states().len()
                && self
                    .states()
                    .iter()
                    .zip(other.states())
                    .all(|(a, b)| a.same_encoding(b)))
    }
}
impl Eq for AgentGenerationSeed {}
impl AgentGenerationSeed {
    /// Takes the activation and catalog sealing inputs from an ordered Session cut.
    ///
    /// # Errors
    /// Rejects invalid ordering and aggregate size as in [`Self::new`].
    pub fn from_session<'a>(
        states: impl Iterator<Item = &'a DomainSnapshot>,
        declared: Option<&[&str]>,
    ) -> Result<Self> {
        use rsi_agent_session_protocol::{PLUGIN_RECORDS_DOMAIN, SessionPermission};
        let Some(names) = declared else {
            return Self::new(states.cloned().collect());
        };
        let inputs = states.filter(|state| {
            let name = state.identity().id();
            matches!(
                name,
                SessionPermission::DOMAIN
                    | PLUGIN_RECORDS_DOMAIN
                    | crate::ToolOutputCatalog::DOMAIN
            ) || names.contains(&name)
        });
        Self::new(inputs.cloned().collect())
    }

    /// Admits sorted unique values under existing Domain and baseline bounds.
    ///
    /// # Errors
    /// Rejects duplicate or unsorted identities and complete baseline count/byte overflow.
    pub fn new(states: Vec<DomainSnapshot>) -> Result<Self> {
        if states.is_empty() {
            return Ok(Self::default());
        }
        let invalid = || {
            AgentCompositionError::InvalidInput(
                "Generation seed requires at most 128 sorted unique domains".into(),
            )
        };
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if states.len() > 2 * MAXIMUM_SESSION_DOMAINS {
            return Err(invalid());
        }
        let mut bytes = 0usize;
        let mut previous = None;
        for state in &states {
            let id = state.identity().id();
            if previous.is_some_and(|last: &str| last >= id) {
                return Err(invalid());
            }
            previous = Some(id);
            bytes += state.encoded_len();
            if bytes > 2 * MAXIMUM_DOMAIN_BASELINE_BYTES {
                return Err(AgentCompositionError::InvalidInput(
                    "Generation seed exceeds the 2 MiB input limit".into(),
                ));
            }
        }
        Ok(Self(Arc::new(Seed {
            states,
            sha256: OnceLock::new(),
        })))
    }
    /// Computes the canonical JSON identity on first use and shares it across clones.
    ///
    /// # Panics
    /// If a validated Domain snapshot violates its JSON serialization contract.
    /// The digest writer itself cannot fail.
    pub fn sha256(&self) -> &[u8; 32] {
        self.0.sha256.get_or_init(|| {
            rsi_counters::observe!(Fingerprinting);
            rsi_counters::observe!(Hashing);
            rsi_counters::observe!(Serialization);
            let mut writer = Sha256::new();
            serde_json::to_writer(&mut writer, self.states())
                .expect("validated Domain snapshots serialize to an infallible digest writer");
            writer.finalize().into()
        })
    }
    /// Exact bounded snapshots; no provider semantics are interpreted here.
    pub fn states(&self) -> &[DomainSnapshot] {
        &self.0.states
    }
    /// Selects one exact codec identity. The plugin must decode and validate it.
    pub fn find(&self, identity: &DomainIdentity) -> Option<&DomainSnapshot> {
        self.by_name(identity.id())
            .filter(|state| state.identity() == identity)
    }

    pub(crate) fn by_name(&self, id: &str) -> Option<&DomainSnapshot> {
        let states = self.states();
        let index = states
            .binary_search_by(|state| state.identity().id().cmp(id))
            .ok()?;
        Some(&states[index])
    }
}
/// Immutable generation-local inputs visible to declaring plugins before sealing.
#[derive(Debug)]
pub struct AgentGenerationInputs {
    /// Selected complete Domain values.
    pub seed: AgentGenerationSeed,
    /// This build restores a saved baseline and must not substitute current data.
    pub restoring: bool,
    codec_mismatch: OnceLock<(DomainIdentity, DomainIdentity)>,
}
impl AgentGenerationInputs {
    /// Starts one private build with its own closed diagnostic channel.
    pub fn new(seed: AgentGenerationSeed, restoring: bool) -> Self {
        Self {
            seed,
            restoring,
            codec_mismatch: OnceLock::new(),
        }
    }

    /// Selects an owner's exact codec and records mismatches for composition.
    ///
    /// # Errors
    /// Returns missing state or an unsupported codec without decoding the state.
    pub fn seed_state(&self, expected: &DomainIdentity) -> Result<&DomainSnapshot> {
        let state = self
            .seed
            .by_name(expected.id())
            .ok_or_else(|| DomainError::MissingState(expected.clone()))?;
        if rsi_counters::observe!(Verification, state.identity() != expected) {
            let stored = state.identity().clone();
            let _first_mismatch = self.codec_mismatch.set((stored.clone(), expected.clone()));
            return Err(AgentCompositionError::UnsupportedSeedCodec {
                stored,
                expected: expected.clone(),
            });
        }
        Ok(state)
    }

    /// Returns the first owner-detected mismatch; never arbitrary plugin text.
    pub fn seed_codec_error(&self) -> Option<AgentCompositionError> {
        self.codec_mismatch.get().map(|(stored, expected)| {
            AgentCompositionError::UnsupportedSeedCodec {
                stored: stored.clone(),
                expected: expected.clone(),
            }
        })
    }
}
/// Nominal private-generation input capability.
#[derive(Debug)]
pub struct AgentGenerationInputsContract;
impl rsi_meta::LocalContract for AgentGenerationInputsContract {
    const KEY: &'static str = "rsi.agent.generation-inputs";
    type Service = AgentGenerationInputs;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::DomainStateValue;
    #[test]
    fn codec_diagnostics_are_typed_sticky_and_local_to_one_build() {
        let seed = AgentGenerationSeed::new(vec![state("saved", "private-state".into())]).unwrap();
        let inputs = Arc::new(AgentGenerationInputs::new(seed.clone(), true));
        let current = DomainIdentity::new("saved", 1).unwrap();
        assert_eq!(inputs.seed_state(&current).unwrap(), &seed.states()[0]);
        assert!(inputs.seed_codec_error().is_none());
        assert!(matches!(
            inputs.seed_state(&DomainIdentity::new("absent", 1).unwrap()),
            Err(AgentCompositionError::Domain(DomainError::MissingState(_)))
        ));
        assert!(inputs.seed_codec_error().is_none());
        let expected = DomainIdentity::new("saved", 2).unwrap();
        let error = inputs.clone().seed_state(&expected).unwrap_err();
        assert_eq!(
            error,
            AgentCompositionError::UnsupportedSeedCodec {
                stored: current.clone(),
                expected
            }
        );
        assert!(!error.to_string().contains("private-state"));
        assert!(error.to_string().contains("start a new conversation"));
        let _other_error = inputs.seed_state(&DomainIdentity::new("saved", 3).unwrap());
        assert_eq!(inputs.seed_codec_error(), Some(error));
        assert!(inputs.seed_state(&current).is_ok());
        assert!(
            AgentGenerationInputs::new(seed, false)
                .seed_codec_error()
                .is_none()
        );
    }
    fn state(name: &str, value: serde_json::Value) -> DomainSnapshot {
        DomainSnapshot::new(
            DomainIdentity::new(name, 1).unwrap(),
            DomainStateValue::new(value).unwrap(),
        )
    }
    #[test]
    fn session_inputs_keep_the_exact_sealing_state_even_with_retired_owners() {
        let current = [
            state("fixture.manifest", "stored".into()),
            state("fixture.unrelated", true.into()),
            state("rsi.permission", "permission".into()),
            state("rsi.plugin-records", "record".into()),
            state("rsi.tools.outputs", "old".into()),
        ];
        let saved =
            AgentGenerationSeed::from_session(current.iter(), Some(&["fixture.manifest"])).unwrap();
        assert_eq!(saved.states().len(), 4);
        assert_eq!(&saved.states()[1..], &current[2..]);
        assert_eq!(saved.states()[0], current[0]);
        let inputs = AgentGenerationInputs::new(saved, true);
        let expected = DomainIdentity::new("fixture.manifest", 2).unwrap();
        assert!(matches!(
            inputs.seed_state(&expected),
            Err(AgentCompositionError::UnsupportedSeedCodec { .. })
        ));
    }

    #[test]
    fn empty_inputs_share_the_digest_and_lookup_requires_the_exact_codec() {
        let default = AgentGenerationSeed::default();
        let explicit = AgentGenerationSeed::new(Vec::new()).unwrap();
        assert!(std::ptr::eq(default.sha256(), explicit.sha256()));
        assert_eq!(*default.sha256(), <[u8; 32]>::from(Sha256::digest(b"[]")));

        let seed = AgentGenerationSeed::new(vec![
            state("a", true.into()),
            state("m", false.into()),
            state("z", true.into()),
        ])
        .unwrap();
        for item in seed.states() {
            assert_eq!(seed.find(item.identity()), Some(item));
        }
        assert!(seed.find(&DomainIdentity::new("m", 2).unwrap()).is_none());
        assert!(seed.find(&DomainIdentity::new("b", 1).unwrap()).is_none());
    }

    #[test]
    fn immutable_seed_identity_hashes_exact_wire_values_once() {
        let first = AgentGenerationSeed::new(vec![state(
            "exact",
            serde_json::from_str(r#"{"n":1.0000000000000001,"m":2}"#).unwrap(),
        )])
        .unwrap();
        assert_eq!(
            *first.sha256(),
            <[u8; 32]>::from(Sha256::digest(serde_json::to_vec(first.states()).unwrap()))
        );
        let clone = first.clone();
        assert!(Arc::ptr_eq(&first.0, &clone.0));
        assert_eq!(first, clone);
        let same = AgentGenerationSeed::new(first.states().to_vec()).unwrap();
        assert_eq!(first, same);
        for text in [r#"{"n":1,"m":2}"#, r#"{"m":2,"n":1.0000000000000001}"#] {
            assert_ne!(
                first,
                AgentGenerationSeed::new(vec![state("exact", serde_json::from_str(text).unwrap())])
                    .unwrap()
            );
        }
    }
    #[test]
    fn seed_enforces_the_existing_complete_baseline_budget_and_exact_numbers() {
        assert!(
            AgentGenerationSeed::new(vec![
                state("same", true.into()),
                state("same", false.into())
            ])
            .is_err()
        );
        assert!(
            AgentGenerationSeed::new(vec![state("z", true.into()), state("a", false.into())])
                .is_err()
        );
        let states = (0..9)
            .map(|i| state(&format!("domain-{i}"), "x".repeat(250 * 1024).into()))
            .collect();
        assert!(AgentGenerationSeed::new(states).is_err());
        let exact: serde_json::Value = serde_json::from_str("18446744073709551615").unwrap();
        let seed = AgentGenerationSeed::new(vec![state("exact", exact)]).unwrap();
        assert_eq!(
            seed.states()[0].state().value().to_string(),
            "18446744073709551615"
        );
    }
}
