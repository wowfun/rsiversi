use super::{
    Arc, Cut, Interval, Result, SessionFact, SessionId, SessionStore, StreamExt, Value, encoding,
    facts, invalid, json, store_error,
};
use rsi_agent_context::{
    ContextInit, ContextLimits, ContextPage, DefaultContextBuilder, ModelContextBuilder,
};
use rsi_agent_session_protocol::{
    EffectId, EvidencePart, ModelEventPurpose, RequestEvidence, SessionFactBody,
};
use rsi_agent_store_protocol::EvidenceOriginal;
use rsi_ai_protocol::{
    LanguageEvent, LanguageRequestOptions, Message, MessageContent, MessageRole,
    PreparedCallSnapshot,
};

// Policy headroom for resolved section text, decoded JSON and metadata copies;
// these factors account workspace, not Rust allocator overhead or an RSS bound.
const EVIDENCE_WORKSPACE_FACTOR: usize = 8;
const DIAGNOSTIC_METADATA_HEADROOM: usize = 16 * 1024;
// Normalized messages and overlapping original/replacement/final request JSON.
const REQUEST_WORKSPACE_FACTOR: usize = 4;

pub(super) struct Latest<'a> {
    pub interval: &'a Interval,
    pub effect: EffectId,
    pub intent: u64,
    pub response: SessionFact,
    snapshot: PreparedCallSnapshot,
    evidence: RequestEvidence,
}

pub(super) async fn latest(cut: &Cut) -> Result<Option<Latest<'_>>> {
    for interval in cut.intervals.iter().rev() {
        let mut before = interval
            .through
            .checked_add(1)
            .ok_or_else(|| invalid("export cursor overflow"))?;
        let mut completed = None;
        while before > interval.after + 1 {
            let page = cut
                .store
                .read_facts_before(
                    &interval.id,
                    before,
                    super::page_limit(before - 1 - interval.after),
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .map_err(store_error)?;
            before = page
                .facts
                .first()
                .ok_or_else(|| invalid("export diagnostic history is incomplete"))?
                .seq();
            for fact in page.facts.into_iter().rev() {
                let Some((wanted, _)) = &completed else {
                    if let SessionFactBody::ModelAttemptSettled {
                        effect_id,
                        attempt,
                        purpose: ModelEventPurpose::Conversation,
                        ..
                    } = fact.body()
                        && matches!(attempt.terminal(), LanguageEvent::Finished { .. })
                    {
                        completed = Some((effect_id.clone(), fact));
                    }
                    continue;
                };
                let intent = fact.seq();
                if let SessionFactBody::ModelIntent {
                    effect_id,
                    snapshot,
                    evidence,
                    ..
                } = fact.into_body()
                    && *wanted == effect_id
                {
                    let (_, response) = completed.expect("matched completion");
                    return Ok(Some(Latest {
                        interval,
                        effect: effect_id,
                        intent,
                        response,
                        snapshot,
                        evidence,
                    }));
                }
            }
        }
        if completed.is_some() {
            return Err(invalid("completed export response has no intent"));
        }
    }
    Ok(None)
}

