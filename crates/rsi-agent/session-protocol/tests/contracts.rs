use rsi_agent_session_protocol::*;
use rsi_ai_protocol::{AiCapability, ImageRequest, ModelRef, PreparedCallSnapshot, RetryPolicy};
use rsi_media_protocol::{MediaId, MediaRef};
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{ToolContent, ToolResult, ToolResultIdentity};
use serde_json::json;

#[test]
fn diagnostics_borrow_safe_prefixes_and_stop_before_a_partial_replacement() {
    let safe = "a".repeat(MAXIMUM_AGENT_DIAGNOSTIC_BYTES - 2);
    let text = format!("{safe}界\0");
    let prefix = diagnostic_text(&text);
    assert!(matches!(prefix, std::borrow::Cow::Borrowed(_)));
    assert_eq!(prefix, safe);
    assert_eq!(diagnostic_text(&format!("{safe}\u{7f}")), safe);
    assert_eq!(diagnostic_text("ab\0字\u{7f}"), "ab�字�");
    assert_eq!(diagnostic_text(""), "");
}

#[test]
fn safe_mailbox_text_rejects_nul_and_del_in_utf8() {
    for text in ["\0字", "字\u{7f}", "字\0😀", "😀\u{7f}字"] {
        assert!(validate_agent_message_text(text).is_err());
    }
    assert!(validate_agent_message_text("字\t😀\u{80}\u{1f}").is_ok());
}

#[test]
fn identifiers_keep_their_wire_text_without_copying_long_names() {
    let name = "x".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES);
    let id = SessionId::new(&name).unwrap();
    let wire = serde_json::to_string(&id).unwrap();
    assert_eq!(wire, serde_json::to_string(&name).unwrap());
    let restored = serde_json::from_str::<SessionId>(&wire).unwrap();
    assert_eq!(restored, id);
    let cloned = restored.clone();
    assert!(std::ptr::eq(restored.as_str(), cloned.as_str()));

    for invalid in ["", "bad/name", "é", &format!("{name}x")] {
        assert!(SessionId::new(invalid).is_err());
        assert!(serde_json::from_value::<SessionId>(json!(invalid)).is_err());
    }
}

#[test]
fn a_staged_effect_and_its_domain_request_keep_one_identity() {
    let effect = EffectId::new("effect-0123456789abcdef-1").unwrap();
    let request = DomainRequestId::from(effect.clone());
    assert!(std::ptr::eq(effect.as_str(), request.as_str()));
    assert_eq!(EffectId::from(request), effect);
}

#[test]
fn cancellation_fact_preserves_hook_text_and_native_diagnostics() {
    for reason in [
        json!({"kind":"hook","reason":format!("  插件\n{}", "大".repeat(4096))}),
        json!({"kind":"user"}),
        json!({"kind":"disposed"}),
        json!({"kind":"parent"}),
        json!("native stop"),
        json!(null),
    ] {
        let wire = json!({"type":"cancel_requested","seq":1,"timestamp_ms":1,"turn_id":"turn","reason":reason});
        let fact: SessionFact = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(fact).unwrap(), wire);
    }
}

#[test]
fn automatic_compaction_installation_references_an_earlier_settlement() {
    let fact = SessionFact::new(
        11,
        1,
        SessionFactBody::ContextCompactionInstalled {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("summary").unwrap(),
            settlement_seq: 10,
        },
    )
    .unwrap();
    let wire = serde_json::to_value(&fact).unwrap();
    assert_eq!(
        serde_json::from_value::<SessionFact>(wire.clone()).unwrap(),
        fact
    );
    for invalid in [0, 11, 12] {
        let mut bad = wire.clone();
        bad["settlement_seq"] = invalid.into();
        assert!(serde_json::from_value::<SessionFact>(bad).is_err());
    }
}

#[test]
fn step_names_preserve_definition_spelling_and_check_untrusted_strings() {
    for name in [
        "Aa.0_-",
        &"q".repeat(rsi_tools_protocol::MAXIMUM_TOOL_IDENTIFIER_BYTES),
    ] {
        let definition = rsi_tools_protocol::ToolDefinition::new(name, "", json!(true)).unwrap();
        let offered = StepToolName::from(&definition);
        assert_eq!(offered.as_str(), name);
        assert_eq!(serde_json::to_value(&offered).unwrap(), name);
        assert_eq!(
            serde_json::from_value::<StepToolName>(json!(name)).unwrap(),
            offered
        );
    }
    for name in [
        "",
        "-cmd",
        "a b",
        "a:b",
        &"q".repeat(rsi_tools_protocol::MAXIMUM_TOOL_IDENTIFIER_BYTES + 1),
    ] {
        assert!(StepToolName::new(name).is_err());
        assert!(serde_json::from_value::<StepToolName>(json!(name)).is_err());
    }
}

#[test]
fn indexed_decoding_ends_before_the_next_ordinary_input() {
    let step = SessionFactBody::StepPrepared {
        turn_id: TurnId::new("turn").unwrap(),
        step_id: StepId::new("step").unwrap(),
        names: [StepToolName::new("read").unwrap()].into(),
        application: None,
        prompt: None,
    };
    let bytes = serde_json::to_vec(&step).unwrap();
    assert_eq!(SessionFactBody::from_indexed_json(&bytes).unwrap(), step);
    let reject = || assert!(serde_json::from_str::<StepToolName>(r#""-bad""#).is_err());
    reject();
    assert!(AgentControlRecordBody::from_indexed_json(b"{").is_err());
    reject();
}

#[test]
fn application_bindings_retain_only_selected_unambiguous_identities() {
    let fact = SessionFact::new(
        1,
        1,
        SessionFactBody::StepPrepared {
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            names: ["read", "write"]
                .map(|name| StepToolName::new(name).unwrap())
                .into(),
            prompt: Some(rsi_agent_session_protocol::StepPrompt::AppendToHeader {
                sections: vec![],
            }),
            application: Some(ApplicationToolView::Ready {
                generation: "worker".into(),

                tools: [ApplicationToolBinding {
                    name: "read".into(),
                    registration: "occurrence".into(),
                    owner: "owner".into(),
                }]
                .into(),
            }),
        },
    )
    .unwrap();
    let wire = serde_json::to_value(&fact).unwrap();
    assert_eq!(wire["names"], json!(["read", "write"]));
    let longest = "z".repeat(rsi_tools_protocol::MAXIMUM_TOOL_IDENTIFIER_BYTES);
    let mut boundary = wire.clone();
    boundary["names"] = json!(["read", longest]);
    let restored = serde_json::from_value::<SessionFact>(boundary.clone()).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), boundary);
    for names in [
        json!(["read", format!("{longest}z")]),
        json!(["read", "w rite"]),
        json!(["read", "read"]),
        json!(["write", "read"]),
        json!(["_write", "read"]),
        json!(
            (0..=rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS)
                .map(|i| format!("tool{i:05}"))
                .collect::<Vec<_>>()
        ),
    ] {
        let mut changed = wire.clone();
        changed["names"] = names;
        assert!(serde_json::from_value::<SessionFact>(changed).is_err());
    }
    assert_eq!(
        wire["application"]["tools"][0],
        json!({"name":"read", "registration":"occurrence", "owner":"owner"})
    );
    assert_eq!(
        serde_json::from_value::<SessionFact>(wire.clone()).unwrap(),
        fact
    );
    for invalid in ["unselected", "bad name", ""] {
        let mut changed = wire.clone();
        changed["application"]["tools"][0]["name"] = invalid.into();
        assert!(serde_json::from_value::<SessionFact>(changed).is_err());
    }
    for field in ["name", "registration", "owner"] {
        let mut changed = wire.clone();
        let mut second = json!({"name":"write", "registration":"other", "owner":"other"});
        second[field] = wire["application"]["tools"][0][field].clone();
        changed["application"]["tools"]
            .as_array_mut()
            .unwrap()
            .push(second);
        assert!(serde_json::from_value::<SessionFact>(changed).is_err());
    }
    let mut obsolete = wire;
    obsolete["application"]["tools"][0]["definition"] =
        json!({"name":"read", "description":"read", "input_schema":{"type":"object"}});
    assert!(serde_json::from_value::<SessionFact>(obsolete).is_err());
}

#[test]
fn message_byte_count_and_owned_control_preserve_escaped_unicode_payload() {
    let message = AgentMessage {
        message_id: MessageId::new("bytes").unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "雪\n\"\\\t".repeat(1024),
        }],
        options: MessageOptions::default(),
    };
    assert_eq!(
        message.encoded_len().unwrap(),
        serde_json::to_vec(&message).unwrap().len()
    );
    let record = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::MessageAccepted {
            message: message.clone(),
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            root_session_id: SessionId::new("root").unwrap(),
            target: MessageTarget::NextTurn,
            wake_required: true,
        },
    )
    .unwrap();
    let AgentControlRecordBody::MessageAccepted {
        message: transferred,
        ..
    } = record.into_body()
    else {
        panic!("message acceptance");
    };
    assert_eq!(transferred, message);
}

#[test]
fn agent_path_compact_encoding_fits_its_protocol_owned_byte_bound() {
    for depth in 0..=MAXIMUM_AGENT_TREE_DEPTH {
        let path = AgentPath::new(vec![u16::MAX; depth]).unwrap();
        let encoded = serde_json::to_vec(&path).unwrap();
        assert!(encoded.len() <= AgentPath::MAXIMUM_JSON_BYTES);
        assert_eq!(serde_json::from_slice::<AgentPath>(&encoded).unwrap(), path);
    }
}

