use rsi_agent_session_protocol::{
    DomainIdentity, DomainRevision, DomainSnapshot, DomainStateValue, MAXIMUM_DOMAIN_STATE_BYTES,
};

#[test]
fn bounded_measurement_stops_at_the_compact_wire_limit() {
    use rsi_agent_session_protocol::bounded_compact_json_len;
    let value = serde_json::json!({"quoted": ["\u{1}", "\\", "\"", "🌲"]});
    let size = serde_json::to_vec(&value).unwrap().len();
    assert_eq!(bounded_compact_json_len(&value, size).unwrap(), size);
    assert!(bounded_compact_json_len(&value, size - 1).is_err());
}

#[test]
fn snapshot_encoding_compares_nested_key_order_number_text_and_edges() {
    let snapshot = |text: &str, version| {
        DomainSnapshot::new(
            DomainIdentity::new("settings", version).unwrap(),
            DomainStateValue::new(serde_json::from_str(text).unwrap()).unwrap(),
        )
    };
    let text = r#"[{"a":1.00,"b":2}]"#;
    let original = snapshot(text, 1);
    let mut edges = rsi_agent_session_protocol::ReferenceCollector::default();
    edges.cas(&"a".repeat(64), 1).unwrap();
    for other in [
        original.clone(),
        snapshot(text, 1),
        snapshot(r#"[{"b":2,"a":1.00}]"#, 1),
        snapshot(r#"[{"a":1.0,"b":2}]"#, 1),
        snapshot(r#"[{"a":1.01,"b":2}]"#, 1),
        snapshot(text, 2),
        original.clone().with_references(edges),
    ] {
        assert_eq!(
            original.same_encoding(&other),
            serde_json::to_vec(&original).unwrap() == serde_json::to_vec(&other).unwrap()
        );
    }
}

#[test]
fn domain_snapshot_copies_share_canonical_edges_and_keep_the_exact_length() {
    use rsi_agent_session_protocol::{ReferenceCollector, SessionId};
    let empty = DomainSnapshot::new(
        DomainIdentity::new("test", 12).unwrap(),
        DomainStateValue::new(serde_json::json!({"a":true})).unwrap(),
    );
    let mut wire = serde_json::to_value(&empty).unwrap();
    assert_eq!(wire["references"], serde_json::json!([]));
    wire.as_object_mut().unwrap().remove("references");
    assert!(serde_json::from_value::<DomainSnapshot>(wire.clone()).is_err());
    wire["references"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<DomainSnapshot>(wire).is_err());

    let mut edges = ReferenceCollector::default();
    edges.cas(&"b".repeat(64), 10).unwrap();
    edges.session(&SessionId::new("s").unwrap()).unwrap();
    let snapshot = empty.clone().with_references(edges);
    let bytes = serde_json::to_vec(&snapshot).unwrap();
    let decoded: DomainSnapshot = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, snapshot);
    for original in [snapshot, decoded] {
        let copy = original.clone();
        assert!(std::ptr::eq(original.references(), copy.references()));
        assert_eq!(
            original.with_references(ReferenceCollector::default()),
            empty
        );
        assert_eq!(copy.encoded_len(), bytes.len());
        assert_eq!(serde_json::to_vec(&copy).unwrap(), bytes);
    }
}

#[test]
fn aggregate_domain_references_are_rejected_before_publication() {
    use rsi_agent_session_protocol::*;
    let updates = (0..3)
        .map(|domain| {
            let mut references = ReferenceCollector::default();
            for index in 0..400 {
                references
                    .session(&SessionId::new(format!("ref-{}", domain * 400 + index)).unwrap())
                    .unwrap();
            }
            DomainStateUpdate::introduced(
                1,
                DomainSnapshot::new(
                    DomainIdentity::new(format!("domain-{domain}"), 1).unwrap(),
                    DomainStateValue::new(false.into()).unwrap(),
                )
                .with_references(references),
            )
            .unwrap()
        })
        .collect();
    assert!(DomainStateCommit::new(None, DomainMutationSource::Baseline, updates).is_err());
}

#[test]
fn repeated_edges_across_domains_count_once_and_lengths_include_both_record_types() {
    use rsi_agent_session_protocol::*;
    let mut refs = ReferenceCollector::default();
    refs.session(&SessionId::new("x".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap())
        .unwrap();
    for index in 1..MAXIMUM_RECORD_REFERENCES {
        let bytes = match index {
            1 => 64 * 1024 * 1024,
            _ => index as u64,
        };
        refs.cas(&format!("{index:064x}"), bytes).unwrap();
    }
    let make = |id: &str, version, references| {
        let snapshot = DomainSnapshot::new(
            DomainIdentity::new(id, version).unwrap(),
            DomainStateValue::new(serde_json::json!("中文")).unwrap(),
        )
        .with_references(references);
        let wire = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(snapshot.encoded_len(), wire.len());
        let decoded: DomainSnapshot = serde_json::from_slice(&wire).unwrap();
        assert_eq!(decoded.encoded_len(), wire.len());
        DomainStateUpdate::initial(decoded)
    };
    let first = make("a", 9, refs.clone());
    let second = make(&"b".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES), 10, refs);
    let commit =
        DomainStateCommit::new(None, DomainMutationSource::Baseline, vec![first, second]).unwrap();
    let wire = serde_json::to_vec(&commit).unwrap();
    assert_eq!(
        serde_json::from_slice::<DomainStateCommit>(&wire).unwrap(),
        commit
    );
    let mut extra = ReferenceCollector::default();
    extra.cas(&format!("{:064x}", 1), 1).unwrap();
    let mut updates = commit.updates().to_vec();
    updates.push(make("z", u32::MAX, extra));
    assert!(DomainStateCommit::new(None, DomainMutationSource::Baseline, updates).is_err());
}

#[test]
fn domain_names_keep_their_wire_identity_and_share_long_values() {
    use rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
    let long = "x".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES);
    let identity = DomainIdentity::new(&long, u32::MAX).unwrap();
    let cloned = identity.clone();
    assert!(std::ptr::eq(identity.id(), cloned.id()));
    let json = serde_json::to_vec(&identity).unwrap();
    assert_eq!(
        json,
        format!(r#"{{"id":"{long}","version":4294967295}}"#).as_bytes()
    );
    assert_eq!(
        serde_json::from_slice::<DomainIdentity>(&json).unwrap(),
        identity
    );
    for invalid in ["a/b".to_owned(), long + "x"] {
        let wire = serde_json::json!({"id": invalid, "version":1});
        assert!(serde_json::from_value::<DomainIdentity>(wire).is_err());
    }
}

#[test]
fn snapshot_size_matches_wire_for_bounded_state_values() {
    for value in [
        serde_json::Value::Null,
        serde_json::json!(u64::MAX),
        serde_json::json!({"escaped": "\n\t\"\\中文", "nested": [{"n": -1.25}, false]}),
        serde_json::json!("x".repeat(MAXIMUM_DOMAIN_STATE_BYTES - 2)),
    ] {
        let snapshot = DomainSnapshot::new(
            DomainIdentity::new("sample.state", u32::MAX).unwrap(),
            DomainStateValue::new(value).unwrap(),
        );
        assert_eq!(
            snapshot.encoded_len(),
            serde_json::to_vec(&snapshot).unwrap().len()
        );
        let decoded: DomainSnapshot =
            serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
        assert_eq!(decoded.encoded_len(), snapshot.encoded_len());
    }
}

#[test]
fn taking_state_updates_preserves_a_shared_receipt_and_reuses_an_owned_batch() {
    use rsi_agent_session_protocol::{DomainMutationSource, DomainStateCommit, DomainStateUpdate};
    let snapshot = DomainSnapshot::new(
        DomainIdentity::new("example.plan", 1).unwrap(),
        DomainStateValue::new(serde_json::json!(true)).unwrap(),
    );
    let commit = DomainStateCommit::new(
        None,
        DomainMutationSource::Baseline,
        vec![DomainStateUpdate::initial(snapshot)],
    )
    .unwrap();
    let updates = commit.updates().as_ptr();
    assert_eq!(commit.clone().into_updates(), commit.updates());
    let owned = commit.into_updates();
    assert_eq!(owned.as_ptr(), updates);
}

#[test]
fn updates_require_advanced_revisions_and_explicit_wire_successors() {
    use rsi_agent_session_protocol::*;
    let snapshot = DomainSnapshot::new(
        DomainIdentity::new("policy", 1).unwrap(),
        DomainStateValue::new(true.into()).unwrap(),
    );
    let initial = DomainStateUpdate::initial(snapshot.clone());
    assert_eq!(
        initial,
        DomainStateUpdate::new(DomainRevision::new(0), snapshot.clone()).unwrap()
    );
    assert!(DomainStateUpdate::new(DomainRevision::new(u64::MAX), snapshot.clone()).is_err());
    let update = DomainStateUpdate::new(DomainRevision::new(7), snapshot.clone()).unwrap();
    let wire = serde_json::to_value(&update).unwrap();
    assert_eq!(
        serde_json::from_value::<DomainStateUpdate>(wire.clone()).unwrap(),
        update
    );
    for successor in [0, 6, 7, 9] {
        let mut invalid = wire.clone();
        invalid["revision"] = successor.into();
        assert!(serde_json::from_value::<DomainStateUpdate>(invalid).is_err());
    }
    let mut missing = wire;
    missing.as_object_mut().unwrap().remove("revision");
    assert!(serde_json::from_value::<DomainStateUpdate>(missing).is_err());
    assert!(DomainStateUpdate::introduced(0, snapshot).is_err());
}

#[test]
#[allow(clippy::too_many_lines)]
fn input_only_commits_bind_provenance_and_cannot_be_emptied() {
    use rsi_agent_session_protocol::*;
    let invocation = SessionCommandInvocation {
        command: ContributionId::new("fixture.inject").unwrap(),
        request_id: DomainRequestId::new("context").unwrap(),
        expected_revision: CommandRevision::Durable { control_seq: 1 },
        arguments: CommandArguments::new(serde_json::json!({"text":"boundary"})).unwrap(),
    };
    let provenance = CommandMessageSource {
        command: invocation.command.clone(),
        request_id: invocation.request_id.clone(),
        invocation_sha256: invocation.digest().unwrap(),
        ordinal: 0,
        attribution: Some(std::sync::Arc::new(MessageAttribution {
            id: "original:context".into(),
            source: serde_json::json!({"kind":"plugin:context","label":"原始来源"}),
        })),
    };
    let input = CommandMessage {
        message: AgentMessage {
            message_id: provenance.message_id().unwrap(),
            source: AgentMessageSource::Command { source: provenance },
            content: vec![
                AgentMessageContent::Text {
                    text: "boundary".into(),
                },
                AgentMessageContent::Text {
                    text: "second block".into(),
                },
            ],
            options: MessageOptions::default(),
        }
        .into(),
        delivery: MessageDelivery::NextStep,
    };
    let first = CommandMessage {
        delivery: MessageDelivery::NextTurn,
        ..input.clone()
    };
    let initial = |request, messages| {
        DomainStateCommit::new_with_command_inputs(
            request,
            DomainMutationSource::Baseline,
            vec![],
            messages,
        )
    };
    let id = Some(invocation.request_id.clone());
    assert!(initial(None, vec![first.clone()]).is_err());
    assert!(initial(id.clone(), vec![input.clone()]).is_err());
    assert!(
        initial(
            Some(DomainRequestId::new("wrong").unwrap()),
            vec![first.clone()]
        )
        .is_err()
    );
    let committed = initial(id, vec![first]).unwrap();
    let receipt = SessionCommandReceipt::committed(1, &committed).unwrap();
    assert_eq!(receipt.invocation_sha256(), invocation.digest().unwrap());
    assert!(SessionCommandReceipt::committed(2, &committed).is_err());
    assert_eq!(
        serde_json::from_value::<DomainStateCommit>(serde_json::to_value(&committed).unwrap())
            .unwrap(),
        committed
    );
    for (request, source) in [
        (None, DomainMutationSource::Baseline),
        (
            Some(invocation.request_id.clone()),
            DomainMutationSource::Command { invocation },
        ),
    ] {
        assert!(DomainStateCommit::new(request.clone(), source.clone(), vec![]).is_err());
        let commit = DomainStateCommit::new_with_command_inputs(
            request,
            source,
            vec![],
            vec![input.clone()],
        )
        .unwrap();
        let encoded = serde_json::to_value(&commit).unwrap();
        assert_eq!(
            serde_json::from_value::<DomainStateCommit>(encoded.clone()).unwrap(),
            commit
        );
        let mut removed = encoded.clone();
        removed["command_inputs"] = serde_json::json!([]);
        assert!(serde_json::from_value::<DomainStateCommit>(removed).is_err());
        let mut changed = encoded.clone();
        changed["command_inputs"][0]["message"]["content"][0]["text"] = "different".into();
        assert!(serde_json::from_value::<DomainStateCommit>(changed).is_err());
        let mut changed = encoded.clone();
        changed["command_inputs"][0]["message"]["source"]["source"]["attribution"]["id"] =
            "different".into();
        assert!(serde_json::from_value::<DomainStateCommit>(changed).is_err());
        let mut changed = encoded;
        changed["command_inputs"][0]["message"]["source"]["source"]["attribution"]["source"] =
            serde_json::json!({"kind":"human"});
        assert!(serde_json::from_value::<DomainStateCommit>(changed).is_err());
    }
    assert!(
        DomainStateCommit::new_with_command_inputs(
            Some(DomainRequestId::new("turn").unwrap()),
            DomainMutationSource::Turn {
                turn_id: TurnId::new("turn").unwrap()
            },
            vec![],
            vec![input],
        )
        .is_err()
    );
}

#[test]
fn adopted_updates_and_removals_are_disjoint_by_name_even_across_versions() {
    use rsi_agent_session_protocol::{
        DomainStateCommit, DomainStateUpdate, GenerationSelection, TurnId,
    };
    let turn = TurnId::new("adopt").unwrap();
    let change = |removed: &[&str]| {
        let updates = ["b", "d", "f"].map(|id| {
            DomainStateUpdate::introduced(
                2,
                DomainSnapshot::new(
                    DomainIdentity::new(id, 1).unwrap(),
                    DomainStateValue::new(true.into()).unwrap(),
                ),
            )
            .unwrap()
        });
        DomainStateCommit::adopt_generation(
            GenerationSelection::new("c".repeat(64)).unwrap(),
            Some(turn.clone()),
            updates.into(),
            removed
                .iter()
                .map(|id| DomainIdentity::new(*id, 2).unwrap())
                .collect(),
        )
    };
    let valid = change(&["a", "c", "e", "g"]).unwrap();
    assert_eq!(valid.source().turn_id(), Some(&turn));
    assert_eq!(valid.removed().len(), 4);
    for conflict in ["b", "d", "f"] {
        assert!(
            change(&["a", conflict, "g"])
                .unwrap_err()
                .to_string()
                .contains("disjoint")
        );
    }
}

#[test]
fn recovery_receipts_validate_and_bind_exact_removed_owners() {
    use rsi_agent_session_protocol::{
        DomainMutationSource, DomainStateCommit, GenerationSelection,
    };
    let selection = GenerationSelection::new("a".repeat(64)).unwrap();
    let empty =
        DomainStateCommit::adopt_generation(selection.clone(), None, vec![], vec![]).unwrap();
    assert!(matches!(
        empty.source(),
        DomainMutationSource::Recovery { .. }
    ));
    let owners = ["a", "b"].map(|id| DomainIdentity::new(id, 1).unwrap());
    let removed =
        DomainStateCommit::adopt_generation(selection, None, vec![], owners.to_vec()).unwrap();
    assert_ne!(empty.request_sha256(), removed.request_sha256());
    let wire = serde_json::to_value(&removed).unwrap();
    assert_eq!(
        serde_json::from_value::<DomainStateCommit>(wire.clone()).unwrap(),
        removed
    );
    let mut wrong_version = wire.clone();
    wrong_version["removed"][0]["version"] = 2.into();
    assert!(
        serde_json::from_value::<DomainStateCommit>(wrong_version)
            .unwrap_err()
            .to_string()
            .contains("digest")
    );
    let mut reordered = wire.clone();
    reordered["removed"].as_array_mut().unwrap().reverse();
    assert!(
        serde_json::from_value::<DomainStateCommit>(reordered)
            .unwrap_err()
            .to_string()
            .contains("sorted")
    );
    let mut misplaced = wire;
    misplaced["fact_span"] =
        serde_json::json!({"first_seq":1,"count":1,"bodies_sha256":"0".repeat(64)});
    assert!(
        serde_json::from_value::<DomainStateCommit>(misplaced)
            .unwrap_err()
            .to_string()
            .contains("only a Turn")
    );
}

#[test]
fn mixed_domain_receipts_bind_fact_bodies_but_not_allocated_positions() {
    use rsi_agent_session_protocol::{
        DomainFactSpan, DomainFactSpanBuilder, DomainMutationSource, DomainRequestId,
        DomainStateCommit, DomainStateUpdate, MAXIMUM_FACTS_PER_READ, SessionFact, SessionFactBody,
        StepId, TurnId,
    };
    let turn = TurnId::new("mixed-turn").unwrap();
    let fact = |seq, timestamp, step: &str| {
        SessionFact::new(
            seq,
            timestamp,
            SessionFactBody::StepStarted {
                turn_id: turn.clone(),
                step_id: StepId::new(step).unwrap(),
            },
        )
        .unwrap()
    };
    let commit = DomainStateCommit::new(
        Some(DomainRequestId::new("mixed").unwrap()),
        DomainMutationSource::Turn {
            turn_id: turn.clone(),
        },
        vec![
            DomainStateUpdate::new(
                DomainRevision::new(1),
                DomainSnapshot::new(
                    DomainIdentity::new("a", 1).unwrap(),
                    DomainStateValue::new(true.into()).unwrap(),
                ),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let first = fact(2, 3, "a");
    let request = |turn, facts: &[&SessionFact]| {
        DomainStateCommit::turn_request(
            DomainRequestId::new("mixed").unwrap(),
            turn,
            commit.updates().to_vec(),
            facts.iter().copied(),
        )
    };
    let bound = request(turn.clone(), &[&first]).unwrap();
    assert_eq!(request(turn.clone(), &[]).unwrap(), commit);
    assert!(request(TurnId::new("another-turn").unwrap(), &[&first]).is_err());
    let moved = request(turn.clone(), &[&fact(20, 99, "a")]).unwrap();
    assert_eq!(bound.request_sha256(), moved.request_sha256());
    assert_ne!(bound.fact_span(), moved.fact_span());
    assert_ne!(bound.request_sha256(), commit.request_sha256());
    assert_ne!(
        bound.request_sha256(),
        request(turn.clone(), &[&fact(2, 3, "b")])
            .unwrap()
            .request_sha256()
    );
    let mut stream = DomainFactSpanBuilder::default();
    stream.push(&first).unwrap();
    assert_eq!(Some(&stream.finish().unwrap()), bound.fact_span());
    assert!(commit.fact_span().is_none());
    assert!(DomainFactSpanBuilder::default().finish().is_err());
    let gap = fact(4, 3, "b");
    let mut consumed = 0;
    let invalid = std::iter::once(&first)
        .chain(std::iter::repeat(&gap))
        .inspect(|_| consumed += 1);
    assert!(
        DomainStateCommit::turn_request(
            DomainRequestId::new("mixed").unwrap(),
            turn.clone(),
            commit.updates().to_vec(),
            invalid,
        )
        .is_err()
    );
    assert_eq!(consumed, 2);
    let contiguous: Vec<_> = (1..=MAXIMUM_FACTS_PER_READ as u64 + 1)
        .map(|seq| fact(seq, 3, "bounded"))
        .collect();
    assert_eq!(
        DomainFactSpan::for_turn(&turn, &contiguous[..MAXIMUM_FACTS_PER_READ])
            .unwrap()
            .unwrap()
            .count(),
        MAXIMUM_FACTS_PER_READ as u64
    );
    assert!(DomainFactSpan::for_turn(&turn, &contiguous).is_err());
    assert_eq!(
        serde_json::from_value::<DomainStateCommit>(serde_json::to_value(&bound).unwrap()).unwrap(),
        bound
    );
    let mut tampered = serde_json::to_value(&bound).unwrap();
    tampered["fact_span"]["bodies_sha256"] = "0".repeat(64).into();
    assert!(serde_json::from_value::<DomainStateCommit>(tampered).is_err());
}

#[test]
fn durable_fact_spans_require_bounded_coordinates_and_lowercase_digests() {
    use rsi_agent_session_protocol::DomainFactSpan;
    for span in [
        serde_json::json!({"first_seq":1,"count":1,"bodies_sha256":"F".repeat(64)}),
        serde_json::json!({"first_seq":0,"count":1,"bodies_sha256":"0".repeat(64)}),
        serde_json::json!({"first_seq":1,"count":513,"bodies_sha256":"0".repeat(64)}),
        serde_json::json!({"first_seq":u64::MAX,"count":2,"bodies_sha256":"0".repeat(64)}),
    ] {
        assert!(serde_json::from_value::<DomainFactSpan>(span).is_err());
    }
}

#[test]
fn opaque_domain_states_validate_identity_revision_and_json_at_decode() {
    let null = DomainSnapshot::new(
        DomainIdentity::new("example.plan", 1).unwrap(),
        DomainStateValue::new(serde_json::Value::Null).unwrap(),
    );
    let encoded = serde_json::to_string(&null).unwrap();
    assert_eq!(
        encoded,
        r#"{"identity":{"id":"example.plan","version":1},"state":null,"references":[]}"#
    );
    assert_eq!(
        serde_json::from_str::<DomainSnapshot>(&encoded).unwrap(),
        null
    );
    assert!(
        serde_json::from_str::<DomainSnapshot>(r#"{"identity":{"id":"example.plan","version":1}}"#)
            .is_err()
    );
    for identity in [
        r#"{"id":"example.plan","version":0}"#,
        r#"{"id":"","version":1}"#,
        r#"{"id":"example.plan","version":1,"alias":2}"#,
    ] {
        assert!(serde_json::from_str::<DomainIdentity>(identity).is_err());
    }
    assert_eq!(
        DomainRevision::new(0).next().unwrap(),
        DomainRevision::new(1)
    );
    assert!(DomainRevision::new(u64::MAX).next().is_err());
    // Unknown versions remain readable as opaque history, with no codec fallback.
    assert!(DomainIdentity::new("example.plan", 912).is_ok());
}

#[test]
fn domain_lengths_follow_the_retained_value_after_duplicate_and_escape_decoding() {
    struct Repeated;
    impl serde::Serialize for Repeated {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap as _;
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry("key", "superseded")?;
            map.serialize_entry("key", "树")?;
            map.end()
        }
    }
    let typed = DomainStateValue::encode(&Repeated).unwrap();
    let parsed: DomainStateValue =
        serde_json::from_str(r#"{ "key": "superseded", "key": "\u6811" }"#).unwrap();
    assert_eq!(typed, parsed);
    assert_eq!(DomainStateValue::from_bounded(&Repeated).unwrap(), parsed);
    assert_eq!(typed.value(), &serde_json::json!({"key": "树"}));
    assert_eq!(
        typed.encoded_len(),
        serde_json::to_vec(typed.value()).unwrap().len()
    );
    assert!(typed.encoded_len() < serde_json::to_vec(&Repeated).unwrap().len());
}

#[test]
fn complete_domain_value_limits_apply_to_constructors_encoding_and_decode() {
    let fitting = "x".repeat(MAXIMUM_DOMAIN_STATE_BYTES - 2);
    let state = DomainStateValue::encode(&fitting).unwrap();
    assert_eq!(state.encoded_len(), MAXIMUM_DOMAIN_STATE_BYTES);
    assert_eq!(DomainStateValue::from_bounded(&fitting).unwrap(), state);
    let oversized = format!("{fitting}x");
    assert!(DomainStateValue::encode(&oversized).is_err());
    assert!(DomainStateValue::from_bounded(&oversized).is_err());
    assert!(DomainStateValue::new(oversized.clone().into()).is_err());
    assert!(
        serde_json::from_str::<DomainStateValue>(&serde_json::to_string(&oversized).unwrap())
            .is_err()
    );
    let mut nested = serde_json::Value::Null;
    for _ in 0..66 {
        nested = serde_json::json!([nested]);
    }
    assert!(DomainStateValue::from_bounded(&nested).is_err());
    assert!(DomainStateValue::new(nested).is_err());
    assert!(DomainStateValue::new(serde_json::json!(vec![0; 65_537])).is_err());
}

#[test]
fn domain_commit_identity_binds_the_entire_distinct_domain_request() {
    use rsi_agent_session_protocol::{
        DomainMutationSource, DomainRequestId, DomainStateCommit, DomainStateUpdate, TurnId,
    };
    let update = DomainStateUpdate::new(
        DomainRevision::new(3),
        DomainSnapshot::new(
            DomainIdentity::new("example.plan", 1).unwrap(),
            DomainStateValue::new(serde_json::json!({"enabled": true})).unwrap(),
        ),
    )
    .unwrap();
    let source = DomainMutationSource::Turn {
        turn_id: TurnId::new("turn-a").unwrap(),
    };
    let request = DomainRequestId::new("request-a").unwrap();
    let commit = DomainStateCommit::new(Some(request), source, vec![update.clone()]).unwrap();
    assert_eq!(commit.updates()[0].revision(), DomainRevision::new(4));
    let mut encoded = serde_json::to_value(&commit).unwrap();
    assert_eq!(
        serde_json::from_value::<DomainStateCommit>(encoded.clone()).unwrap(),
        commit
    );
    encoded["updates"][0]["snapshot"]["state"]["enabled"] = false.into();
    assert!(serde_json::from_value::<DomainStateCommit>(encoded).is_err());
    assert!(
        DomainStateCommit::new(
            commit.request_id().cloned(),
            commit.source().clone(),
            vec![update.clone(), update]
        )
        .is_err()
    );
    assert!(
        DomainStateCommit::new(None, commit.source().clone(), commit.updates().to_vec()).is_err()
    );
    assert!(
        DomainStateCommit::new(
            commit.request_id().cloned(),
            DomainMutationSource::Baseline,
            commit.updates().to_vec()
        )
        .is_err()
    );
    let baseline_update = DomainStateUpdate::new(
        DomainRevision::new(0),
        commit.updates()[0].snapshot().clone(),
    )
    .unwrap();
    assert!(
        DomainStateCommit::new(
            None,
            DomainMutationSource::Baseline,
            vec![baseline_update.clone()]
        )
        .is_ok()
    );
    assert!(
        DomainStateCommit::new(
            commit.request_id().cloned(),
            commit.source().clone(),
            vec![baseline_update]
        )
        .is_err()
    );
}
