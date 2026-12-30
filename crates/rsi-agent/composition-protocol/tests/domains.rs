use rsi_agent_composition_protocol::{
    DomainCatalog, DomainCatalogBuilder, DomainDefinition, DomainError,
};

#[test]
fn captured_views_bind_the_exact_codec_and_reads_validate_the_selected_payload() {
    use rsi_agent_composition_protocol::DomainValidation;
    use rsi_agent_session_protocol::{DomainSnapshot, DomainStateValue, DomainStateView};
    let definition = DomainDefinition::new(
        DomainIdentity::new("selected", 1).unwrap(),
        &String::new(),
        DomainValidation::NoReferences(|s| {
            if s.len() <= 4 {
                Ok(())
            } else {
                Err("too long".into())
            }
        }),
    )
    .unwrap();
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = catalog.bind(&definition).unwrap();
    let make = |name: &str, version, text: &str| DomainStateView {
        revision: DomainRevision::new(7),
        snapshot: DomainSnapshot::new(
            DomainIdentity::new(name, version).unwrap(),
            DomainStateValue::encode(text).unwrap(),
        ),
    };
    let mut views = [make("other", 1, "other"), make("selected", 1, "text")];
    assert!(matches!(
        handle.view(&views[..1]),
        Err(DomainError::MissingState(_))
    ));
    assert_eq!(handle.view(&views).unwrap(), &views[1]);
    assert_eq!(
        handle.current(&views).unwrap(),
        (views[1].revision, "text".into())
    );
    views[1] = make("selected", 2, "text");
    assert!(matches!(
        handle.view(&views),
        Err(DomainError::Unsupported(_))
    ));
    assert!(matches!(
        handle.current(&views),
        Err(DomainError::Unsupported(_))
    ));
    views[1] = make("selected", 1, "oversized");
    assert!(matches!(
        handle.current(&views),
        Err(DomainError::InvalidState { .. })
    ));
}