#[test]
fn current_header_policy_defaults_do_not_admit_older_formats() {
    let header = SessionHeader::new_local(
        SessionId::new("policy-defaults").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test").unwrap(),
        settings(),
    )
    .unwrap();
    let mut wire = serde_json::to_value(&header).unwrap();
    let settings = wire["settings"].as_object_mut().unwrap();
    assert!(settings.remove("output_budgets").is_some());
    assert_eq!(
        serde_json::from_value::<SessionHeader>(wire.clone()).unwrap(),
        header
    );
    wire["format_version"] = json!(SESSION_FORMAT_VERSION - 1);
    let error = serde_json::from_value::<SessionHeader>(wire).unwrap_err();
    assert!(error.to_string().contains("unsupported"), "{error}");
}

#[test]
fn idle_plugin_child_records_its_owner_and_inherits_the_protected_parent() {
    let parent = SessionHeader::new_local(
        SessionId::new("idle").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("parent").unwrap(),
        settings(),
    )
    .unwrap()
    .with_protection(SessionProtectionScope::new("automation", "source:rule").unwrap())
    .unwrap();
    let child = parent
        .plugin_child(
            SessionId::new("child").unwrap(),
            2,
            AgentPath::new(vec![1]).unwrap(),
            "research".into(),
            ExecutionOwner::Plugin {
                session_id: parent.session_id().clone(),
                plugin: "@example/reviewer".into(),
                tool: None,
            },
            PluginChildTarget {
                offered_tools: None,
                coordinates: None,
                preset: None,
                selection: ModelSelection::baseline(parent.settings()),
            },
        )
        .unwrap();
    assert!(child.history_origin().is_none());
    let origin = child.fork_origin().unwrap();
    assert_eq!(origin.parent.session_id(), parent.session_id());
    assert_eq!(origin.parent.fingerprint(), parent.fingerprint());
    assert_eq!(&origin.root_session_id, parent.session_id());
    assert_eq!(child.coordinates(), parent.coordinates());
    assert_eq!(child.protection(), parent.protection());
    assert_eq!(child.settings(), parent.settings());
    assert_eq!(child.agent_preset_id(), parent.agent_preset_id());
    let wire = serde_json::to_value(&child).unwrap();
    assert_eq!(
        wire["execution_owner"],
        json!({"kind":"plugin","session_id":"idle","plugin":"@example/reviewer"})
    );
    assert!(wire["fork_origin"]["origin"].get("history").is_none());
    assert_eq!(
        serde_json::from_value::<SessionHeader>(wire.clone()).unwrap(),
        child
    );
    for invalid in [
        json!({"kind":"plugin","session_id":"someone-else","plugin":"@example/reviewer"}),
        json!({"kind":"plugin","session_id":"idle","plugin":""}),
        json!({"kind":"turn_activation","session_id":"idle","turn_id":"invented"}),
        json!({"kind":"program_run","session_id":"idle","run_id":"invented","ordinal":1}),
    ] {
        let mut changed = wire.clone();
        changed["execution_owner"] = invalid;
        assert!(serde_json::from_value::<SessionHeader>(changed).is_err());
    }
}

#[test]
fn redirected_plugin_children_keep_the_creation_directory_across_nested_delegation() {
    let parent = SessionHeader::new_local(
        SessionId::new("parent").unwrap(),
        1,
        "/origin",
        AgentPresetId::new("standard").unwrap(),
        settings(),
    )
    .unwrap();
    let child_at = |parent: &SessionHeader, id: &str, segments: Vec<u16>, cwd: &str| {
        parent
            .plugin_child(
                SessionId::new(id).unwrap(),
                2,
                AgentPath::new(segments).unwrap(),
                id.into(),
                ExecutionOwner::Plugin {
                    session_id: parent.session_id().clone(),
                    plugin: "owner".into(),
                    tool: None,
                },
                PluginChildTarget {
                    offered_tools: None,
                    preset: None,
                    coordinates: Some(
                        ExecutionCoordinates::new(ExecutionLocation::Local, cwd).unwrap(),
                    ),
                    selection: ModelSelection::baseline(parent.settings()),
                },
            )
            .unwrap()
    };
    let child = child_at(&parent, "sibling", vec![1], "/sibling");
    let nested = child_at(&child, "nested", vec![1, 1], "/third");
    assert_eq!(nested.agent_root_id(), parent.session_id());
    assert_eq!(nested.agent_path().segments(), [1, 1]);
    let home = child_at(&child, "home", vec![1, 2], "/origin");
    assert_eq!(nested.canonical_cwd(), "/third");
    let fork = |restored| {
        let origin = ForkOrigin {
            parent: HistoryOrigin {
                parent_session_id: child.session_id().clone(),
                parent_header_fingerprint: child.fingerprint().to_owned(),
                point: ForkPoint::before(&TurnId::new("turn").unwrap()),
                resolved_after_seq: 0,
                resolved_fact_seq: 0,
                resolved_control_seq: 0,
                requested_turns: ForkTurnSelection::None,
                effective_turns: 0,
            }
            .into(),
            root_session_id: parent.session_id().clone(),
            path: AgentPath::new(vec![1, 3]).unwrap(),
            task_name: "delegated".into(),
        };
        child
            .forked_child(
                SessionId::new("delegated").unwrap(),
                3,
                origin,
                ModelSelection::baseline(child.settings()),
                restored,
            )
            .unwrap()
    };
    let active_fork = fork(None);
    let restored_fork = fork(Some(child.creation_coordinates()));
    assert_eq!(active_fork.canonical_cwd(), "/sibling");
    assert_eq!(restored_fork.canonical_cwd(), "/origin");
    for header in [
        &parent,
        &child,
        &nested,
        &home,
        &active_fork,
        &restored_fork,
    ] {
        assert_eq!(header.creation_cwd(), "/origin");
        let wire = serde_json::to_value(header).unwrap();
        assert_eq!(
            wire.get("creation_cwd").is_some(),
            header.canonical_cwd() != "/origin"
        );
        assert_eq!(
            serde_json::from_value::<SessionHeader>(wire).unwrap(),
            *header
        );
    }
    for (header, value) in [
        (&parent, "/other"),
        (&child, "relative"),
        (&child, "/sibling"),
    ] {
        let mut wire = serde_json::to_value(header).unwrap();
        wire["creation_cwd"] = json!(value);
        assert!(serde_json::from_value::<SessionHeader>(wire).is_err());
    }
}

fn assert_retry_source(parent: &SessionHeader, child: &SessionHeader) {
    let selection = ModelSelection::baseline(parent.settings());
    let preset = parent.agent_preset_id();
    let matches = |header: &SessionHeader| header.matches_spawn_source(parent, preset, &selection);
    assert!(matches(child));
    let mut different_source = serde_json::to_value(parent).unwrap();
    different_source["created_at_ms"] = json!(42);
    let different_source = serde_json::from_value(different_source).unwrap();
    assert!(!child.matches_spawn_source(&different_source, preset, &selection));
    assert!(matches(
        &child
            .clone()
            .with_delegated_policy(SandboxMode::ReadOnly, false, true)
            .unwrap()
    ));
    assert!(!child.matches_spawn_source(parent, &AgentPresetId::new("other").unwrap(), &selection));
    let mut other = selection.clone();
    other.model = ModelRef::new("route", "different").unwrap();
    assert!(!child.matches_spawn_source(parent, preset, &other));
    for (path, replacement) in [
        ("/settings/settings_id", json!("other")),
        ("/settings/system_prompt", json!("Different instructions")),
        (
            "/settings/sandbox",
            serde_json::to_value(SessionPermission::standard("workspace-write").unwrap()).unwrap(),
        ),
        ("/protection/key", json!("different")),
    ] {
        let mut changed = serde_json::to_value(child).unwrap();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(
            !matches(&serde_json::from_value(changed).unwrap()),
            "{path}"
        );
    }
}

#[test]
fn protection_is_bounded_immutable_and_part_of_header_identity() {
    let ordinary = SessionHeader::new_local(
        SessionId::new("protected").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("automation").unwrap(),
        settings(),
    )
    .unwrap();
    let scope = SessionProtectionScope::new("automation", "source:rule").unwrap();
    let protected = ordinary.clone().with_protection(scope.clone()).unwrap();
    let wire = serde_json::to_value(&protected).unwrap();
    for (key, field, bad) in [
        ("protection", "namespace", json!("")),
        ("protection", "key", json!("k".repeat(257))),
        ("settings", "settings_id", json!("contains space")),
        ("settings", "system_prompt", json!("invalid\0prompt")),
        ("settings", "pricing", json!([{}])),
    ] {
        let mut invalid = wire.clone();
        invalid[key][field] = bad;
        assert!(
            serde_json::from_value::<SessionHeader>(invalid).is_err(),
            "{key}.{field}"
        );
    }
    let mut permission = serde_json::to_value(
        rsi_agent_session_protocol::SessionPermission::standard("read-only").unwrap(),
    )
    .unwrap();
    permission["preset"] = json!("");
    let mut invalid = wire.clone();
    invalid["settings"]["sandbox"] = permission;
    assert!(serde_json::from_value::<SessionHeader>(invalid).is_err());
    let mut obsolete = wire;
    obsolete["format_version"] = json!(19);
    assert!(serde_json::from_value::<SessionHeader>(obsolete).is_err());
    assert_ne!(ordinary.fingerprint(), protected.fingerprint());
    assert_eq!(
        serde_json::from_value::<SessionHeader>(serde_json::to_value(&protected).unwrap())
            .unwrap()
            .protection(),
        Some(&scope)
    );
    let origin = ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: protected.session_id().clone(),
            parent_header_fingerprint: protected.fingerprint().to_owned(),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("turn").unwrap(),
            },
            resolved_after_seq: 0,
            resolved_fact_seq: 0,
            resolved_control_seq: 0,
            requested_turns: ForkTurnSelection::All,
            effective_turns: 0,
        }
        .into(),
        root_session_id: protected.session_id().clone(),
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "child".into(),
    };
    let child = protected
        .forked_child(
            SessionId::new("child").unwrap(),
            2,
            origin,
            ModelSelection::baseline(&settings()),
            None,
        )
        .unwrap();
    assert_eq!(child.protection(), Some(&scope));
    assert_retry_source(&protected, &child);
    assert!(protected.with_protection(scope).is_err());
    for value in [
        json!({"namespace":"","key":"rule"}),
        json!({"namespace":"automation","key":"a".repeat(257)}),
        json!({"namespace":"automation","key":"../rule"}),
    ] {
        assert!(serde_json::from_value::<SessionProtectionScope>(value).is_err());
    }
    assert!(
        !serde_json::to_value(ordinary)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("protection")
    );
}