pub(super) async fn evidence_record(
    store: &dyn SessionStore,
    id: &SessionId,
    fact: &SessionFact,
) -> Result<Option<Value>> {
    match fact.body() {
        SessionFactBody::ModelIntent {
            evidence,
            effect_id,
            purpose,
            snapshot,
            ..
        } => Ok(Some(
            json!({"session_id":id,"seq":fact.seq().to_string(),"effect_id":effect_id,"purpose":purpose,"snapshot":snapshot,"evidence":resolve(store,id,evidence).await?}),
        )),
        SessionFactBody::ManualCompaction {
            command_id,
            effect_id,
            event,
        } => {
            let rsi_agent_session_protocol::ManualCompactionEvent::Prepared(prepared) = event
            else {
                return Ok(None);
            };
            let rsi_agent_session_protocol::PreparedManualCompaction {
                plan,
                snapshot,
                evidence,
                generation,
                ..
            } = prepared.as_ref();
            Ok(Some(
                json!({"session_id":id,"seq":fact.seq().to_string(),"command_id":command_id,"effect_id":effect_id,
                "purpose":{"kind":"context_compaction","plan":plan},"generation":generation,"snapshot":snapshot,"evidence":resolve(store,id,evidence).await?}),
            ))
        }
        _ => Ok(None),
    }
}
async fn resolve(
    store: &dyn SessionStore,
    id: &SessionId,
    evidence: &RequestEvidence,
) -> Result<Value> {
    let RequestEvidence::Available { manifest, .. } = evidence else {
        return serde_json::to_value(evidence).map_err(encoding);
    };
    let mut value = json!({"availability":"available","manifest":manifest});
    for (section, part) in evidence.parts() {
        let key = serde_json::to_value(section)
            .map_err(encoding)?
            .as_str()
            .expect("section string")
            .to_string();
        let text: Result<String> = match part {
            EvidencePart::Inline(inline) => Ok(inline.text().to_owned()),
            EvidencePart::Reference {
                seq,
                section,
                sha256,
                bytes,
            } => match EvidenceOriginal::read(store, id, *seq).await {
                Ok(original) => original
                    .text(*section, sha256, *bytes)
                    .map(str::to_owned)
                    .map_err(encoding),
                Err(error) => Err(encoding(error)),
            },
        };
        // Evidence is opaque exact UTF-8. JSON parsing is needed only by reconstruction.
        if let Ok(text) = text {
            value[&key] = json!({"text":text,"sha256":part.sha256(),"bytes":part.bytes()});
        } else {
            value["availability"] = json!("unavailable");
            value["reason"] = json!("evidence_reference_invalid_or_missing");
            value[&key] = json!({"availability":"unavailable","reference":part});
        }
    }
    Ok(value)
}

pub(super) struct Diagnostic {
    pub value: Value,
    pub credit: Option<rsi_agent_context::ContextCredit>,
}
impl Diagnostic {
    pub(super) fn render(
        self,
        json_format: bool,
    ) -> Result<(String, Option<rsi_agent_context::ContextCredit>)> {
        let Self { value, mut credit } = self;
        let rendered = super::render_json(&value, json_format, credit.as_mut());
        drop(value);
        let text = match rendered {
            Err(super::SessionError::Capacity) => {
                drop(credit);
                return Ok((
                    super::render_value(&capacity_unavailable().value, json_format)?,
                    None,
                ));
            }
            other => other?,
        };
        if let Some(credit) = &mut credit {
            credit.resize(text.capacity()).map_err(context_error)?;
        }
        Ok((text, credit))
    }
}
fn capacity_unavailable() -> Diagnostic {
    Diagnostic {
        value: json!({"availability":"unavailable","reason":"context_capacity"}),
        credit: None,
    }
}
pub(super) async fn request(cut: &Cut, latest: &Latest<'_>) -> Result<Diagnostic> {
    let evidence = &latest.evidence;
    let snapshot = &latest.snapshot;
    let evidence_bytes = evidence
        .parts()
        .try_fold(0usize, |sum, (_, part)| sum.checked_add(part.bytes()))
        .ok_or_else(|| invalid("evidence weight overflow"))?;
    let initial = evidence_bytes
        .checked_mul(EVIDENCE_WORKSPACE_FACTOR)
        .and_then(|weight| weight.checked_add(DIAGNOSTIC_METADATA_HEADROOM))
        .ok_or_else(|| invalid("diagnostic weight overflow"))?;
    let Ok(mut credit) = cut.context_budget.reserve(initial) else {
        return Ok(capacity_unavailable());
    };
    let evidence = resolve(cut.store.as_ref(), &latest.interval.id, evidence).await?;
    let mut result = json!({"raw":false,"reconstructed":true,"approximate":true,"session_id":latest.interval.id,"intent_seq":latest.intent.to_string(),"effect_id":latest.effect,"snapshot":snapshot,
        "reconstructor":DefaultContextBuilder::default().identity(),"projection_limits":ContextLimits::default(),
        "warnings":["Reconstructed with the current default context builder; historical custom builders, context limits and provider transformations are not recorded. Default-context pruning and omission can differ from historical input. Recorded system/developer messages are placed before the reconstructed conversation; historical interleaving may differ.","Media are immutable references, not original provider payload bytes."],"evidence":evidence});
    if result["evidence"]["availability"] != "available" {
        result["availability"] = json!("unavailable");
        result["reason"] = json!("request_evidence_unavailable");
        return Ok(Diagnostic {
            value: result,
            credit: Some(credit),
        });
    }
    let model =
        rsi_ai_protocol::ModelRef::new(snapshot.deployment_id.clone(), snapshot.model.clone())
            .map_err(encoding)?;
    match reconstruct(cut, latest, &model, &result["evidence"], &mut credit).await {
        Ok(request) => {
            result["availability"] = json!("available");
            result["request"] = request;
        }
        Err(super::SessionError::Capacity) => {
            result["availability"] = json!("unavailable");
            result["reason"] = json!("context_capacity");
        }
        Err(error) => {
            result["availability"] = json!("unavailable");
            result["reason"] = json!("semantic_reconstruction_unavailable");
            let detail: String = error.to_string().chars().take(1024).collect();
            result["detail"] = json!(detail);
        }
    }
    Ok(Diagnostic {
        value: result,
        credit: Some(credit),
    })
}