#[test]
fn frozen_baselines_retain_complete_resource_owners_until_replacement_is_admitted() {
    use rsi_agent_composition_protocol::{DomainBaseline, DomainValidation};
    use std::sync::Arc;
    let definition = DomainDefinition::new(
        DomainIdentity::new("retained", 1).unwrap(),
        &false,
        DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = catalog.bind(&definition).unwrap();
    let owner = Arc::new(String::from("unpublished CAS lease"));
    let weak = Arc::downgrade(&owner);
    let proposal = handle
        .propose(DomainRevision::default(), &true)
        .unwrap()
        .with_retained(owner);
    let mut baseline = DomainBaseline::new(catalog).unwrap();
    baseline.apply(&proposal).unwrap();
    let frozen = baseline.clone();
    assert!(std::ptr::eq(
        frozen.commit().unwrap().updates(),
        baseline.commit().unwrap().updates()
    ));
    drop(proposal);
    assert!(weak.upgrade().is_some());
    let invalid = handle.propose(DomainRevision::new(1), &false).unwrap();
    assert!(baseline.apply(&invalid).is_err());
    let updates = baseline.commit().unwrap().updates().as_ptr();
    baseline.apply_batch(&[]).unwrap();
    assert_eq!(baseline.commit().unwrap().updates().as_ptr(), updates);
    baseline.inherit(&[]).unwrap();
    assert_eq!(baseline.commit().unwrap().updates().as_ptr(), updates);
    assert!(weak.upgrade().is_some());
    baseline
        .apply(&handle.propose(DomainRevision::default(), &false).unwrap())
        .unwrap();
    assert_eq!(
        frozen.initial_state("retained").unwrap().state().value(),
        &true
    );
    assert_eq!(
        baseline.initial_state("retained").unwrap().state().value(),
        &false
    );
    assert!(
        weak.upgrade().is_some(),
        "frozen first-submit still owns the old snapshot"
    );
    drop(frozen);
    assert!(weak.upgrade().is_none());
}

#[test]
fn fork_resets_only_declared_domains_and_still_validates_parent_payloads() {
    use rsi_agent_composition_protocol::{DomainBaseline, DomainForkPolicy};
    use rsi_agent_session_protocol::{DomainSnapshot, DomainStateValue};
    let inherited = DomainDefinition::new(
        DomainIdentity::new("inherited", 1).unwrap(),
        &false,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let independent = DomainDefinition::new(
        DomainIdentity::new("independent", 1).unwrap(),
        &false,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap()
    .with_fork_policy(DomainForkPolicy::ResetToInitial);
    let catalog =
        DomainCatalog::new([inherited.registration(), independent.registration()]).unwrap();
    let mut baseline = DomainBaseline::new(catalog).unwrap();
    let make = |id: &str, value: serde_json::Value| {
        DomainSnapshot::new(
            DomainIdentity::new(id, 1).unwrap(),
            DomainStateValue::new(value).unwrap(),
        )
    };
    baseline
        .inherit(&[
            make("inherited", serde_json::json!(true)),
            make("independent", serde_json::json!(true)),
        ])
        .unwrap();
    let snapshots = baseline.initial_states().cloned().collect::<Vec<_>>();
    assert_eq!(
        snapshots
            .iter()
            .find(|s| s.identity().id() == "inherited")
            .unwrap()
            .state()
            .value(),
        &serde_json::json!(true)
    );
    assert_eq!(
        snapshots
            .iter()
            .find(|s| s.identity().id() == "independent")
            .unwrap()
            .state()
            .value(),
        &serde_json::json!(false)
    );
    assert!(
        baseline
            .inherit(&[make("independent", serde_json::json!("invalid"))])
            .is_err()
    );
    for update in baseline.commit().unwrap().updates() {
        let snapshot = update.snapshot();
        assert!(std::ptr::eq(
            baseline.initial_state(snapshot.identity().id()).unwrap(),
            snapshot
        ));
    }
    assert!(baseline.initial_state("missing").is_none());
    let views = baseline.draft_views();
    assert!(views.iter().all(|view| view.revision.get() == 0));
    assert!(views.iter().map(|view| &view.snapshot).eq(&snapshots));
    assert!(
        baseline
            .initial_states()
            .zip(baseline.commit().unwrap().updates())
            .all(|(state, update)| std::ptr::eq(state, update.snapshot()))
    );
    assert!(baseline.initial_states().eq(&snapshots));
}
use rsi_agent_session_protocol::{DomainIdentity, DomainRevision};
use serde::{Deserialize, Serialize};

#[test]
fn fork_transform_is_required_generation_bound_atomic_and_retained() {
    use rsi_agent_composition_protocol::{DomainBaseline, DomainForkPolicy, DomainValidation};
    use std::sync::Arc;
    let definition = DomainDefinition::new(
        DomainIdentity::new("cut-sensitive", 1).unwrap(),
        &0_u32,
        DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap()
    .with_fork_policy(DomainForkPolicy::Transform);
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = catalog.bind(&definition).unwrap();
    let parent = handle
        .propose(DomainRevision::new(8), &77)
        .unwrap()
        .snapshot()
        .clone();
    let mut baseline = DomainBaseline::new(catalog).unwrap();
    let before = baseline.initial_states().cloned().collect::<Vec<_>>();
    assert!(baseline.inherit(std::slice::from_ref(&parent)).is_err());
    assert!(baseline.initial_states().eq(&before));
    let foreign = DomainCatalog::new([definition.registration()])
        .unwrap()
        .bind(&definition)
        .unwrap()
        .propose(DomainRevision::default(), &12)
        .unwrap();
    assert!(
        baseline
            .inherit_transformed(std::slice::from_ref(&parent), &[foreign])
            .is_err()
    );
    assert!(baseline.initial_states().eq(&before));
    let owner = Arc::new(String::from("fork CAS"));
    let weak = Arc::downgrade(&owner);
    let transformed = handle
        .propose(DomainRevision::default(), &12)
        .unwrap()
        .with_retained(owner);
    baseline
        .inherit_transformed(&[parent], &[transformed])
        .unwrap();
    assert_eq!(
        baseline
            .initial_state("cut-sensitive")
            .unwrap()
            .state()
            .value(),
        &serde_json::json!(12)
    );
    assert!(weak.upgrade().is_some());
    let frozen = baseline.clone();
    drop(baseline);
    assert!(weak.upgrade().is_some());
    drop(frozen);
    assert!(weak.upgrade().is_none());
}

#[test]
fn fork_capacity_applies_to_the_transformed_baseline() {
    use rsi_agent_composition_protocol::{DomainBaseline, DomainForkPolicy, DomainValidation};
    let large = "x".repeat(200 * 1024);
    let empty = String::new();
    let definitions = (0..6)
        .map(|index| {
            let transform = index >= 4;
            DomainDefinition::new(
                DomainIdentity::new(format!("d{index}"), 1).unwrap(),
                if transform { &large } else { &empty },
                DomainValidation::NoReferences(|_| Ok(())),
            )
            .unwrap()
            .with_fork_policy(if transform {
                DomainForkPolicy::Transform
            } else {
                DomainForkPolicy::Inherit
            })
        })
        .collect::<Vec<_>>();
    let catalog =
        DomainCatalog::new(definitions.iter().map(DomainDefinition::registration)).unwrap();
    let handles: Vec<_> = definitions
        .iter()
        .map(|d| catalog.bind(d).unwrap())
        .collect();
    let inherited = handles
        .iter()
        .enumerate()
        .map(|(i, h)| {
            h.propose(
                DomainRevision::default(),
                if i < 4 { &large } else { &empty },
            )
            .unwrap()
            .snapshot()
            .clone()
        })
        .collect::<Vec<_>>();
    let proposals = |value: &String| {
        handles[4..]
            .iter()
            .map(|h| h.propose(DomainRevision::default(), value).unwrap())
            .collect::<Vec<_>>()
    };
    let mut baseline = DomainBaseline::new(catalog).unwrap();
    let initial = baseline.digest().to_owned();
    assert!(
        baseline
            .inherit_transformed(&inherited, &proposals(&large))
            .is_err()
    );
    assert_eq!(baseline.digest(), initial);
    baseline
        .inherit_transformed(&inherited, &proposals(&empty))
        .unwrap();
    assert!(baseline.initial_states().eq(&inherited));
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    enabled: bool,
    remaining: u32,
}

fn definition() -> DomainDefinition<Plan> {
    DomainDefinition::new(
        DomainIdentity::new("example.plan", 1).unwrap(),
        &Plan {
            enabled: false,
            remaining: 3,
        },
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|state| {
            if state.remaining <= 10 {
                Ok(())
            } else {
                Err("remaining exceeds ten".into())
            }
        }),
    )
    .unwrap()
}

#[test]
fn typed_proposals_require_valid_state_and_the_exact_frozen_generation() {
    let definition = definition();
    let first = DomainCatalog::new([definition.registration()]).unwrap();
    let second = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = first.bind(&definition).unwrap();
    let replacement = Plan {
        enabled: true,
        remaining: 2,
    };
    let proposal = handle
        .propose(DomainRevision::new(7), &replacement)
        .unwrap();
    assert_eq!(proposal.expected_revision(), DomainRevision::new(7));
    assert_eq!(
        first.validate_proposal(&proposal).unwrap().value(),
        &serde_json::json!({"enabled": true, "remaining": 2})
    );
    assert!(matches!(
        second.validate_proposal(&proposal),
        Err(DomainError::WrongGeneration)
    ));
    assert!(
        handle
            .propose(
                DomainRevision::new(7),
                &Plan {
                    enabled: true,
                    remaining: 11
                }
            )
            .is_err()
    );
    let baseline = first.baseline();
    assert_eq!(
        handle.decode(&baseline[0]).unwrap(),
        Plan {
            enabled: false,
            remaining: 3
        }
    );
    assert_eq!(baseline[0].identity(), definition.identity());
}

#[test]
fn withdrawn_registration_cannot_propose_into_the_frozen_replacement() {
    let definition = definition();
    let mut stage = DomainCatalogBuilder::new();
    let shared = definition.registration();
    let mut other = DomainCatalogBuilder::new();
    let foreign = other.register(shared.clone()).unwrap();
    let old = stage.register(shared.clone()).unwrap();
    assert!(!stage.withdraw(&foreign));
    let old_handle = definition.bind(&old).unwrap();
    assert!(matches!(
        stage.register(definition.registration()),
        Err(DomainError::Duplicate(_))
    ));
    assert!(stage.withdraw(&old));
    let replacement = stage.register(shared).unwrap();
    assert!(!stage.withdraw(&old));
    let current = definition.bind(&replacement).unwrap();
    assert!(!other.withdraw(&replacement));
    let catalog = stage.finish().unwrap();
    let replacement_state = Plan {
        enabled: true,
        remaining: 1,
    };
    assert!(matches!(
        catalog.validate_proposal(
            &old_handle
                .propose(DomainRevision::new(0), &replacement_state)
                .unwrap()
        ),
        Err(DomainError::WrongGeneration)
    ));
    catalog
        .validate_proposal(
            &current
                .propose(DomainRevision::new(0), &replacement_state)
                .unwrap(),
        )
        .unwrap();
}

#[test]
fn a_complete_read_accepts_any_order_and_accounts_for_an_undeclared_record_owner() {
    use rsi_agent_composition_protocol::DomainValidation;
    use rsi_agent_session_protocol::{MAXIMUM_SESSION_DOMAINS, PluginRecords};
    let records = PluginRecords::default().to_snapshot().unwrap();
    let names = (0..MAXIMUM_SESSION_DOMAINS - 1).rev().map(|index| {
        DomainDefinition::new(
            DomainIdentity::new(format!("d{index:02}"), 1).unwrap(),
            &true,
            DomainValidation::NoReferences(|_| Ok(())),
        )
        .unwrap()
        .registration()
    });
    let catalog = DomainCatalog::new(names).unwrap();
    let baseline = catalog.baseline();
    assert!(
        baseline
            .windows(2)
            .all(|pair| pair[0].identity().id() < pair[1].identity().id())
    );
    let mut page: Vec<_> = baseline.iter().rev().collect();
    page.insert(17, &records);
    catalog
        .validate_complete_states(page.iter().copied())
        .unwrap();
    page[0] = &records;
    assert!(matches!(
        catalog.validate_complete_states(page.iter().copied()),
        Err(DomainError::Duplicate(_))
    ));
    page.remove(0);
    assert!(matches!(
        catalog.validate_complete_states(page.iter().copied()),
        Err(DomainError::MissingState(_))
    ));
}

#[test]
fn the_builtin_records_codec_cannot_bypass_a_declared_version() {
    use rsi_agent_composition_protocol::DomainValidation;
    use rsi_agent_session_protocol::{
        PLUGIN_RECORDS_DOMAIN, PLUGIN_RECORDS_VERSION, PluginRecords,
    };

    let saved = PluginRecords::default().to_snapshot().unwrap();
    DomainCatalog::default()
        .validate_complete_states([&saved])
        .unwrap();
    let declaration = DomainDefinition::new(
        DomainIdentity::new(PLUGIN_RECORDS_DOMAIN, PLUGIN_RECORDS_VERSION + 1).unwrap(),
        &PluginRecords::default(),
        DomainValidation::WithReferences(PluginRecords::check_references),
    )
    .unwrap();
    let catalog = DomainCatalog::new([declaration.registration()]).unwrap();
    for result in [
        catalog.validate_complete_states([&saved]),
        catalog.validate_snapshot(&saved),
    ] {
        assert!(
            matches!(result.unwrap_err(), DomainError::Unsupported(id) if &id == saved.identity())
        );
    }
    catalog
        .validate_complete_states(catalog.baseline())
        .unwrap();
}

#[test]
fn cold_typed_decode_rejects_missing_wrong_and_invalid_codecs_without_mutating_raw_history() {
    use rsi_agent_session_protocol::{DomainSnapshot, DomainStateValue};
    let definition = definition();
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = catalog.bind(&definition).unwrap();
    let invalid = DomainSnapshot::new(
        definition.identity().clone(),
        DomainStateValue::new(serde_json::json!({"enabled": true, "remaining": 11})).unwrap(),
    );
    assert!(catalog.validate_snapshot(&invalid).is_err());
    assert!(handle.decode(&invalid).is_err());
    let unknown = DomainSnapshot::new(
        DomainIdentity::new("example.plan", 2).unwrap(),
        invalid.state().clone(),
    );
    assert!(matches!(
        catalog.validate_snapshot(&unknown),
        Err(DomainError::Unsupported(_))
    ));
    assert!(matches!(
        handle.decode(&unknown),
        Err(DomainError::Unsupported(_))
    ));
    assert!(matches!(
        DomainCatalog::default().validate_snapshot(&invalid),
        Err(DomainError::Unsupported(_))
    ));
    assert_eq!(
        invalid.state().value(),
        &serde_json::json!({"enabled": true, "remaining": 11})
    );
    assert!(
        DomainDefinition::new(
            definition.identity().clone(),
            &Plan {
                enabled: false,
                remaining: 11
            },
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|state| {
                if state.remaining <= 10 {
                    Ok(())
                } else {
                    Err("invalid".into())
                }
            })
        )
        .is_err()
    );
}

#[test]
fn frozen_domain_sets_bound_names_counts_and_aggregate_baseline_bytes() {
    let definitions: Vec<_> = (0..65)
        .map(|index| {
            DomainDefinition::new(
                DomainIdentity::new(format!("domain.{index}"), 1).unwrap(),
                &false,
                rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
            )
            .unwrap()
        })
        .collect();
    assert!(
        DomainCatalog::new(definitions[..64].iter().map(DomainDefinition::registration)).is_ok()
    );
    assert!(matches!(
        DomainCatalog::new(definitions.iter().map(DomainDefinition::registration)),
        Err(DomainError::Capacity)
    ));
    let duplicate = DomainDefinition::new(
        DomainIdentity::new("domain.0", 2).unwrap(),
        &true,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    assert!(matches!(
        DomainCatalog::new([definitions[0].registration(), duplicate.registration()]),
        Err(DomainError::Duplicate(_))
    ));
    let large: Vec<_> = (0..5)
        .map(|index| {
            DomainDefinition::new(
                DomainIdentity::new(format!("large.{index}"), 1).unwrap(),
                &"x".repeat(220_000),
                rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
            )
            .unwrap()
        })
        .collect();
    assert!(DomainCatalog::new(large[..4].iter().map(DomainDefinition::registration)).is_ok());
    assert!(matches!(
        DomainCatalog::new(large.iter().map(DomainDefinition::registration)),
        Err(DomainError::Capacity)
    ));
}

#[test]
fn a_draft_baseline_freezes_actual_initial_values_and_preserves_them_on_rejection() {
    use rsi_agent_composition_protocol::DomainBaseline;
    let definition = definition();
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = catalog.bind(&definition).unwrap();
    let mut baseline = DomainBaseline::new(catalog.clone()).unwrap();
    let original_digest = baseline.digest().to_owned();
    let next = Plan {
        enabled: true,
        remaining: 2,
    };
    baseline
        .apply(&handle.propose(DomainRevision::new(0), &next).unwrap())
        .unwrap();
    assert_ne!(baseline.digest(), original_digest);
    let frozen = baseline.commit().unwrap().clone();
    assert_eq!(handle.decode(frozen.updates()[0].snapshot()).unwrap(), next);
    assert!(
        baseline
            .apply(&handle.propose(DomainRevision::new(1), &next).unwrap())
            .is_err()
    );
    assert_eq!(baseline.commit().unwrap(), &frozen);
    let missing = DomainCatalog::new([definition.registration()]).unwrap();
    let foreign = missing
        .bind(&definition)
        .unwrap()
        .propose(DomainRevision::new(0), &next)
        .unwrap();
    assert!(matches!(
        baseline.apply(&foreign),
        Err(DomainError::WrongGeneration)
    ));
    assert_eq!(baseline.commit().unwrap(), &frozen);
    assert!(catalog.validate_complete_states(&[]).is_err());
    catalog
        .validate_complete_states(
            frozen
                .updates()
                .iter()
                .map(rsi_agent_session_protocol::DomainStateUpdate::snapshot),
        )
        .unwrap();
}

#[test]
fn draft_batches_never_publish_a_valid_prefix_before_a_later_rejection() {
    use rsi_agent_composition_protocol::DomainBaseline;
    let first = DomainDefinition::new(
        DomainIdentity::new("first", 1).unwrap(),
        &false,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let second = DomainDefinition::new(
        DomainIdentity::new("second", 1).unwrap(),
        &false,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let catalog = DomainCatalog::new([first.registration(), second.registration()]).unwrap();
    let a = catalog.bind(&first).unwrap();
    let b = catalog.bind(&second).unwrap();
    let mut baseline = DomainBaseline::new(catalog).unwrap();
    let original = baseline.digest().to_owned();
    let valid = a.propose(DomainRevision::new(0), &true).unwrap();
    assert!(
        baseline
            .apply_batch(&[
                valid.clone(),
                b.propose(DomainRevision::new(1), &true).unwrap()
            ])
            .is_err()
    );
    assert_eq!(baseline.digest(), original);
    assert!(
        baseline
            .apply_batch(&[valid.clone(), valid.clone()])
            .is_err()
    );
    assert_eq!(baseline.digest(), original);
    baseline
        .apply_batch(&[valid, b.propose(DomainRevision::new(0), &true).unwrap()])
        .unwrap();
    assert!(
        baseline
            .commit()
            .unwrap()
            .updates()
            .iter()
            .all(|update| update.snapshot().state().value() == &serde_json::json!(true))
    );
}

#[test]
fn a_single_validation_pass_can_emit_references_or_check_a_typed_read() {
    use rsi_agent_composition_protocol::DomainValidation;
    use rsi_agent_session_protocol::{DomainSnapshot, DomainStateValue, SessionId};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let child = SessionId::new("child").unwrap();
    let initial = DomainStateValue::encode(&child).unwrap();
    let (definition, restored) = DomainDefinition::<SessionId>::from_state(
        DomainIdentity::new("owner", 1).unwrap(),
        initial.clone(),
        DomainValidation::WithReferences(|id, output| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            if id.as_str() == "invalid" {
                return Err("bad owner".into());
            }
            if let Some(output) = output {
                output.session(id)?;
            }
            Ok(())
        }),
    )
    .unwrap();
    assert_eq!(restored, child);
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let captured = &catalog.baseline()[0];
    assert!(std::ptr::eq(initial.value(), captured.state().value()));
    assert_eq!(captured.references().iter().len(), 1);
    let handle = catalog.bind(&definition).unwrap();
    assert_eq!(CALLS.swap(0, Ordering::Relaxed), 1);
    catalog.validate_snapshot(captured).unwrap();
    let stored: DomainSnapshot =
        serde_json::from_value(serde_json::to_value(captured).unwrap()).unwrap();
    catalog.validate_complete_states([&stored]).unwrap();
    assert_eq!(
        CALLS.swap(0, Ordering::Relaxed),
        0,
        "the exact baseline is already admitted"
    );
    let stripped = DomainSnapshot::new(definition.identity().clone(), initial);
    assert!(catalog.validate_snapshot(&stripped).is_err());
    assert_eq!(
        CALLS.swap(0, Ordering::Relaxed),
        1,
        "reference changes require validation"
    );
    let next = SessionId::new("next").unwrap();
    let proposal = handle.propose(DomainRevision::default(), &next).unwrap();
    assert_eq!(proposal.snapshot().references().iter().len(), 1);
    assert_eq!(CALLS.swap(0, Ordering::Relaxed), 1);
    catalog.validate_snapshot(proposal.snapshot()).unwrap();
    assert_eq!(CALLS.swap(0, Ordering::Relaxed), 1);
    assert_eq!(handle.decode(proposal.snapshot()).unwrap(), next);
    assert_eq!(CALLS.swap(0, Ordering::Relaxed), 1);
    let invalid = SessionId::new("invalid").unwrap();
    assert!(handle.propose(DomainRevision::default(), &invalid).is_err());
    let raw = DomainSnapshot::new(
        definition.identity().clone(),
        DomainStateValue::encode(&invalid).unwrap(),
    );
    assert!(handle.decode(&raw).is_err());
    assert!(catalog.validate_snapshot(&raw).is_err());
}

#[test]
fn admission_checks_order_sensitive_state_even_when_the_json_objects_compare_equal() {
    use rsi_agent_composition_protocol::DomainValidation;
    use rsi_agent_session_protocol::{DomainSnapshot, DomainStateValue};
    use serde_json::{Value, json};

    let definition = DomainDefinition::new(
        DomainIdentity::new("ordered", 1).unwrap(),
        &json!({"first": 1, "last": 2}),
        DomainValidation::NoReferences(|value: &Value| {
            if value
                .as_object()
                .and_then(|map| map.keys().next())
                .is_some_and(|key| key == "first")
            {
                Ok(())
            } else {
                Err("unexpected order".into())
            }
        }),
    )
    .unwrap();
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let reordered = DomainSnapshot::new(
        definition.identity().clone(),
        DomainStateValue::new(json!({"last": 2, "first": 1})).unwrap(),
    );
    assert_eq!(catalog.baseline()[0], reordered);
    assert!(catalog.validate_snapshot(&reordered).is_err());
}

#[test]
fn current_codec_validates_persisted_references_across_repeated_generations() {
    use rsi_agent_composition_protocol::DomainValidation;
    use rsi_agent_session_protocol::{DomainSnapshot, SessionId};
    // Repeated discarded generations do not accumulate a process-wide codec registry.
    for _ in 0..300 {
        let definition = DomainDefinition::new(
            DomainIdentity::new("reference-contract", 1).unwrap(),
            &SessionId::new("child").unwrap(),
            DomainValidation::WithReferences(|id, refs| {
                refs.map_or(Ok(()), |refs| refs.session(id))
            }),
        )
        .unwrap();
        let catalog = DomainCatalog::new([definition.registration()]).unwrap();
        let snapshot = catalog.baseline()[0].clone();
        assert_eq!(snapshot.references().iter().count(), 1);
        catalog.validate_snapshot(&snapshot).unwrap();
        let stripped = DomainSnapshot::new(snapshot.identity().clone(), snapshot.state().clone());
        assert!(catalog.validate_snapshot(&stripped).is_err());
        drop(definition);
        drop(catalog);
    }
}

#[test]
fn rebind_inserts_only_missing_defaults_and_rejects_invalid_captured_values() {
    use rsi_agent_composition_protocol::{DomainBaseline, DomainValidation};
    let domain = |name: &str, value: bool| {
        DomainDefinition::new(
            DomainIdentity::new(name, 1).unwrap(),
            &value,
            DomainValidation::NoReferences(|_| Ok(())),
        )
        .unwrap()
        .registration()
    };
    let saved =
        DomainBaseline::new(DomainCatalog::new([domain("b", true), domain("d", true)]).unwrap())
            .unwrap();
    let extended =
        DomainCatalog::new(["a", "b", "c", "d", "e"].map(|name| domain(name, false))).unwrap();
    let expected = DomainBaseline::new(
        DomainCatalog::new(
            ["a", "b", "c", "d", "e"].map(|name| domain(name, matches!(name, "b" | "d"))),
        )
        .unwrap(),
    )
    .unwrap();
    let changed = saved.rebind(extended).unwrap();
    assert_eq!(changed.commit(), expected.commit());
    let reject = DomainDefinition::new(
        DomainIdentity::new("d", 1).unwrap(),
        &false,
        DomainValidation::NoReferences(|v| {
            if *v {
                Err("unsupported state".into())
            } else {
                Ok(())
            }
        }),
    )
    .unwrap();
    let catalog = DomainCatalog::new([domain("b", false), reject.registration()]).unwrap();
    assert!(matches!(
        saved.rebind(catalog),
        Err(DomainError::InvalidState { .. })
    ));
    assert!(saved.initial_states().all(|s| s.state().value() == true));
}

#[test]
fn captured_baseline_rebind_preserves_state_and_resource_lifetime() {
    use rsi_agent_composition_protocol::{DomainBaseline, DomainValidation};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    static REBOUND_VALUES: AtomicUsize = AtomicUsize::new(0);
    let definition = DomainDefinition::new(
        DomainIdentity::new("captured", 1).unwrap(),
        &false,
        DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let original = DomainCatalog::new([definition.registration()]).unwrap();
    let proposal = original
        .bind(&definition)
        .unwrap()
        .propose(DomainRevision::new(0), &true)
        .unwrap();
    let owner = Arc::new(());
    let weak = Arc::downgrade(&owner);
    let mut baseline = DomainBaseline::new(original).unwrap();
    baseline.apply(&proposal).unwrap();
    baseline.retain(owner);
    assert!(baseline.rebind(DomainCatalog::default()).is_err());
    let replacement = DomainDefinition::new(
        DomainIdentity::new("captured", 1).unwrap(),
        &false,
        DomainValidation::NoReferences(|value| {
            if *value {
                REBOUND_VALUES.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        }),
    )
    .unwrap();
    let catalog = DomainCatalog::new([replacement.registration()]).unwrap();
    let rebound = baseline.rebind(catalog.clone()).unwrap();
    assert_eq!(REBOUND_VALUES.load(Ordering::Relaxed), 1);
    assert!(std::ptr::eq(
        baseline.commit().unwrap().updates(),
        rebound.commit().unwrap().updates()
    ));
    let unchanged = rebound.rebind(catalog.clone()).unwrap();
    assert_eq!(REBOUND_VALUES.load(Ordering::Relaxed), 1);
    drop(unchanged);
    assert!(
        catalog
            .bind(&replacement)
            .unwrap()
            .decode(rebound.initial_state("captured").unwrap())
            .unwrap()
    );
    drop(baseline);
    assert!(weak.upgrade().is_some());
    drop(rebound);
    assert!(weak.upgrade().is_none());
}

#[test]
fn inherit_transformed_enforces_generation_uniqueness_and_cas_leases_for_plugin_records() {
    use rsi_agent_composition_protocol::{DomainBaseline, plugin_records_domain};
    use rsi_agent_session_protocol::{
        DomainRevision, PluginProducerId, PluginRecordSegment, PluginRecords, ProducerPluginRecords,
    };
    use std::{collections::BTreeMap, sync::Arc};

    let def1 = plugin_records_domain().unwrap();
    let cat1 = DomainCatalog::new([def1.registration()]).unwrap();
    let handle1 = cat1.bind(&def1).unwrap();

    let def2 = plugin_records_domain().unwrap();
    let cat2 = DomainCatalog::new([def2.registration()]).unwrap();
    let handle2 = cat2.bind(&def2).unwrap();

    let mut prod_map = BTreeMap::new();
    prod_map.insert(
        PluginProducerId::new("ext.test").unwrap(),
        ProducerPluginRecords {
            segments: vec![PluginRecordSegment {
                first: 0,
                count: 1,
                first_fact_anchor: 2,
                last_fact_anchor: 4,
                sha256: "a".repeat(64),
                byte_len: 128,
            }],
            sessions: vec![],
            checkpoint: None,
        },
    );
    let proposed_state = PluginRecords {
        producers: prod_map,
    };

    // 1. Stale / wrong-generation handle proposal is rejected with `WrongGeneration`!
    let wrong_gen_proposal = handle1
        .propose(DomainRevision::new(0), &proposed_state)
        .unwrap();
    let mut baseline = DomainBaseline::new(cat2.clone()).unwrap();
    assert!(matches!(
        baseline.inherit_transformed(&[], &[wrong_gen_proposal]),
        Err(DomainError::WrongGeneration)
    ));

    // 2. Non-zero expected_revision on fork baseline is rejected!
    let bad_rev_proposal = handle2
        .propose(DomainRevision::new(1), &proposed_state)
        .unwrap();
    assert!(
        baseline
            .inherit_transformed(&[], &[bad_rev_proposal])
            .is_err()
    );

    // 3. Duplicate proposals for `rsi.plugin-records` are rejected with `Duplicate`!
    let cas_lease = Arc::new(String::from("cas-lease-pin"));
    let weak_lease = Arc::downgrade(&cas_lease);
    let valid_proposal = handle2
        .propose(DomainRevision::new(0), &proposed_state)
        .unwrap()
        .with_retained(cas_lease);
    assert!(matches!(
        baseline.inherit_transformed(&[], &[valid_proposal.clone(), valid_proposal.clone()]),
        Err(DomainError::Duplicate(_))
    ));

    // 4. Valid transformed proposal retains CAS lease through fork `DomainBaseline` rebind & drop!
    baseline
        .inherit_transformed(&[], std::slice::from_ref(&valid_proposal))
        .unwrap();
    drop(valid_proposal);
    assert!(
        weak_lease.upgrade().is_some(),
        "inherited DomainBaseline must retain proposal CAS lease until committed/dropped"
    );
    assert_eq!(baseline.initial_states().len(), 1);
    let rebound = baseline.rebind(cat2).unwrap();
    drop(baseline);
    assert!(weak_lease.upgrade().is_some());
    drop(rebound);
    assert!(weak_lease.upgrade().is_none());
}