#[test]
fn compaction_source_records_only_its_session_turn_and_positions() {
    let wire = json!({"session":"session","turn":"turn","after_seq":0,"through_seq":1});
    let source: CompactionSource = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(source).unwrap(), wire);
}

#[test]
fn compaction_plan_guards_are_enforced_when_decoding_durable_model_intents() {
    let plan = json!({
        "version":2,"session":"session","builder":{"id":"builder","semantic_version":"2.3.0","config_sha256":"a".repeat(64)},
        "header_fingerprint":"b".repeat(64),"sources":[{"session":"session","turn":"old","after_seq":0,"through_seq":5}],
        "selections":[{"session":"session","turn":"old","first":0,"count":1}],"prior":null,"trigger":{"kind":"canonical_limit"},
        "through_seq":5,"view_sha256":"d".repeat(64),"original_bytes":1000,"maximum_text_bytes":32768,"maximum_output_tokens":8192
    });
    let intent = SessionFact::new(
        6,
        1,
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: TurnId::new("current").unwrap(),
            effect_id: EffectId::new("summary").unwrap(),
            snapshot: snapshot(AiCapability::Language),
            purpose: ModelPurpose::ContextCompaction(Box::new(
                serde_json::from_value(plan.clone()).unwrap(),
            )),
        },
    )
    .unwrap();
    let valid = serde_json::to_value(intent).unwrap();
    assert!(serde_json::from_value::<SessionFact>(valid.clone()).is_ok());
    for (path, value) in [
        ("/version", json!(0)),
        ("/through_seq", json!(0)),
        ("/original_bytes", json!(0)),
        ("/maximum_text_bytes", json!(32769)),
        ("/maximum_output_tokens", json!(8193)),
        ("/sources", json!([])),
        ("/selections", json!([])),
        ("/builder/id", json!("unsafe\n")),
        ("/builder/semantic_version", json!("x".repeat(65))),
        ("/builder/config_sha256", json!("invalid")),
        ("/view_sha256", json!("invalid")),
        ("/sources/0/through_seq", json!(0)),
        ("/selections/0/count", json!(0)),
        ("/selections/0/first", json!(u32::MAX)),
        (
            "/prior",
            json!({"session":"session","effect":"prior","finished_seq":6,"text_sha256":"e".repeat(64)}),
        ),
        (
            "/trigger",
            json!({"kind":"usage","session":"session","finished_seq":6,"input_tokens":100}),
        ),
        (
            "/selections",
            json!(vec![
                json!({"session":"session","turn":"t".repeat(256),"first":0,"count":1});
                4096
            ]),
        ),
    ] {
        let mut changed = valid.clone();
        *changed["purpose"]["plan"].pointer_mut(path).unwrap() = value;
        assert!(
            serde_json::from_value::<SessionFact>(changed).is_err(),
            "{path}"
        );
    }
}

#[test]
fn continuation_input_and_mailbox_decode_reject_invalid_bounds_and_changed_text() {
    let input = ContinuationInput {
        owner: DomainRequestId::new("goal").unwrap(),
        round: 1,
        message_id: MessageId::new("automatic").unwrap(),
        text: "fixed input".into(),
    };
    input.validate().unwrap();
    for text in [String::new(), "bad\0input".into(), "x".repeat(16385)] {
        assert!(
            ContinuationInput {
                text,
                ..input.clone()
            }
            .validate()
            .is_err()
        );
    }
    assert!(
        ContinuationInput {
            round: 0,
            ..input.clone()
        }
        .validate()
        .is_err()
    );
    let source = ContinuationSource {
        domain: DomainIdentity::new("goal", 1).unwrap(),
        owner: input.owner.clone(),
        round: 1,
        reserved_revision: DomainRevision::new(1),
        provenance: ContinuationProvenance::Baseline {
            snapshot_sha256: "a".repeat(64),
        },
        text_sha256: input.text_sha256(),
    };
    assert_source_kind_projection(&source, &input.text);
    let record = AgentControlRecord::new(
        2,
        1,
        AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: input.message_id,
                source: AgentMessageSource::Continuation { source },
                content: vec![AgentMessageContent::Text { text: input.text }],
                options: MessageOptions::default(),
            },
            root_session_id: SessionId::new("session").unwrap(),
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            target: MessageTarget::NextTurn,
            wake_required: true,
        },
    )
    .unwrap();
    let valid = serde_json::to_value(record).unwrap();
    assert!(serde_json::from_value::<AgentControlRecord>(valid.clone()).is_ok());
    for (path, value) in [
        ("/message/source/source/round", json!(0)),
        ("/message/source/source/reserved_revision", json!(0)),
        (
            "/message/source/source/provenance/snapshot_sha256",
            json!("invalid"),
        ),
        ("/message/source/source/text_sha256", json!("invalid")),
        ("/message/content/0/text", json!("changed text")),
    ] {
        let mut changed = valid.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(
            serde_json::from_value::<AgentControlRecord>(changed).is_err(),
            "{path}"
        );
    }
}

#[test]
fn parked_wait_deadline_matches_its_kind_on_construction_and_decode() {
    for (kind, deadline_ms, valid) in [
        (WaitKind::Agent, Some(1), true),
        (WaitKind::HumanInteraction, None, true),
        (WaitKind::Agent, None, false),
        (WaitKind::Agent, Some(0), false),
        (WaitKind::HumanInteraction, Some(1), false),
    ] {
        let body = AgentControlRecordBody::WaitParked {
            activation_id: ActivationId::new("activation").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            kind,
            deadline_ms,
        };
        assert_eq!(AgentControlRecord::new(1, 1, body.clone()).is_ok(), valid);
        let mut encoded = serde_json::to_value(&body).unwrap();
        encoded["seq"] = json!(1);
        encoded["timestamp_ms"] = json!(1);
        assert_eq!(
            serde_json::from_value::<AgentControlRecord>(encoded).is_ok(),
            valid
        );
    }
}

fn settings() -> FrozenAgentSettings {
    FrozenAgentSettings::new(
        "default",
        "Be precise.",
        ModelRef::new("openai", "gpt-test").unwrap(),
        SandboxMode::WorkspaceWrite,
        true,
    )
    .unwrap()
}

#[test]
fn frozen_prompt_policy_distinguishes_explicit_never_from_plain_sandbox() {
    let ordinary = settings();
    assert_eq!(ordinary.approval_prompt_policy(), ApprovalPromptPolicy::Ask);
    let mut wire = serde_json::to_value(ordinary).unwrap();
    wire["sandbox"] = json!({
        "preset": "danger-full-access",
        "sandbox": "danger-full-access",
        "approval": "never",
    });
    let preset: FrozenAgentSettings = serde_json::from_value(wire).unwrap();
    assert_eq!(preset.approval_prompt_policy(), ApprovalPromptPolicy::Never);
    assert!(preset.require_approval());
}

fn snapshot(capability: AiCapability) -> PreparedCallSnapshot {
    PreparedCallSnapshot {
        language_settings: None,
        call_id: "call-1".into(),
        deployment_id: "openai".into(),
        provider_family: "openai".into(),
        capability,
        model: "gpt-test".into(),
        protocol: "responses".into(),
        transport: "https".into(),
        endpoint_fingerprint: "endpoint-1".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    }
}