fn context_error(error: rsi_agent_context::ContextError) -> super::SessionError {
    match error {
        rsi_agent_context::ContextError::Capacity => super::SessionError::Capacity,
        error => encoding(error),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one admitted reconstruction binds the exact export interval and recorded options"
)]
async fn reconstruct(
    cut: &Cut,
    latest: &Latest<'_>,
    model: &rsi_ai_protocol::ModelRef,
    evidence: &Value,
    credit: &mut rsi_agent_context::ContextCredit,
) -> Result<Value> {
    if latest.interval.after != 0 {
        return Err(invalid(
            "inherited request requires history before the selected parent interval",
        ));
    }
    let header = if latest.interval.id == *cut.header.session_id() {
        (*cut.header).clone()
    } else {
        cut.store
            .header(&latest.interval.id)
            .await
            .map_err(store_error)?
    };
    let builder = DefaultContextBuilder::default();
    let mut cursor = builder
        .open(ContextInit {
            identity: builder.identity(),
            header: header.clone(),
            limits: ContextLimits::default(),
            budget: cut.context_budget.clone(),
            checkpoint: None,
        })
        .map_err(context_error)?;
    // Only the exported Session's authenticated inherited chain may be consulted.
    if header.history_origin().is_some() {
        if latest.interval.id != *cut.header.session_id() {
            return Err(invalid(
                "inherited request requires an ancestor outside the selected export",
            ));
        }
        for source_header in &cut.fork_sources {
            let origin = source_header
                .history_origin()
                .ok_or_else(|| invalid("fork source has no inherited interval"))?;
            cursor
                .ingest(ContextPage::ForkSource(source_header))
                .map_err(context_error)?;
            let interval = Interval {
                id: origin.parent_session_id.clone(),
                after: origin.resolved_after_seq,
                through: origin.resolved_terminal_seq,
            };
            let mut source = facts(cut.store.as_ref(), &interval);
            while let Some(fact) = source.next().await {
                cursor
                    .ingest(ContextPage::ForkSeed(&[Arc::new(fact?)]))
                    .map_err(context_error)?;
            }
        }
        cursor
            .ingest(ContextPage::FinishSeed)
            .map_err(context_error)?;
    }
    let interval = Interval {
        id: latest.interval.id.clone(),
        after: 0,
        through: latest.intent - 1,
    };
    let mut source = facts(cut.store.as_ref(), &interval);
    while let Some(fact) = source.next().await {
        cursor
            .ingest(ContextPage::Canonical(&[Arc::new(fact?)]))
            .map_err(context_error)?;
    }
    let (options, profile) = recorded_inputs(evidence)?;
    let projected = cursor
        .build(options, model, &profile)
        .map_err(context_error)?;
    let copies = projected
        .encoded_weight()
        .checked_mul(REQUEST_WORKSPACE_FACTOR)
        .and_then(|weight| weight.checked_add(credit.bytes()))
        .ok_or_else(|| invalid("diagnostic weight overflow"))?;
    credit.resize(copies).map_err(context_error)?;
    let mut messages: Vec<Message> = serde_json::from_str(
        evidence["system"]["text"]
            .as_str()
            .ok_or_else(|| invalid("missing request system"))?,
    )
    .map_err(encoding)?;
    for message in projected
        .messages()
        .iter()
        .filter(|message| !matches!(message.role(), MessageRole::System | MessageRole::Developer))
    {
        let content = message
            .content()
            .iter()
            .map(|item| match item {
                MessageContent::Reasoning { text, .. } => MessageContent::Reasoning {
                    text: text.clone(),
                    evidence: None,
                },
                other => other.clone(),
            })
            .collect();
        messages.push(if message.role() == MessageRole::Assistant {
            Message::assistant(content).map_err(encoding)?
        } else {
            message.clone()
        });
    }
    let mut request = serde_json::to_value(projected).map_err(encoding)?;
    request["messages"] = serde_json::to_value(messages).map_err(encoding)?;
    let request: rsi_ai_protocol::LanguageRequest =
        serde_json::from_value(request).map_err(encoding)?;
    serde_json::to_value(request).map_err(encoding)
}

