//! The process-wide snapshot belongs to this test binary.
#![cfg(feature = "parity-counters")]

use rsi_agent_composition_protocol::AgentGenerationSeed;
use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};

#[test]
fn only_constructing_a_new_seed_measures_and_hashes_its_inputs() {
    let state = DomainSnapshot::new(
        DomainIdentity::new("fixture", 1).unwrap(),
        DomainStateValue::new(true.into()).unwrap(),
    );
    let empty = AgentGenerationSeed::default();
    rsi_counters::snapshot(true);
    let seed = AgentGenerationSeed::new(vec![state]).unwrap();
    let [_, identities, digests, writes, _, checks, _, budgets] = rsi_counters::snapshot(true);
    assert_eq!((identities, digests, writes), (1, 1, 1));
    assert!(checks > 0 && budgets > 0);
    assert_eq!(seed.clone().sha256(), seed.sha256());
    assert_eq!(
        empty.sha256(),
        AgentGenerationSeed::new(vec![]).unwrap().sha256()
    );
    assert_eq!(rsi_counters::snapshot(false), [0; 8]);
}