#[test]
fn agent_preset_id_round_trips_only_the_safe_directory_grammar() {
    let preset = AgentPresetId::new("code-agent-2").unwrap();
    assert_eq!(preset.as_str(), "code-agent-2");
    assert_eq!(
        serde_json::from_value::<AgentPresetId>(serde_json::to_value(&preset).unwrap()).unwrap(),
        preset
    );
    let longest = AgentPresetId::new("a".repeat(MAXIMUM_AGENT_PRESET_ID_BYTES)).unwrap();
    let copy = longest.clone();
    assert_eq!(longest.as_str().as_ptr(), copy.as_str().as_ptr());
    assert_eq!(
        serde_json::from_slice::<AgentPresetId>(&serde_json::to_vec(&copy).unwrap()).unwrap(),
        longest
    );

    for invalid in [
        "",
        "-leading",
        "Upper",
        "dot.id",
        "under_score",
        "path/name",
    ] {
        assert!(AgentPresetId::new(invalid).is_err(), "accepted {invalid:?}");
    }
    assert!(AgentPresetId::new("a".repeat(MAXIMUM_AGENT_PRESET_ID_BYTES + 1)).is_err());
    assert!(serde_json::from_str::<AgentPresetId>(r#""../escape""#).is_err());
}

#[test]
fn generation_copies_keep_the_validated_digest_across_preset_changes() {
    use rsi_agent_session_protocol::GenerationSelection;
    let wire = format!(r#"{{"sha256":"{}"}}"#, "a".repeat(64));
    let selection: GenerationSelection = serde_json::from_str(&wire).unwrap();
    let changed = selection
        .clone()
        .with_preset(Some(AgentPresetId::new("chat").unwrap()));
    assert_eq!(changed.sha256().as_ptr(), selection.sha256().as_ptr());
    assert_eq!(serde_json::to_string(&selection).unwrap(), wire);
    let decoded =
        serde_json::from_value::<GenerationSelection>(serde_json::to_value(&changed).unwrap())
            .unwrap();
    assert_eq!(decoded, changed);
    let escaped = wire.replacen("aaaa", r"\u0061aaa", 1);
    assert_eq!(
        serde_json::from_str::<GenerationSelection>(&escaped).unwrap(),
        selection
    );
    assert!(serde_json::from_str::<GenerationSelection>(&wire.replace("aaaa", "AAAA")).is_err());
    assert!(serde_json::from_str::<GenerationSelection>(&wire.replace("aaaa", "a")).is_err());
}

#[test]
fn header_round_trips_and_rejects_old_format_or_noncanonical_path() {
    let header = SessionHeader::new_local(
        SessionId::new("session-1").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("code-agent").unwrap(),
        settings(),
    )
    .unwrap();
    assert_eq!(header.agent_preset_id().as_str(), "code-agent");
    let bytes = serde_json::to_vec(&header).unwrap();
    assert_eq!(
        serde_json::from_slice::<SessionHeader>(&bytes).unwrap(),
        header
    );

    let duplicate = serde_json::to_string(&header)
        .unwrap()
        .replace(r#""settings":{"#, r#""settings":{"settings_id":"shadow","#);
    let error = serde_json::from_str::<SessionHeader>(&duplicate).unwrap_err();
    assert!(
        error.to_string().contains("duplicate field `settings_id`"),
        "{error}"
    );

    let mut previous = serde_json::to_value(&header).unwrap();
    previous["format_version"] = json!(14);
    assert!(
        serde_json::from_value::<SessionHeader>(previous)
            .unwrap_err()
            .to_string()
            .contains("unsupported session format version 14")
    );

    let mut value = serde_json::to_value(&header).unwrap();
    value["format_version"] = 2.into();
    value.as_object_mut().unwrap().remove("agent_preset_id");
    value["settings"]
        .as_object_mut()
        .unwrap()
        .remove("turn_budget");
    assert_eq!(
        serde_json::from_value::<SessionHeader>(value)
            .unwrap_err()
            .to_string(),
        "unsupported session format version 2"
    );

    let mut missing_preset = serde_json::to_value(&header).unwrap();
    missing_preset
        .as_object_mut()
        .unwrap()
        .remove("agent_preset_id");
    assert!(serde_json::from_value::<SessionHeader>(missing_preset).is_err());

    let mut zero_timestamp = serde_json::to_value(&header).unwrap();
    zero_timestamp["created_at_ms"] = json!(0);
    assert!(
        serde_json::from_value::<SessionHeader>(zero_timestamp)
            .unwrap_err()
            .to_string()
            .contains("session creation timestamp must be nonzero")
    );

    let mut obsolete_budget = serde_json::to_value(&header).unwrap();
    obsolete_budget["settings"]["turn_budget"] = json!({});
    assert!(serde_json::from_value::<SessionHeader>(obsolete_budget).is_err());
    assert!(
        SessionHeader::new_local(
            SessionId::new("session-1").unwrap(),
            1,
            "relative/path",
            AgentPresetId::new("code-agent").unwrap(),
            settings()
        )
        .is_err()
    );
}

#[test]
fn header_coordinates_bind_machine_without_native_path_interpretation() {
    let local = SessionHeader::new_local(
        SessionId::new("coordinates").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("code-agent").unwrap(),
        settings(),
    )
    .unwrap();
    let mut wire = serde_json::to_value(&local).unwrap();
    wire["coordinates"]["location"] = json!({"kind":"ssh","target":"a".repeat(32)});
    let remote: SessionHeader = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(local.canonical_cwd(), remote.canonical_cwd());
    assert_ne!(local.coordinates(), remote.coordinates());
    assert_eq!(remote.encoded_len(), compact_json_len(&remote).unwrap());
    assert_ne!(local.fingerprint(), remote.fingerprint());
    wire["coordinates"]["path"] = json!("C:\\workspace");
    assert!(serde_json::from_value::<SessionHeader>(wire).is_err());
    let mut legacy = serde_json::to_value(&local).unwrap();
    legacy.as_object_mut().unwrap().remove("coordinates");
    legacy["canonical_cwd"] = json!("/workspace");
    assert!(serde_json::from_value::<SessionHeader>(legacy).is_err());
}

#[test]
fn header_reports_old_format_before_removed_fields_and_rejects_them_in_current_format() {
    let header = SessionHeader::new_local(
        SessionId::new("workspace-default").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("code-agent").unwrap(),
        settings(),
    )
    .unwrap();
    let current = serde_json::to_value(&header).unwrap();
    assert_eq!(current["format_version"], SESSION_FORMAT_VERSION);
    assert!(current.get("workspace_trust").is_none());
    for version in 1..SESSION_FORMAT_VERSION {
        // Put the obsolete field before the version to prove decoding is not key-order dependent.
        let wire = format!(
            r#"{{"workspace_trust":"trusted","settings":{{}},"format_version":{version}}}"#
        );
        assert_eq!(
            serde_json::from_str::<SessionHeader>(&wire)
                .unwrap_err()
                .to_string(),
            format!("unsupported session format version {version}")
        );
    }
    for field in ["workspace_trust", "unknown"] {
        let mut invalid = current.clone();
        invalid[field] = json!("trusted");
        assert!(
            serde_json::from_value::<SessionHeader>(invalid)
                .unwrap_err()
                .to_string()
                .contains(field)
        );
    }
}

#[test]
fn max_tokens_is_terminal_and_removed_budget_records_are_rejected() {
    let outcome = TurnOutcome::MaxTokens;
    outcome.validate().unwrap();
    assert_eq!(
        serde_json::from_value::<TurnOutcome>(json!({"status":"max_tokens"})).unwrap(),
        outcome
    );
    assert!(
        serde_json::from_value::<TurnOutcome>(
            json!({"status":"budget_exceeded", "dimension":"elapsed", "consumed":1,"limit":1})
        )
        .is_err()
    );
    for kind in ["budget_exhausted", "model_output_recovery", "model_event"] {
        assert!(
            serde_json::from_value::<SessionFact>(
                json!({"seq":1,"timestamp_ms":1,"type":kind,"turn_id":"turn"})
            )
            .is_err()
        );
    }
}

#[test]
fn shared_root_inputs_admit_each_identity_and_time_exactly() {
    let local = SessionHeader::new_local(
        SessionId::new("source").unwrap(),
        1,
        "/workspace/路径\"",
        AgentPresetId::new("code-agent").unwrap(),
        settings(),
    )
    .unwrap();
    let mut wire = serde_json::to_value(&local).unwrap();
    wire["coordinates"]["location"] = json!({"kind":"ssh","target":"a".repeat(32)});
    let remote = serde_json::from_value::<SessionHeader>(wire).unwrap();
    let longest = "a".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES);
    for source in [local, remote] {
        let mut template = RootSessionTemplate::new(
            source.coordinates().clone(),
            source.agent_preset_id().clone(),
            source.settings().clone(),
        );
        for (id, time) in [
            ("invalid", 0),
            ("s", 9),
            ("id:0._-", 10),
            ("invalid-again", 0),
            (longest.as_str(), u64::MAX),
            ("last", 1),
        ] {
            let id = SessionId::new(id).unwrap();
            let restored = template.header(id.clone(), time);
            if time == 0 {
                assert!(matches!(restored, Err(SessionError::Invalid(_))));
                continue;
            }
            let expected = SessionHeader::new(
                id,
                time,
                source.coordinates().clone(),
                source.agent_preset_id().clone(),
                source.settings().clone(),
            )
            .unwrap();
            let restored = restored.unwrap();
            assert_eq!(restored, expected);
            assert_eq!(
                restored.encoded_len(),
                serde_json::to_vec(&expected).unwrap().len()
            );
            assert_eq!(restored.fingerprint(), expected.fingerprint());
            assert_ne!(restored.fingerprint(), source.fingerprint());
        }
        let id = SessionId::new("restored").unwrap();
        let original = template.header(id.clone(), 100).unwrap();
        let other = template
            .header(SessionId::new("other").unwrap(), 101)
            .unwrap();
        let prior = original.fingerprint().to_owned();
        assert!(std::ptr::eq(original.settings(), other.settings()));
        let changed = original
            .with_execution_policy(
                SandboxMode::WorkspaceWrite,
                !source.settings().require_approval(),
            )
            .unwrap();
        assert_ne!(changed.settings(), other.settings());
        assert_ne!(changed.fingerprint(), prior);
        assert_eq!(other.settings(), source.settings());
        let restored = template.header(id, 100).unwrap();
        assert_eq!(restored.settings(), source.settings());
        assert_eq!(restored.fingerprint(), prior);
    }
}

#[test]
fn escaped_header_respects_its_framing_bound_after_preset_changes() {
    let settings = FrozenAgentSettings::new(
        "p".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES),
        "\u{1}".repeat(MAXIMUM_SYSTEM_PROMPT_BYTES),
        ModelRef::new(
            "d".repeat(rsi_ai_protocol::MAX_ID_BYTES),
            "m".repeat(rsi_ai_protocol::MAX_ID_BYTES),
        )
        .unwrap(),
        SandboxMode::WorkspaceWrite,
        false,
    )
    .unwrap();
    let cloned = settings.clone();
    assert!(std::ptr::eq(settings.settings_id(), cloned.settings_id()));
    let header = SessionHeader::new_local(
        SessionId::new("s".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
        1,
        format!("/{}", "\u{1}".repeat(MAXIMUM_WORKSPACE_PATH_BYTES - 1)),
        AgentPresetId::new("a".repeat(MAXIMUM_AGENT_PRESET_ID_BYTES)).unwrap(),
        settings,
    )
    .unwrap();

    assert_eq!(
        header.encoded_len(),
        serde_json::to_vec(&header).unwrap().len()
    );
    assert!(header.encoded_len() <= MAXIMUM_SESSION_HEADER_BYTES);
    let mut template = RootSessionTemplate::new(
        header.coordinates().clone(),
        header.agent_preset_id().clone(),
        header.settings().clone(),
    );
    let first = template.header(SessionId::new("a").unwrap(), 1).unwrap();
    let largest = template
        .header(header.session_id().clone(), u64::MAX)
        .unwrap();
    assert_eq!(first.encoded_len(), compact_json_len(&first).unwrap());
    assert_eq!(largest.encoded_len(), compact_json_len(&largest).unwrap());

    let header = header
        .with_agent_preset_id(AgentPresetId::new("a").unwrap())
        .unwrap();
    assert_eq!(header.encoded_len(), compact_json_len(&header).unwrap());
    let policy = |persona| {
        let role = DelegationRole {
            name: "reviewer".into(),
            persona: Some(persona),
            allow: None,
            deny: std::collections::BTreeSet::new(),
        };
        DelegationPolicy::freeze(Some(&role), std::collections::BTreeSet::new(), None).unwrap()
    };
    let header = header
        .with_spawn_bindings(Some(policy("x".into())), None, None)
        .unwrap();
    let persona_bytes = MAXIMUM_SESSION_HEADER_BYTES - compact_json_len(&header).unwrap() + 1;
    let persona = "\u{1}".repeat(persona_bytes / 6) + &"x".repeat(persona_bytes % 6);
    let header = header
        .with_spawn_bindings(Some(policy(persona)), None, None)
        .unwrap();
    assert_eq!(
        compact_json_len(&header).unwrap(),
        MAXIMUM_SESSION_HEADER_BYTES
    );
    assert_eq!(header.encoded_len(), MAXIMUM_SESSION_HEADER_BYTES);
    let header = header
        .with_agent_preset_id(AgentPresetId::new("b").unwrap())
        .unwrap();
    assert_eq!(header.agent_preset_id().as_str(), "b");
    assert_eq!(header.encoded_len(), MAXIMUM_SESSION_HEADER_BYTES);
    assert!(
        matches!(header.with_agent_preset_id(AgentPresetId::new("bc").unwrap()),
        Err(SessionError::TooLarge {kind: "session header", maximum, actual})
            if maximum == MAXIMUM_SESSION_HEADER_BYTES && actual == maximum + 1)
    );
}

#[test]
fn settings_round_trip_preserves_canonical_bytes_and_excludes_secrets() {
    let original = settings();
    let bytes = serde_json::to_vec(&original).unwrap();
    let round_trip: FrozenAgentSettings = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(original, round_trip);
    assert_eq!(serde_json::to_vec(&round_trip).unwrap(), bytes);
    let value = serde_json::to_value(round_trip).unwrap();
    assert!(value.get("credential").is_none());
    assert!(value.get("secret").is_none());
}

#[test]
fn sandbox_and_approval_are_independent_durable_settings() {
    let model = ModelRef::new("openai", "gpt-test").unwrap();
    for sandbox in [
        SandboxMode::ReadOnly,
        SandboxMode::WorkspaceWrite,
        SandboxMode::DangerFullAccess,
    ] {
        for require_approval in [false, true] {
            let settings = FrozenAgentSettings::new(
                "standing",
                "Be precise.",
                model.clone(),
                sandbox,
                require_approval,
            )
            .unwrap();
            let decoded: FrozenAgentSettings =
                serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
            assert_eq!(decoded, settings);
            for body in [
                SessionFactBody::TurnAccepted {
                    turn_id: TurnId::new("turn-standing").unwrap(),
                    text: "hello".into(),
                    model: None,
                    reasoning_effort: None,
                    sandbox,
                    require_approval,
                },
                SessionFactBody::MessageTurnAccepted {
                    turn_id: TurnId::new("turn-standing").unwrap(),
                    activation_id: ActivationId::new("activation-standing").unwrap(),
                    message_ids: vec![MessageId::new("message-standing").unwrap()],
                    model: None,
                    reasoning_effort: None,
                    sandbox,
                    require_approval,
                },
            ] {
                let fact = SessionFact::new(1, 1, body).unwrap();
                let decoded: SessionFact =
                    serde_json::from_slice(&serde_json::to_vec(&fact).unwrap()).unwrap();
                assert_eq!(decoded, fact);
            }
        }
    }
}

#[test]
fn decoded_identifiers_and_nested_model_snapshot_cannot_bypass_validation() {
    assert!(serde_json::from_str::<SessionId>(r#""bad id""#).is_err());
    let body = SessionFactBody::ModelIntent {
        evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
            reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
        },
        price_quote: None,
        purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
        turn_id: TurnId::new("turn-1").unwrap(),
        effect_id: EffectId::new("effect-1").unwrap(),
        snapshot: snapshot(AiCapability::Image),
    };
    assert!(body.validate().is_err());

    let mut value = serde_json::to_value(
        SessionFact::new(
            1,
            1,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: TurnId::new("turn-1").unwrap(),
                text: "hello".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap(),
    )
    .unwrap();
    value["turn_id"] = "bad id".into();
    assert!(serde_json::from_value::<SessionFact>(value).is_err());
}

#[test]
fn review_segments_admit_the_exact_edge_without_evicting_the_head() {
    use auto_review::{Head, MAX_BYTES, MAX_RECORDS, MAX_SEGMENT, MAX_SEGMENTS};
    let head = Head {
        segments: MAX_SEGMENTS - 1,
        bytes: MAX_BYTES - MAX_SEGMENT,
        records: MAX_RECORDS - 1,
        ..Head::default()
    };
    assert!(head.admits(1, MAX_SEGMENT));
    assert!(!head.admits(2, 1));
    assert!(!head.admits(1, MAX_SEGMENT + 1));
    assert!(!Head::default().admits(1, MAX_SEGMENT + 1));
    assert!(
        !Head {
            segments: MAX_SEGMENTS,
            ..head
        }
        .admits(1, 1)
    );
}

#[test]
fn review_writes_only_a_sealed_outcome_for_an_admitted_source() {
    use auto_review::{Attempt, Badge, Decision, Head, MAX_SEGMENT};
    let mut head = Head::default();
    head.checkpoint.denials = 2;
    let source = EffectId::new("model").unwrap();
    head.begin(
        Attempt {
            source: source.clone(),
            fact_anchor: 7,
            reviewer: None,
        },
        2,
    )
    .unwrap();
    let before = head.clone();
    let badge = Badge {
        source,
        fact_anchor: 7,
        decision: Decision::Denied,
    };
    assert!(
        head.admit_outcome(
            Badge {
                fact_anchor: 8,
                ..badge.clone()
            },
            2,
            1,
            true
        )
        .is_err()
    );
    assert!(
        head.admit_outcome(
            Badge {
                source: EffectId::new("other").unwrap(),
                ..badge.clone()
            },
            2,
            1,
            true
        )
        .is_err()
    );
    assert!(
        head.admit_outcome(badge.clone(), 2, MAX_SEGMENT + 1, true)
            .is_err()
    );
    drop(
        head.admit_outcome(badge.clone(), 2, MAX_SEGMENT, true)
            .unwrap(),
    );
    assert_eq!(head, before);

    let seal = head
        .admit_outcome(badge.clone(), 2, MAX_SEGMENT, true)
        .unwrap();
    seal("a".repeat(64));
    assert_eq!(head.checkpoint.denials, 1);
    assert_eq!(
        (head.segments, head.records, head.bytes),
        (1, 3, MAX_SEGMENT)
    );
    assert_eq!(
        Head::from_snapshot(&head.snapshot().unwrap()).unwrap(),
        head
    );
    assert!(head.admit_outcome(badge, 2, MAX_SEGMENT, false).is_err());
}

#[test]
fn replay_binds_review_decisions_to_the_pending_turn_and_exact_segment_cost() {
    use auto_review::{Attempt, Badge, Decision, Head, Replay};
    let turn = TurnId::new("reviewed").unwrap();
    let other = TurnId::new("other").unwrap();
    let source = EffectId::new("source").unwrap();
    let mut head = Head::default();
    head.begin(
        Attempt {
            fact_anchor: 7,
            source: source.clone(),
            reviewer: None,
        },
        2,
    )
    .unwrap();
    let first = head.snapshot().unwrap();
    let mut history = Replay::default();
    history.read(&turn, &first).unwrap();
    assert!(history.read(&turn, &first).is_err());

    let badge = Badge {
        fact_anchor: 7,
        source,
        decision: Decision::Denied,
    };
    head.admit_outcome(badge.clone(), 2, 500, false).unwrap()("a".repeat(64));
    let outcome = head.snapshot().unwrap();
    assert!(Replay::default().read(&turn, &outcome).is_err());
    assert!(history.read(&other, &outcome).is_err());
    let mut changed = head.clone();
    changed.outcome.as_mut().unwrap().badge.source = EffectId::new("another").unwrap();
    assert!(history.read(&turn, &changed.snapshot().unwrap()).is_err());
    let mut changed = head.clone();
    changed.bytes += 1;
    assert!(history.read(&turn, &changed.snapshot().unwrap()).is_err());
    let mut changed = head.clone();
    changed.outcome.as_mut().unwrap().calls = 1;
    assert!(history.read(&turn, &changed.snapshot().unwrap()).is_err());
    history.read(&turn, &outcome).unwrap();
    assert!(history.read(&turn, &outcome).is_err());

    let exempt = Badge {
        fact_anchor: 9,
        decision: Decision::Exempt,
        ..badge
    };
    head.admit_outcome(exempt, 1, 80, false).unwrap()("b".repeat(64));
    let next = head.snapshot().unwrap();
    assert_eq!(history.read(&other, &next).unwrap(), head);
    assert!(history.read(&turn, &next).is_err());
}

#[test]
fn withholding_detail_preserves_coordinates_code_and_partial_outputs() {
    let media = MediaRef::new(
        MediaId::new("c".repeat(64)).unwrap(),
        "image/png",
        123,
        2,
        3,
    )
    .unwrap();
    let terminal = |partial, message: &str| {
        let code = "provider.failed".to_owned();
        let message = message.to_owned();
        let outcome = if partial {
            TurnOutcome::PartialFailed {
                media: vec![media.clone()],
                code,
                message,
            }
        } else {
            TurnOutcome::Failed { code, message }
        };
        SessionFact::new(
            42,
            99,
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("turn").unwrap(),
                outcome,
                result: None,
            },
        )
        .unwrap()
    };
    for partial in [false, true] {
        let original = terminal(partial, "invalid second response");
        let public = original.without_failure_detail().unwrap().unwrap();
        let expected = terminal(partial, rsi_ai_protocol::WITHHELD_DIAGNOSTIC);
        assert_eq!(public, expected);
        assert_eq!(public.encoded_body(), expected.encoded_body());
        assert!(public.without_failure_detail().unwrap().is_none());
        assert_eq!(original, terminal(partial, "invalid second response"));
    }
}

#[test]
fn image_request_intent_outputs_and_partial_failure_are_bounded_refs_only() {
    let turn_id = TurnId::new("turn-image").unwrap();
    let effect_id = EffectId::new("effect-image").unwrap();
    let media = MediaRef::new(MediaId::new("d".repeat(64)).unwrap(), "image/png", 4, 1, 1).unwrap();
    let bodies = [
        SessionFactBody::ImageRequested {
            turn_id: turn_id.clone(),
            model: ModelRef::new("openai", "image-test").unwrap(),
            request: ImageRequest::new("draw a square", 2).unwrap(),
        },
        SessionFactBody::ImageIntent {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
            snapshot: snapshot(AiCapability::Image),
        },
        SessionFactBody::ImageStarted {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
        },
        SessionFactBody::ImageOutput {
            turn_id: turn_id.clone(),
            effect_id,
            index: 0,
            media: media.clone(),
        },
        SessionFactBody::TurnTerminal {
            turn_id,
            outcome: TurnOutcome::PartialFailed {
                media: vec![media],
                code: "provider.output_validation".into(),
                message: "second image failed".into(),
            },
            result: None,
        },
    ];
    let facts = bodies
        .into_iter()
        .enumerate()
        .map(|(index, body)| SessionFact::new(index as u64 + 1, 1, body).unwrap())
        .collect::<Vec<_>>();
    let encoded = serde_json::to_vec(&facts).unwrap();
    let decoded: Vec<SessionFact> = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, facts);
    assert!(!String::from_utf8(encoded).unwrap().contains("image bytes"));

    let wrong = SessionFactBody::ImageIntent {
        turn_id: TurnId::new("turn-image").unwrap(),
        effect_id: EffectId::new("effect-image").unwrap(),
        snapshot: snapshot(AiCapability::Language),
    };
    assert!(wrong.validate().is_err());
    assert!(
        TurnOutcome::PartialFailed {
            media: vec![],
            code: "provider.failed".into(),
            message: "failed".into(),
        }
        .validate()
        .is_err()
    );
}

#[test]
fn tool_result_fact_persists_media_reference_without_media_bytes() {
    let identity =
        ToolResultIdentity::new("tool-f1-g1-r1", "effect-1", "call-1", "b".repeat(64)).unwrap();
    let media = MediaRef::new(
        MediaId::new("c".repeat(64)).unwrap(),
        "image/png",
        123,
        2,
        3,
    )
    .unwrap();
    let result = ToolResult::new(
        json!({"ok": true}),
        vec![
            ToolContent::Text {
                text: "done".into(),
            },
            ToolContent::Image {
                media: media.clone(),
            },
        ],
        false,
    )
    .unwrap();
    let fact = SessionFact::new(
        1,
        1,
        SessionFactBody::ToolResult {
            turn_id: TurnId::new("turn-1").unwrap(),
            effect_id: EffectId::new("effect-1").unwrap(),
            identity,
            result: result.into(),
            conclusion: None,
        },
    )
    .unwrap();
    let bytes = serde_json::to_vec(&fact).unwrap();
    assert_eq!(fact.encoded_len(), bytes.len());
    let decoded: SessionFact = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, fact);
    assert_eq!(decoded.encoded_len(), bytes.len());
    assert!(!String::from_utf8(bytes).unwrap().contains("data"));
    assert_eq!(media.id().as_str(), "c".repeat(64));
}

#[test]
fn fact_pages_are_exactly_contiguous_and_bounded() {
    let fact = |seq| {
        SessionFact::new(
            seq,
            seq,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: TurnId::new(format!("turn-{seq}")).unwrap(),
                text: "hello".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap()
    };
    validate_fact_sequence(0, &[fact(1), fact(2)]).unwrap();
    assert!(validate_fact_sequence(0, &[fact(2)]).is_err());
    assert!(validate_fact_sequence(1, &[fact(2), fact(4)]).is_err());
}

#[test]
fn terminal_diagnostics_are_finite_and_unknown_fields_are_rejected() {
    assert!(
        TurnOutcome::Failed {
            code: "provider".into(),
            message: "x".repeat(MAXIMUM_AGENT_DIAGNOSTIC_BYTES + 1),
        }
        .validate()
        .is_err()
    );
    let value = json!({
        "seq": 1,
        "timestamp_ms": 1,
        "type": "turn_terminal",
        "turn_id": "turn-1",
        "outcome": {"status": "completed"},
        "unexpected": true
    });
    assert!(serde_json::from_value::<SessionFact>(value).is_err());
}

#[test]
fn entered_agent_and_completion_messages_keep_the_agent_text_bound() {
    let turn_id = TurnId::new("turn-entered-bound").unwrap();
    let step_id = StepId::new("step-entered-bound").unwrap();
    let message_id = MessageId::new("message-entered-bound").unwrap();
    let oversized = vec![AgentMessageContent::Text {
        text: "x".repeat(MAXIMUM_AGENT_MESSAGE_BYTES + 1),
    }];
    let body = |source| SessionFactBody::InputMessageClaimed {
        turn_id: turn_id.clone(),
        step_id: step_id.clone(),
        source,
        content: oversized.clone(),
    };

    assert!(matches!(
        body(InputMessageSource::Agent {
            message_id: message_id.clone(),
            source_session_id: SessionId::new("source-agent").unwrap(),
        })
        .validate(),
        Err(SessionError::Invalid(message))
            if message.contains(&MAXIMUM_AGENT_MESSAGE_BYTES.to_string())
    ));
    assert!(matches!(
        body(InputMessageSource::Completion {
            outcome: rsi_agent_session_protocol::ActivationOutcome::Completed { result: None },
            message_id: message_id.clone(),
            child_session_id: SessionId::new("source-child").unwrap(),
            activation_id: ActivationId::new("source-activation").unwrap(),
        })
        .validate(),
        Err(SessionError::Invalid(message))
            if message.contains(&MAXIMUM_AGENT_MESSAGE_BYTES.to_string())
    ));
    body(InputMessageSource::Human {
        message_id,
        attribution: None,
    })
    .validate()
    .expect("the Human input bound remains the larger direct-turn bound");
}

#[test]
fn fork_selection_checks_the_count_when_decoding() {
    for encoded in [
        json!("none"),
        json!("all"),
        json!({"last": 1}),
        json!({"last": u64::MAX}),
    ] {
        let selection: ForkTurnSelection = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(serde_json::to_value(selection).unwrap(), encoded);
    }
    for invalid in [json!(0), json!(-1), json!("1"), json!(1.5)] {
        assert!(serde_json::from_value::<ForkTurnSelection>(json!({"last": invalid})).is_err());
    }
}

#[test]
fn fork_lineage_is_exact_and_tamper_evident() {
    ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: SessionId::new("session-parent").unwrap(),
            parent_header_fingerprint: "a".repeat(64),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("turn-first").unwrap(),
            },
            resolved_after_seq: 0,
            resolved_fact_seq: 0,
            resolved_control_seq: 0,
            requested_turns: ForkTurnSelection::All,
            effective_turns: 0,
        }
        .into(),
        root_session_id: SessionId::new("session-root").unwrap(),
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "first-turn-child".into(),
    }
    .validate()
    .expect("all completed turns may resolve to an empty first-turn prefix");

    let child = SessionHeader::new_local(
        SessionId::new("session-child").unwrap(),
        2,
        "/workspace",
        AgentPresetId::new("test-agent").unwrap(),
        settings(),
    )
    .unwrap()
    .with_fork_origin(ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: SessionId::new("session-parent").unwrap(),
            parent_header_fingerprint: "a".repeat(64),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("turn-spawn").unwrap(),
            },
            resolved_after_seq: 0,
            resolved_fact_seq: 7,
            resolved_control_seq: 1,
            requested_turns: ForkTurnSelection::All,
            effective_turns: 2,
        }
        .into(),
        root_session_id: SessionId::new("session-root").unwrap(),
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "reviewer".into(),
    })
    .unwrap();
    assert_named_spawn_header(&child);
    assert_eq!(child.format_version(), SESSION_FORMAT_VERSION);
    assert_eq!(child.history_origin().unwrap().resolved_fact_seq, 7);
    assert_independent_fork(&child);
    {
        let (field, value) = ("resolved_control_seq", json!(0));
        let mut encoded = serde_json::to_value(&child).unwrap();
        encoded["fork_origin"]["origin"]["history"][field] = value;
        assert!(
            serde_json::from_value::<SessionHeader>(encoded).is_err(),
            "accepted invalid {field}"
        );
    }
    let mut previous_format = serde_json::to_value(&child).unwrap();
    previous_format["format_version"] = json!(7);
    assert!(serde_json::from_value::<SessionHeader>(previous_format).is_err());
    let mut encoded = serde_json::to_value(&child).unwrap();
    encoded["fork_origin"]["origin"]["history"]["resolved_after_seq"] = json!(7);
    assert!(serde_json::from_value::<SessionHeader>(encoded).is_err());
}

