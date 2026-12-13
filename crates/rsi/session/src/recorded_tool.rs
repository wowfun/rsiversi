use super::{Result, SessionError, SessionId, SessionStore, map_store_error};
use rsi_agent_composition_protocol::ToolOutputCatalog;
use rsi_agent_session_protocol::{
    AgentControlRecordBody, MAXIMUM_FACTS_PER_READ, SessionFact, SessionFactBody,
};
use rsi_agent_store_protocol::{
    MAXIMUM_STORE_CONTROL_PAGE_BYTES, MAXIMUM_STORE_FACT_PAGE_BYTES, StoreControlPage,
};
use rsi_conversation::{FactField, FieldWindow};
use rsi_session_protocol::{RecordedToolContract, RecordedToolRead, RecordedToolResult};
use rsi_tools_protocol::{ToolOutputDeclaration, ToolResult};

fn unavailable() -> SessionError {
    SessionError::Invalid("Recorded tool result is unavailable".into())
}

pub(super) async fn read(
    store: &dyn SessionStore,
    session: &SessionId,
    entry: RecordedToolRead,
) -> Result<RecordedToolResult> {
    if entry.intent.field != FactField::ToolArguments
        || entry.result.field != FactField::ToolValue
        || entry.intent.seq == 0
        || entry.intent.seq >= entry.result.seq
        || entry.result.seq == u64::MAX
    {
        return Err(unavailable());
    }
    let fact = |seq| store.read_facts_before(session, seq, 1, MAXIMUM_STORE_FACT_PAGE_BYTES);
    let intent = fact(entry.intent.seq + 1).await.map_err(map_store_error)?;
    let page = fact(entry.result.seq + 1).await.map_err(map_store_error)?;
    let (name, result) = resolve(&entry, &intent.facts, &page.facts)?;
    let contract = if result.is_error {
        RecordedToolContract::Error
    } else {
        let saved =
            declaration_at_intent(name, entry.intent.seq, page.durable_control_seq, |after| {
                store.read_controls(
                    session,
                    after,
                    MAXIMUM_FACTS_PER_READ,
                    MAXIMUM_STORE_CONTROL_PAGE_BYTES,
                )
            })
            .await;
        match saved {
            Ok(output) => interpret(result, output.as_ref()),
            Err(_) => RecordedToolContract::Unavailable,
        }
    };
    Ok(preview(contract, result))
}

fn resolve<'a>(
    entry: &RecordedToolRead,
    intent: &'a [SessionFact],
    result: &'a [SessionFact],
) -> Result<(&'a str, &'a ToolResult)> {
    let ([intent], [result]) = (intent, result) else {
        return Err(unavailable());
    };
    let SessionFactBody::ToolIntent {
        name,
        turn_id,
        effect_id,
        identity,
        ..
    } = intent.body()
    else {
        return Err(unavailable());
    };
    let SessionFactBody::ToolResult {
        turn_id: turn,
        effect_id: effect,
        identity: owner,
        result: value,
        ..
    } = result.body()
    else {
        return Err(unavailable());
    };
    if intent.seq() != entry.intent.seq
        || result.seq() != entry.result.seq
        || (turn_id, effect_id, identity) != (turn, effect, owner)
    {
        return Err(unavailable());
    }
    Ok((name, value))
}

fn preview(contract: RecordedToolContract, result: &ToolResult) -> RecordedToolResult {
    RecordedToolResult {
        contract,
        raw: FieldWindow::json(&result.value, 0, 16 * 1024).expect("bounded JSON preview"),
    }
}

fn interpret(result: &ToolResult, output: Option<&ToolOutputDeclaration>) -> RecordedToolContract {
    let Some(output) = output else {
        return RecordedToolContract::Opaque;
    };
    if output.validate_value(&result.value).is_err() {
        return RecordedToolContract::Mismatch;
    }
    let mut fields = Vec::new();
    if let Some(properties) = output
        .schema()
        .get("properties")
        .and_then(serde_json::Value::as_object)
    {
        for (key, schema) in properties.iter().take(16) {
            let Some(value) = result.value.get(key) else {
                continue;
            };
            let label = schema
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(key);
            let label = FieldWindow::text(label, 0, 128).expect("bounded label");
            let mut value = FieldWindow::json(value, 0, 1024).expect("bounded field");
            if value.more {
                value.text.push('…');
            }
            fields.push((
                rsi_tools_protocol::safe_tool_text(label.text.as_bytes()),
                value.text,
            ));
        }
    }
    RecordedToolContract::Matched {
        id: output.contract_id().into(),
        version: output.version(),
        fields,
    }
}

