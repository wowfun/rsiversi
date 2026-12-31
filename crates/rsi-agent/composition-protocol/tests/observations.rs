//! The process-wide snapshot belongs to this test binary.
#![cfg(feature = "parity-counters")]

use rsi_agent_composition_protocol::{AgentGenerationSeed, DomainCatalog, ToolOutputCatalog};
use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
use rsi_tools_protocol::ToolOutputDeclaration;

#[test]
fn domain_startup_work() {
    fixed_defaults();
    seed_identity();
    restored_output_catalog();
}

fn fixed_defaults() {
    use rsi_agent_composition_protocol::{plugin_records_domain, session_permission_domain};
    use rsi_counters::Category::Serialization;

    rsi_counters::snapshot(true);
    let plugin = plugin_records_domain().unwrap();
    let permission = session_permission_domain().unwrap();
    let work = rsi_counters::snapshot(true);
    assert_eq!(
        work[Serialization as usize], 2,
        "one conversion per fixed default"
    );
    let catalog = DomainCatalog::new([plugin.registration(), permission.registration()]).unwrap();
    for snapshot in catalog.baseline() {
        let expected = if snapshot.identity() == &DomainIdentity::PLUGIN_RECORDS {
            DomainStateValue::encode(&rsi_agent_session_protocol::PluginRecords::default()).unwrap()
        } else {
            DomainStateValue::encode(&None::<rsi_agent_session_protocol::PermissionState>).unwrap()
        };
        assert!(
            snapshot.same_encoding(&DomainSnapshot::new(snapshot.identity().clone(), expected))
        );
    }
}

fn seed_identity() {
    let state = DomainSnapshot::new(
        DomainIdentity::new("fixture", 1).unwrap(),
        DomainStateValue::new(true.into()).unwrap(),
    );
    let seed = AgentGenerationSeed::new(vec![state.clone()]).unwrap();
    let original = seed.sha256();
    rsi_counters::snapshot(true);
    let restored = AgentGenerationSeed::new(vec![state]).unwrap();
    assert_eq!(restored, seed);
    let [_, identities, digests, writes, _, checks, _, budgets] = rsi_counters::snapshot(true);
    assert_eq!(
        (identities, digests, writes),
        (0, 0, 0),
        "a generation hit needs no new identity"
    );
    assert!(checks > 0 && budgets > 0);
    assert_eq!(restored.sha256(), original);
    let [_, identities, digests, writes, ..] = rsi_counters::snapshot(true);
    assert_eq!((identities, digests, writes), (1, 1, 1));
    assert_eq!(restored.clone().sha256(), restored.sha256());
    assert_eq!(rsi_counters::snapshot(false), [0; 8]);
}

fn restored_output_catalog() {
    let declarations = |kind| {
        let output =
            ToolOutputDeclaration::new("echo", 1, serde_json::json!({"type":kind})).unwrap();
        [("echo".into(), output)].into()
    };
    let catalog = |kind| {
        let frozen =
            ToolOutputCatalog::seal(declarations(kind), &AgentGenerationSeed::default()).unwrap();
        DomainCatalog::new(frozen).unwrap()
    };
    let current = catalog("string");
    let saved =
        serde_json::from_slice(&serde_json::to_vec(&current.baseline()[0]).unwrap()).unwrap();
    let older = catalog("number");
    rsi_counters::snapshot(true);
    current.validate_snapshot(&saved).unwrap();
    let [_, identities, hashes, writes, encodes, _, _, _] = rsi_counters::snapshot(true);
    assert_eq!((identities, hashes, writes, encodes), (0, 0, 0, 0));
    current.validate_snapshot(&older.baseline()[0]).unwrap();
    assert!(rsi_counters::snapshot(false)[2] > 0);

    let seal_hashes = |seed: &AgentGenerationSeed| {
        let declarations = declarations("string");
        rsi_counters::snapshot(true);
        ToolOutputCatalog::seal(declarations, seed).unwrap();
        rsi_counters::snapshot(false)[2]
    };
    let fresh = seal_hashes(&AgentGenerationSeed::default());
    assert_eq!(fresh, 0, "sealing must reuse the admitted schema digest");
    assert_eq!(
        seal_hashes(&AgentGenerationSeed::new(vec![saved]).unwrap()),
        fresh
    );
    let changed = AgentGenerationSeed::new(older.baseline().to_vec()).unwrap();
    assert!(seal_hashes(&changed) > fresh);
}