#[test]
fn fork_lineage_rejects_nonempty_intervals_with_zero_effective_turns() {
    let malformed = ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: SessionId::new("parent").unwrap(),
            parent_header_fingerprint: "00".repeat(32),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("turn-1").unwrap(),
            },
            resolved_after_seq: 0,
            resolved_fact_seq: 7,
            resolved_control_seq: 1,
            requested_turns: ForkTurnSelection::All,
            effective_turns: 0,
        }
        .into(),
        root_session_id: SessionId::new("parent").unwrap(),
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "child".into(),
    };

    assert!(malformed.validate().is_err());
}

#[test]
fn durable_agent_tree_values_revalidate_nested_bounds() {
    assert!(serde_json::from_value::<AgentPath>(json!([0])).is_err());
    assert!(serde_json::from_value::<AgentPath>(json!(vec![1; MAXIMUM_AGENT_TREE_DEPTH])).is_ok());
    assert!(
        serde_json::from_value::<AgentPath>(json!(vec![1; MAXIMUM_AGENT_TREE_DEPTH + 1])).is_err()
    );

    assert!(
        AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::CompletionReserved {
                activation_id: ActivationId::new("activation-1").unwrap(),
                parent_session_id: SessionId::new("session-parent").unwrap(),
                maximum_bytes: u64::try_from(MAXIMUM_AGENT_MESSAGE_BYTES).unwrap() + 1,
            },
        )
        .is_err()
    );
    for (target, wake_required) in [
        (MessageTarget::NextTurn, false),
        (MessageTarget::NextStep, true),
    ] {
        assert!(
            AgentControlRecord::new(
                3,
                3,
                AgentControlRecordBody::MessageAccepted {
                    message: AgentMessage {
                        message_id: MessageId::new("message-invalid-wake-target").unwrap(),
                        source: AgentMessageSource::Human { attribution: None },
                        content: vec![AgentMessageContent::Text {
                            text: "invalid scheduling tuple".into(),
                        }],
                        options: MessageOptions::default(),
                    },
                    root_session_id: SessionId::new("session-root").unwrap(),
                    delivery: target.into(),
                    bound_turn_id: None,
                    target,
                    wake_required,
                },
            )
            .is_err(),
            "accepted an inconsistent target/wake tuple"
        );
    }
}