async fn declaration_at_intent<F>(
    name: &str,
    intent_seq: u64,
    through: u64,
    mut read_page: impl FnMut(u64) -> F,
) -> Result<Option<ToolOutputDeclaration>>
where
    F: Future<Output = rsi_agent_store_protocol::Result<StoreControlPage>>,
{
    let identity = ToolOutputCatalog::identity();
    let mut snapshot = None;
    let mut after = 0;
    'pages: while after < through {
        let page = read_page(after).await.map_err(map_store_error)?;
        for (record, fact_cursor) in page.records.iter().zip(page.fact_cursors) {
            after = record.seq();
            let generation = match record.body() {
                AgentControlRecordBody::DomainStateCommitted { commit }
                    if commit.source().is_generation() =>
                {
                    Some(commit)
                }
                _ => None,
            };
            let initial =
                after == 1 && generation.is_some_and(|commit| commit.source().is_initial());
            if fact_cursor >= intent_seq && !initial {
                break 'pages;
            }
            if let Some(commit) = generation {
                let saved = commit
                    .updates()
                    .iter()
                    .map(rsi_agent_session_protocol::DomainStateUpdate::snapshot)
                    .find(|state| state.identity().id() == identity.id());
                if saved.is_some()
                    || initial
                    || commit.removed().iter().any(|id| id.id() == identity.id())
                {
                    // Domain values are shared. Decode only the declaration active at this cut.
                    snapshot = Some(saved.cloned());
                }
            }
            if fact_cursor >= intent_seq || after == through {
                break 'pages;
            }
        }
    }
    match snapshot {
        Some(Some(saved)) => {
            ToolOutputCatalog::recorded_declaration(&saved, name).map_err(|_| unavailable())
        }
        Some(None) => Ok(None),
        None => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_conversation::SourceRef;
    use rsi_tools_protocol::{ToolOutputDeclaration, ToolResult};
    use serde_json::json;

    #[tokio::test]
    async fn historical_intents_use_their_generation_even_after_later_adoptions() {
        use rsi_agent_session_protocol::{
            AgentControlRecord, DomainMutationSource, DomainRevision, DomainSnapshot,
            DomainStateCommit, DomainStateUpdate, DomainStateValue, GenerationSelection,
        };
        for (intent, expected) in [(4, 1), (12, 2), (24, 3), (34, 3)] {
            let mut records: Vec<_> = (1..=3)
                .map(|version| {
                    let catalog = ToolOutputCatalog::new(std::collections::BTreeMap::from([(
                        "echo".into(),
                        ToolOutputDeclaration::new(
                            "fixture.echo",
                            version,
                            json!({"type":"string"}),
                        )
                        .unwrap(),
                    )]))
                    .unwrap();
                    let source = if version == 1 {
                        DomainMutationSource::Generation {
                            selection: GenerationSelection::new("a".repeat(64)).unwrap(),
                            turn_id: None,
                        }
                    } else {
                        DomainMutationSource::Recovery {
                            selection: GenerationSelection::new("b".repeat(64)).unwrap(),
                        }
                    };
                    let commit = DomainStateCommit::new(
                        None,
                        source,
                        vec![
                            DomainStateUpdate::new(
                                DomainRevision::new(u64::from(version - 1)),
                                DomainSnapshot::new(
                                    ToolOutputCatalog::identity(),
                                    DomainStateValue::new(serde_json::to_value(catalog).unwrap())
                                        .unwrap(),
                                ),
                            )
                            .unwrap(),
                        ],
                    )
                    .unwrap();
                    AgentControlRecord::new(
                        u64::from(version),
                        1,
                        AgentControlRecordBody::DomainStateCommitted { commit },
                    )
                    .unwrap()
                })
                .collect();
            records.push(
                AgentControlRecord::new(
                    4,
                    1,
                    AgentControlRecordBody::DomainStateCommitted {
                        commit: DomainStateCommit::new(
                            None,
                            DomainMutationSource::Recovery {
                                selection: GenerationSelection::new("c".repeat(64)).unwrap(),
                            },
                            vec![],
                        )
                        .unwrap(),
                    },
                )
                .unwrap(),
            );
            let mut records = records.into_iter().zip([7, 8, 20, 30]);
            let mut reads = 0;
            let output = declaration_at_intent("echo", intent, 4, |after_seq| {
                let (record, fact_cursor) = records.next().unwrap();
                assert_eq!(record.seq(), after_seq + 1);
                reads += 1;
                std::future::ready(Ok(StoreControlPage {
                    after_seq,
                    durable_seq: 4,
                    durable_fact_seq: 40,
                    records: vec![record],
                    fact_cursors: vec![fact_cursor],
                }))
            })
            .await
            .unwrap()
            .unwrap();
            assert_eq!(
                reads,
                [7, 8, 20, 30]
                    .into_iter()
                    .position(|cursor| cursor >= intent)
                    .map_or(4, |i| i + 1)
            );
            assert_eq!(output.version(), expected);
        }
    }

    #[tokio::test]
    async fn fresh_generation_control_supplies_the_recorded_output_contract() {
        use rsi_agent_session_protocol::{
            AgentControlRecord, DomainMutationSource, DomainRevision, DomainSnapshot,
            DomainStateCommit, DomainStateUpdate, DomainStateValue, GenerationSelection,
        };
        let catalog = ToolOutputCatalog::new(std::collections::BTreeMap::from([(
            "echo".into(),
            ToolOutputDeclaration::new("fixture.echo", 1, json!({"type":"string"})).unwrap(),
        )]))
        .unwrap();
        let snapshot = DomainSnapshot::new(
            ToolOutputCatalog::identity(),
            DomainStateValue::new(serde_json::to_value(&catalog).unwrap()).unwrap(),
        );
        let record = AgentControlRecord::new(
            1,
            1,
            AgentControlRecordBody::DomainStateCommitted {
                commit: DomainStateCommit::new(
                    None,
                    DomainMutationSource::Generation {
                        selection: GenerationSelection::new("a".repeat(64)).unwrap(),
                        turn_id: None,
                    },
                    vec![DomainStateUpdate::new(DomainRevision::new(0), snapshot).unwrap()],
                )
                .unwrap(),
            },
        )
        .unwrap();
        let mut record = Some(record);
        assert_eq!(
            declaration_at_intent("echo", 2, 1, |after_seq| std::future::ready(Ok(
                StoreControlPage {
                    after_seq,
                    durable_seq: 1,
                    durable_fact_seq: 4,
                    records: vec![record.take().unwrap()],
                    fact_cursors: vec![4],
                }
            )))
            .await
            .unwrap()
            .as_ref(),
            catalog.get("echo")
        );
    }

    #[test]
    fn recorded_pair_rejects_other_effect_owner_turn_and_wrong_coordinates() {
        use rsi_agent_session_protocol::{EffectId, TurnId};
        use rsi_tools_protocol::ToolResultIdentity;
        let intent = SessionFact::new(
            2,
            1,
            SessionFactBody::ToolIntent {
                turn_id: TurnId::new("turn").unwrap(),
                effect_id: EffectId::new("effect").unwrap(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: EffectId::new("model").unwrap(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                identity: ToolResultIdentity::new("owner", "invoke", "call", "a".repeat(64))
                    .unwrap(),
                name: "echo".into(),
                arguments: json!({}),
                approval: None,
                parallel_safe: false,
            },
        )
        .unwrap();
        let entry = RecordedToolRead {
            intent: SourceRef {
                seq: 2,
                field: FactField::ToolArguments,
            },
            result: SourceRef {
                seq: 4,
                field: FactField::ToolValue,
            },
        };
        for (owner, effect, turn, seq, valid) in [
            ("owner", "effect", "turn", 4, true),
            ("other", "effect", "turn", 4, false),
            ("owner", "other", "turn", 4, false),
            ("owner", "effect", "other", 4, false),
            ("owner", "effect", "turn", 5, false),
        ] {
            let result = SessionFact::new(
                seq,
                1,
                SessionFactBody::ToolResult {
                    turn_id: TurnId::new(turn).unwrap(),
                    effect_id: EffectId::new(effect).unwrap(),
                    identity: ToolResultIdentity::new(owner, "invoke", "call", "a".repeat(64))
                        .unwrap(),
                    result: ToolResult::new(json!({}), vec![], false).unwrap(),
                    conclusion: None,
                },
            )
            .unwrap();
            assert_eq!(
                resolve(&entry, std::slice::from_ref(&intent), &[result]).is_ok(),
                valid
            );
        }
    }

    #[test]
    fn saved_output_projects_literal_fields_and_bounded_json_even_on_mismatch() {
        let declaration = ToolOutputDeclaration::new("fixture.echo", 1,
            json!({"type":"object","properties":{"label":{"type":"string","title":"Generation label"}},"required":["label"]})).unwrap();
        let result = ToolResult::new(
            json!({"label":"中文 <script>literal</script>"}),
            vec![],
            false,
        )
        .unwrap();
        let matched = interpret(&result, Some(&declaration));
        assert!(
            matches!(matched, RecordedToolContract::Matched { ref id, version: 1, ref fields } if id == "fixture.echo" && fields[0].0 == "Generation label" && fields[0].1.contains("中文 <script>literal</script>"))
        );
        assert!(matches!(
            interpret(&result, None),
            RecordedToolContract::Opaque
        ));
        let long = ToolResult::new(json!("中".repeat(8192)), vec![], false).unwrap();
        let mismatch = preview(interpret(&long, Some(&declaration)), &long);
        assert!(matches!(mismatch.contract, RecordedToolContract::Mismatch));
        assert!(mismatch.raw.more);
        assert!(mismatch.raw.text.len() <= 16 * 1024);
        assert!(mismatch.raw.text.starts_with('"'));
    }
}