fn recorded_inputs(
    evidence: &Value,
) -> Result<(LanguageRequestOptions, rsi_ai_protocol::LanguageProfile)> {
    let configuration: Value = serde_json::from_str(
        evidence["configuration"]["text"]
            .as_str()
            .ok_or_else(|| invalid("missing request configuration"))?,
    )
    .map_err(encoding)?;
    let tools: Value = serde_json::from_str(
        evidence["tools"]["text"]
            .as_str()
            .ok_or_else(|| invalid("missing request tools"))?,
    )
    .map_err(encoding)?;
    let options = LanguageRequestOptions::new(
        serde_json::from_value(tools["definitions"].clone()).map_err(encoding)?,
        serde_json::from_value(tools["choice"].clone()).map_err(encoding)?,
        serde_json::from_value(tools["hosted"].clone()).map_err(encoding)?,
        serde_json::from_value(configuration["response_format"].clone()).map_err(encoding)?,
        serde_json::from_value(configuration["settings"].clone()).map_err(encoding)?,
        serde_json::from_value(configuration["extensions"].clone()).map_err(encoding)?,
    )
    .map_err(encoding)?;
    let profile = serde_json::from_value(
        configuration
            .get("language_profile")
            .ok_or_else(|| invalid("historical language profile was not recorded"))?
            .clone(),
    )
    .map_err(encoding)?;
    Ok((options, profile))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::EvidenceSection;
    #[tokio::test]
    async fn corrupt_reference_keeps_valid_sections_and_never_reconstructs_fabricated_input() {
        let store = rsi_agent_testkit::MemoryStore::new();
        let evidence = RequestEvidence::Available {
            configuration: EvidencePart::inline("{}".into()),
            system: EvidencePart::Reference {
                seq: 1,
                section: EvidenceSection::System,
                sha256: "a".repeat(64),
                bytes: 4,
            },
            tools: EvidencePart::inline("{}".into()),
            manifest: vec![],
        };
        let value = resolve(
            &store,
            &SessionId::new("missing-source").unwrap(),
            &evidence,
        )
        .await
        .unwrap();
        assert_eq!(value["availability"], "unavailable");
        assert_eq!(value["configuration"]["text"], "{}");
        assert_eq!(value["tools"]["text"], "{}");
        assert_eq!(value["system"]["availability"], "unavailable");
        assert!(value["system"].get("text").is_none());
    }
    #[tokio::test]
    async fn referenced_sections_require_both_original_digest_and_length() {
        use crate::tests::{accepted, append, evidence, header, intent};
        let store = rsi_agent_testkit::MemoryStore::new();
        let header = header();
        let original = evidence();
        append(
            &store,
            &header,
            0,
            vec![accepted("original"), intent("original", original.clone())],
        )
        .await;
        let original_part = original.part(EvidenceSection::System).unwrap();
        let mut referenced = original.clone();
        let RequestEvidence::Available { system, .. } = &mut referenced else {
            unreachable!()
        };
        *system = EvidencePart::Reference {
            seq: 2,
            section: EvidenceSection::System,
            sha256: original_part.sha256().into(),
            bytes: original_part.bytes().try_into().unwrap(),
        };
        let resolved = resolve(&store, header.session_id(), &referenced)
            .await
            .unwrap();
        assert_eq!(resolved["availability"], "available");
        assert_eq!(
            resolved["system"]["text"],
            resolve(&store, header.session_id(), &original)
                .await
                .unwrap()["system"]["text"]
        );
        for corrupt_digest in [true, false] {
            let mut corrupt = referenced.clone();
            let RequestEvidence::Available {
                system: EvidencePart::Reference { sha256, bytes, .. },
                ..
            } = &mut corrupt
            else {
                unreachable!()
            };
            if corrupt_digest {
                *sha256 = "f".repeat(64);
            } else {
                *bytes += 1;
            }
            let resolved = resolve(&store, header.session_id(), &corrupt)
                .await
                .unwrap();
            assert_eq!(resolved["availability"], "unavailable");
            assert_eq!(resolved["reason"], "evidence_reference_invalid_or_missing");
            assert!(resolved["system"].get("text").is_none());
            assert!(resolved["configuration"].get("text").is_some());
        }
    }
}