#[test]
fn control_records_bound_message_authority_and_form_a_digest_chain() {
    let message = AgentMessage {
        message_id: MessageId::new("message-1").unwrap(),
        source: AgentMessageSource::Agent {
            source_session_id: SessionId::new("session-source").unwrap(),
        },
        content: vec![AgentMessageContent::Text {
            text: "hello".into(),
        }],
        options: MessageOptions::default(),
    };
    let first = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::MessageAccepted {
            message: message.clone(),
            root_session_id: SessionId::new("session-root").unwrap(),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            bound_turn_id: None,
            target: MessageTarget::NextTurn,
            wake_required: true,
        },
    )
    .unwrap();
    let second = AgentControlRecord::new(
        2,
        2,
        AgentControlRecordBody::MessageDiscarded {
            message_id: message.message_id.clone(),
            reason: MessageDiscardReason::Cancelled,
        },
    )
    .unwrap();
    validate_control_sequence(0, &[first.clone(), second.clone()]).unwrap();
    assert!(validate_control_sequence(0, std::slice::from_ref(&second)).is_err());

    let with_options = AgentMessage {
        options: MessageOptions {
            reasoning_effort: None,
            model: Some(ModelRef::new("openai", "gpt-test").unwrap()),
            sandbox: None,
        },
        ..message
    };
    assert!(
        AgentControlRecord::new(
            3,
            3,
            AgentControlRecordBody::MessageAccepted {
                message: with_options,
                root_session_id: SessionId::new("session-root").unwrap(),
                delivery: rsi_agent_session_protocol::MessageDelivery::NextStep,
                bound_turn_id: None,
                target: MessageTarget::NextStep,
                wake_required: true,
            },
        )
        .is_err()
    );
}

#[test]
fn terminal_control_rejects_a_zero_fact_reference_on_construction_and_decode() {
    assert!(
        AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::TurnBoundaryRecorded {
                turn_id: TurnId::new("boundary").unwrap(),
                terminal_fact_seq: 0,
            }
        )
        .is_err()
    );
    let valid = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id: TurnId::new("boundary").unwrap(),
            terminal_fact_seq: 2,
        },
    )
    .unwrap();
    let mut encoded = serde_json::to_value(valid).unwrap();
    encoded["terminal_fact_seq"] = json!(0);
    assert!(serde_json::from_value::<AgentControlRecord>(encoded).is_err());
}

fn assert_source_kind_projection(source: &ContinuationSource, text: &str) {
    for (source, kind, tag) in [
        (
            AgentMessageSource::Human { attribution: None },
            AgentMessageSourceKind::Human,
            "human",
        ),
        (
            AgentMessageSource::Application { attribution: None },
            AgentMessageSourceKind::Application,
            "application",
        ),
        (
            AgentMessageSource::Agent {
                source_session_id: SessionId::new("parent").unwrap(),
            },
            AgentMessageSourceKind::Agent,
            "agent",
        ),
        (
            AgentMessageSource::Completion {
                outcome: rsi_agent_session_protocol::ActivationOutcome::Completed { result: None },
                child_session_id: SessionId::new("child").unwrap(),
                activation_id: ActivationId::new("activation").unwrap(),
            },
            AgentMessageSourceKind::Completion,
            "completion",
        ),
        (
            AgentMessageSource::Continuation {
                source: source.clone(),
            },
            AgentMessageSourceKind::Continuation,
            "continuation",
        ),
    ] {
        let mut message = AgentMessage {
            message_id: MessageId::new("entered-projection").unwrap(),
            source: source.clone(),
            content: vec![AgentMessageContent::Text { text: text.into() }],
            options: MessageOptions::default(),
        };
        message.validate().unwrap();
        let entered = message.claimed_source();
        let mut expected = serde_json::to_value(&source).unwrap();
        expected
            .as_object_mut()
            .unwrap()
            .insert("message_id".into(), serde_json::json!("entered-projection"));
        assert_eq!(serde_json::to_value(&entered).unwrap(), expected);
        SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("entered-turn").unwrap(),
            step_id: StepId::new("entered-step").unwrap(),
            source: entered,
            content: message.content.clone(),
        }
        .validate()
        .unwrap();
        message.content.clear();
        assert!(
            message.validate().is_err(),
            "projection must not replace independent message admission"
        );
        assert_eq!(source.kind(), kind);
        let wire = serde_json::to_value(&source).unwrap();
        assert_eq!(wire["type"], tag);
        assert!(wire.get("kind").is_none());
        assert_eq!(
            serde_json::from_value::<AgentMessageSource>(wire)
                .unwrap()
                .kind(),
            kind
        );
    }
}

#[test]
fn reference_sequences_use_exact_unsigned_decimal_strings() {
    let record = ReferenceRecord {
        sequence: u64::MAX,
        kind: ReferenceContentKind::Human,
        content_index: 0,
    };
    let bytes = serde_json::to_vec(&record).unwrap();
    assert_eq!(
        serde_json::from_slice::<ReferenceRecord>(&bytes).unwrap(),
        record
    );
    let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(wire["sequence"], u64::MAX.to_string());
    for value in ["", "00", "+1", "01", " 1", "-1", "18446744073709551616"] {
        wire["sequence"] = value.into();
        assert!(serde_json::from_value::<ReferenceRecord>(wire.clone()).is_err());
    }
}

#[test]
fn reference_envelope_bound_admits_worst_case_json_escaping_and_rejects_excess() {
    let text = "\u{0001}".repeat(MAXIMUM_REFERENCE_TEXT_BYTES);
    let binding = ReferenceBinding {
        session_id: SessionId::new("z".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
        header_sha256: "a".repeat(64),
    };
    let mut envelope = ReferenceSnapshotEnvelope {
        version: ReferenceSnapshotEnvelope::VERSION,
        metadata: ReferenceMetadata {
            source: ReferenceSource::Native {
                binding: binding.clone(),
            },
            target: binding,
            text_bytes: text.len(),
            capture: ReferenceCapture::Suffix {
                interval: ReferenceSuffix {
                    through_seq: u64::MAX,
                    scanned_after_seq: u64::MAX - 1,
                    retained_after_seq: u64::MAX - 1,
                    retained_through_seq: u64::MAX,
                    scanned_bytes: MAXIMUM_REFERENCE_SCAN_BYTES,
                    omissions: vec![
                        ReferenceOmission::FactLimit,
                        ReferenceOmission::ScanBytes,
                        ReferenceOmission::ContentBytes,
                    ],
                },
            },
        },
        preview: text[..MAXIMUM_REFERENCE_PREVIEW_BYTES].into(),
        text,
    };
    let check = |envelope: &ReferenceSnapshotEnvelope| {
        envelope.validate().unwrap();
        let bytes = serde_json::to_vec(envelope).unwrap();
        assert!(bytes.len() > 6 * (MAXIMUM_REFERENCE_TEXT_BYTES + MAXIMUM_REFERENCE_PREVIEW_BYTES));
        assert!(bytes.len() <= MAXIMUM_REFERENCE_SNAPSHOT_BYTES);
    };
    check(&envelope);
    envelope.metadata.source = ReferenceSource::Observed {
        owner: "\"".repeat(256),
        id: "\\".repeat(256),
        epoch: u64::MAX,
    };
    envelope.metadata.capture = ReferenceCapture::Selected {
        selection: ReferenceSelection {
            record: ReferenceRecord {
                sequence: u64::MAX,
                kind: ReferenceContentKind::ToolEvidence,
                content_index: 1023,
            },
            through_seq: u64::MAX,
            start: 0,
            end: MAXIMUM_REFERENCE_TEXT_BYTES,
            text_sha256: "b".repeat(64),
            scanned_bytes: MAXIMUM_REFERENCE_SCAN_BYTES,
        },
    };
    check(&envelope);
    envelope.text.push('a');
    assert!(envelope.validate().is_err());
    assert!(
        ReferenceSnapshotRef {
            capture_id: "fixture-capture".into(),
            sha256: "a".repeat(64),
            byte_len: (MAXIMUM_REFERENCE_SNAPSHOT_BYTES + 1) as u64
        }
        .validate()
        .is_err()
    );
    assert!(
        validate_reference_page_bounds(MAXIMUM_REFERENCE_TEXT_BYTES, MAXIMUM_REFERENCE_PAGE_BYTES)
            .is_ok()
    );
    for (offset, maximum) in [
        (MAXIMUM_REFERENCE_TEXT_BYTES + 1, 4),
        (0, 3),
        (0, MAXIMUM_REFERENCE_PAGE_BYTES + 1),
    ] {
        assert!(validate_reference_page_bounds(offset, maximum).is_err());
    }
}

fn assert_named_spawn_header(child: &SessionHeader) {
    assert!(
        serde_json::to_value(child)
            .unwrap()
            .get("spawn_role")
            .is_none()
    );
    let role = DelegationRole {
        name: "reviewer".into(),
        persona: Some("Review carefully".into()),
        allow: Some(std::collections::BTreeSet::new()),
        deny: std::collections::BTreeSet::new(),
    };
    let named = child
        .clone()
        .with_spawn_bindings(
            Some(
                DelegationPolicy::freeze(Some(&role), std::collections::BTreeSet::new(), None)
                    .unwrap(),
            ),
            Some(SpawnRoleRecord {
                seed: SpawnRoleSeed {
                    reference: SpawnRoleReference {
                        provider: "rsi.agents".into(),
                        name: role.name.clone(),
                    },
                    role,
                    model: None,
                    source: ".agents/agents/reviewer.md".into(),
                    sha256: "d".repeat(64),
                },
                request_sha256: "e".repeat(64),
            }),
            None,
        )
        .unwrap();
    let named = serde_json::to_value(named).unwrap();
    assert!(serde_json::from_value::<SessionHeader>(named.clone()).is_ok());
    for (path, value) in [
        ("/spawn_role/seed/reference/name", json!("different")),
        ("/spawn_role/seed/source", json!("bad\nsource")),
        ("/spawn_role/seed/sha256", json!("A".repeat(64))),
        ("/spawn_role/request_sha256", json!("invalid")),
        (
            "/spawn_role/seed/role/persona",
            json!("Changed without policy"),
        ),
        ("/fork_origin", serde_json::Value::Null),
        ("/delegation_policy", serde_json::Value::Null),
    ] {
        let mut invalid = named.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(
            serde_json::from_value::<SessionHeader>(invalid).is_err(),
            "{path}"
        );
    }
}

#[test]
fn model_output_schemas_share_validation_with_stricter_bytes_and_annotations() {
    use rsi_agent_session_protocol::{MAXIMUM_MODEL_OUTPUT_SCHEMA_BYTES, OutputContract};
    use serde_json::json;
    for annotation in ["title", "description", "default", "examples"] {
        let mut annotated = json!({"type":"string"});
        annotated[annotation] = if annotation == "examples" {
            json!(["text"])
        } else {
            json!("text")
        };
        for schema in [
            json!({"type":"object", annotation:"text"}),
            json!({"type":"object","properties":{"value":annotated}}),
            json!({"type":"object","properties":{"value":{"type":"array","items":annotated}}}),
            json!({"type":"object","properties":{"value":{"oneOf":[annotated,{"type":"null"}]}}}),
        ] {
            assert!(OutputContract::from_model_schema(schema).is_err());
        }
    }
    let data_names = json!({"type":"object","properties":{"description":{"type":"string","enum":["title","examples"]}}});
    assert!(OutputContract::from_model_schema(data_names).is_ok());
    assert!(OutputContract::new(json!({"type":"object","description":"trusted"})).is_ok());
    let mut schema = json!({"type":"object","properties":{"value":{"type":"string","const":""}}});
    let overhead = serde_json::to_vec(&schema).unwrap().len();
    schema["properties"]["value"]["const"] =
        json!("a".repeat(MAXIMUM_MODEL_OUTPUT_SCHEMA_BYTES - overhead));
    assert!(OutputContract::from_model_schema(schema.clone()).is_ok());
    schema["properties"]["value"]["const"] =
        json!("a".repeat(MAXIMUM_MODEL_OUTPUT_SCHEMA_BYTES - overhead + 1));
    assert!(OutputContract::from_model_schema(schema.clone()).is_err());
    assert!(OutputContract::new(schema).is_ok());
}

fn assert_independent_fork(child: &SessionHeader) {
    let mut history = child.history_origin().unwrap().clone();
    history.parent_session_id = child.session_id().clone();
    child
        .fingerprint()
        .clone_into(&mut history.parent_header_fingerprint);
    history.point = ForkPoint::through(&TurnId::new("completed-child-turn").unwrap());
    let manual = child
        .forked_independent(SessionId::new("manual-root").unwrap(), 3, history.clone())
        .unwrap();
    assert!(manual.fork_origin().is_none());
    assert_eq!(manual.agent_root_id(), manual.session_id());
    assert_eq!(manual.agent_path(), &AgentPath::root());
    assert!(manual.execution_owner().is_none());
    assert!(manual.delegation_policy().is_none());
    assert!(manual.spawn_role().is_none());
    assert_eq!(manual.history_origin(), Some(&history));
    assert_eq!(
        serde_json::from_value::<SessionHeader>(serde_json::to_value(&manual).unwrap()).unwrap(),
        manual
    );
    let mut agent_origin = child.fork_origin().unwrap().clone();
    let rsi_agent_session_protocol::AgentParent::History(seed) = &mut agent_origin.parent else {
        panic!("expected inherited history")
    };
    seed.point = history.point;
    assert!(
        SessionHeader::new_local(
            SessionId::new("through-agent").unwrap(),
            3,
            "/workspace",
            AgentPresetId::new("test-agent").unwrap(),
            settings()
        )
        .unwrap()
        .with_fork_origin(agent_origin)
        .is_err(),
        "an Agent child cannot reinterpret a through-Turn cut as creator authority"
    );
}

#[test]
fn imported_exchange_owns_origin_bounds_without_creating_an_effect() {
    let value = json!({"type":"imported_exchange","seq":1,"timestamp_ms":3,"asked_at_ms":2,
        "title":"你".repeat(26) + "ab", "question":"",
        "reply":{"kind":"answer","text":"yes","reasoning":"context excluded"}});
    let fact: SessionFact = serde_json::from_value(value.clone()).unwrap();
    assert!(fact.body().turn_id().is_none());
    assert_eq!(serde_json::to_value(fact).unwrap(), value);
    for (field, invalid) in [
        ("title", json!("你".repeat(27))),
        ("title", json!("  ")),
        ("title", json!("bad\nname")),
        ("asked_at_ms", json!(0)),
        ("asked_at_ms", json!(4)),
        ("seq", json!(2)),
        ("reply", json!({"kind":"answer","text":""})),
        ("reply", json!({"kind":"template","text":"not an answer"})),
        ("question", json!("bad\0input")),
    ] {
        let mut bad = value.clone();
        bad[field] = invalid.clone();
        assert!(
            serde_json::from_value::<SessionFact>(bad).is_err(),
            "{field} {invalid}"
        );
    }
}
