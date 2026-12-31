use super::{
    AgentMessageContent, EffectId, FrozenReference, InputMessageSource,
    MAXIMUM_REFERENCE_PREVIEW_BYTES, MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_SCAN_FACTS,
    MAXIMUM_REFERENCE_TEXT_BYTES, ModelEventPurpose, ReferenceBinding, ReferenceCapture,
    ReferenceMetadata, ReferenceOmission, ReferenceSnapshotEnvelope, ReferenceSnapshotRef,
    ReferenceSource, ReferenceSuffix, Result, SessionFact, SessionFactBody, SessionHeader, TurnId,
    invalid,
};
use rsi_agent_store_protocol::StoreFactSuffix;
#[cfg(test)]
use rsi_ai_protocol::{ContentDelta, LanguageEvent};

/// Only this module can construct or mutate an admitted capture envelope.
#[derive(Debug, serde::Serialize)]
#[serde(transparent)]
pub(super) struct ValidatedEnvelope(ReferenceSnapshotEnvelope);
impl ValidatedEnvelope {
    pub(super) fn new(envelope: ReferenceSnapshotEnvelope) -> Result<Self> {
        envelope.validate().map_err(invalid)?;
        Ok(Self(envelope))
    }
    pub(super) fn into_frozen(self, snapshot: ReferenceSnapshotRef) -> Result<FrozenReference> {
        let reference = FrozenReference {
            snapshot,
            metadata: self.0.metadata,
            preview: self.0.preview,
        };
        reference.validate().map_err(invalid)?;
        Ok(reference)
    }
}
#[cfg(test)]
impl ValidatedEnvelope {
    fn as_envelope(&self) -> &ReferenceSnapshotEnvelope {
        &self.0
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Consume the bounded suffix so its Facts drop before CAS publication."
)]
pub(super) fn capture(
    source: &SessionHeader,
    target: &SessionHeader,
    suffix: StoreFactSuffix,
) -> Result<ValidatedEnvelope> {
    suffix.validate(MAXIMUM_REFERENCE_SCAN_FACTS, MAXIMUM_REFERENCE_SCAN_BYTES)?;
    let mut parts = Vec::new();
    let mut remaining = MAXIMUM_REFERENCE_TEXT_BYTES;
    let mut retained_after = suffix.through_seq;
    let mut retained_through = 0;
    let mut content_limited = false;
    for group in groups(&suffix.facts).into_iter().rev() {
        // One bounded label per conversation block, independent of streaming chunk size.
        const LABEL_BYTES: usize = 96;
        if remaining <= LABEL_BYTES + 4 {
            content_limited = true;
            break;
        }
        let mut available = remaining - LABEL_BYTES;
        let mut retained = Vec::new();
        let mut first = 0;
        let mut last = 0;
        for (seq, text) in group.fragments.into_iter().rev() {
            let take = available.min(text.len());
            let start = text.ceil_char_boundary(text.len() - take);
            if start < text.len() {
                let text = &text[start..];
                available -= text.len();
                retained.push(text.to_owned());
                first = seq;
                last = last.max(seq);
            }
            if start > 0 {
                content_limited = true;
                break;
            }
        }
        if retained.is_empty() {
            content_limited = true;
            break;
        }
        retained.reverse();
        let label = format!("\n[{} · Facts {first}–{last}]\n", group.role);
        debug_assert!(label.len() <= LABEL_BYTES);
        let part = label + &retained.concat();
        remaining -= part.len();
        retained_after = first - 1;
        retained_through = retained_through.max(last);
        parts.push(part);
        if content_limited {
            break;
        }
    }
    if parts.is_empty() {
        return Err(invalid(
            "the bounded source interval contains no exportable conversation text",
        ));
    }
    parts.reverse();
    let text = parts.concat();
    let mut omissions = Vec::new();
    if suffix.after_seq() > 0 {
        omissions.push(if suffix.byte_limited {
            ReferenceOmission::ScanBytes
        } else {
            ReferenceOmission::FactLimit
        });
    }
    if content_limited {
        omissions.push(ReferenceOmission::ContentBytes);
    }
    let envelope = ReferenceSnapshotEnvelope {
        version: ReferenceSnapshotEnvelope::VERSION,
        metadata: ReferenceMetadata {
            source: ReferenceSource::Native {
                binding: ReferenceBinding {
                    session_id: source.session_id().clone(),
                    header_sha256: source.fingerprint().to_owned(),
                },
            },
            target: ReferenceBinding {
                session_id: target.session_id().clone(),
                header_sha256: target.fingerprint().to_owned(),
            },
            text_bytes: text.len(),
            capture: ReferenceCapture::Suffix {
                interval: ReferenceSuffix {
                    through_seq: suffix.through_seq,
                    scanned_after_seq: suffix.after_seq(),
                    retained_after_seq: retained_after,
                    retained_through_seq: retained_through,
                    scanned_bytes: suffix.encoded_bytes,
                    omissions,
                },
            },
        },
        preview: text[..text.floor_char_boundary(text.len().min(MAXIMUM_REFERENCE_PREVIEW_BYTES))]
            .into(),
        text,
    };
    ValidatedEnvelope::new(envelope)
}

#[derive(Eq, PartialEq)]
enum Block<'a> {
    Human(u64),
    ImportedAnswer(u64),
    Assistant(&'a TurnId, &'a EffectId, usize),
}
struct Group<'a> {
    key: Block<'a>,
    role: &'static str,
    fragments: Vec<(u64, std::borrow::Cow<'a, str>)>,
}
fn groups(facts: &[SessionFact]) -> Vec<Group<'_>> {
    let mut groups: Vec<Group<'_>> = Vec::new();
    for fact in facts {
        match fact.body() {
            SessionFactBody::ImportedExchange {
                question, reply, ..
            } => {
                append_group(
                    &mut groups,
                    Block::Human(fact.seq()),
                    "Human",
                    fact.seq(),
                    question,
                );
                if let rsi_agent_session_protocol::ImportedReply::Answer { text, .. } = reply {
                    append_group(
                        &mut groups,
                        Block::ImportedAnswer(fact.seq()),
                        "Assistant",
                        fact.seq(),
                        text,
                    );
                }
            }
            SessionFactBody::TurnAccepted { text, .. } => append_group(
                &mut groups,
                Block::Human(fact.seq()),
                "Human",
                fact.seq(),
                text,
            ),
            SessionFactBody::ImageRequested { request, .. } => append_group(
                &mut groups,
                Block::Human(fact.seq()),
                "Human",
                fact.seq(),
                request.prompt(),
            ),
            SessionFactBody::InputMessageClaimed {
                source: InputMessageSource::Human { .. },
                content,
                ..
            } => {
                for item in content {
                    if let AgentMessageContent::Text { text } = item {
                        append_group(
                            &mut groups,
                            Block::Human(fact.seq()),
                            "Human",
                            fact.seq(),
                            text,
                        );
                    }
                }
            }
            SessionFactBody::ModelAttemptSettled {
                turn_id,
                effect_id,
                purpose: ModelEventPurpose::Conversation,
                ..
            } => {
                for item in super::selected::reference_texts(fact) {
                    append_group(
                        &mut groups,
                        Block::Assistant(turn_id, effect_id, item.record.content_index),
                        "Assistant",
                        fact.seq(),
                        item.text,
                    );
                }
            }
            _ => {}
        }
    }
    groups
}
fn append_group<'a>(
    groups: &mut Vec<Group<'a>>,
    key: Block<'a>,
    role: &'static str,
    seq: u64,
    text: impl Into<std::borrow::Cow<'a, str>>,
) {
    let text = text.into();
    if text.is_empty() {
        return;
    }
    if let Some(last) = groups.last_mut()
        && last.key == key
    {
        last.fragments.push((seq, text));
    } else {
        groups.push(Group {
            key,
            role,
            fragments: vec![(seq, text)],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReferenceError;
    use rsi_agent_session_protocol::{
        AgentPresetId, ContributionId, FrozenAgentSettings, MessageId, SessionId, StepId,
    };
    use rsi_agent_store_protocol::SessionStore;
    use tokio_util::sync::CancellationToken;
    fn header() -> SessionHeader {
        SessionHeader::new_local(
            SessionId::new("test").unwrap(),
            1,
            "/workspace",
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "",
                rsi_ai_protocol::ModelRef::new("test", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap()
    }
    fn suffix(after: u64, bodies: Vec<SessionFactBody>) -> StoreFactSuffix {
        let facts: Vec<_> = bodies
            .into_iter()
            .enumerate()
            .map(|(index, body)| SessionFact::new(after + index as u64 + 1, 1, body).unwrap())
            .collect();
        StoreFactSuffix {
            through_seq: after + facts.len() as u64,
            encoded_bytes: facts.iter().map(SessionFact::encoded_len).sum(),
            facts,
            byte_limited: false,
        }
    }
    fn input(source: InputMessageSource, content: Vec<AgentMessageContent>) -> SessionFactBody {
        SessionFactBody::InputMessageClaimed {
            turn_id: TurnId::new("turn").unwrap(),
            step_id: StepId::new("step").unwrap(),
            source,
            content,
        }
    }
    fn text(text: &str) -> Vec<AgentMessageContent> {
        vec![AgentMessageContent::Text { text: text.into() }]
    }
    #[test]
    fn validated_capture_preserves_wire_bytes_and_checks_the_returned_cas_reference() {
        let header = header();
        let captured = || {
            capture(
                &header,
                &header,
                suffix(
                    0,
                    vec![input(
                        InputMessageSource::Human {
                            attribution: None,
                            message_id: MessageId::new("human").unwrap(),
                        },
                        text("visible \\\n界"),
                    )],
                ),
            )
            .unwrap()
        };
        let envelope = captured();
        let bytes = serde_json::to_vec(&envelope).unwrap();
        assert_eq!(bytes, serde_json::to_vec(&envelope.0).unwrap());
        let byte_len = u64::try_from(bytes.len()).unwrap();
        let snapshot = ReferenceSnapshotRef {
            capture_id: "fixture-capture".into(),
            sha256: "a".repeat(64),
            byte_len,
        };
        let expected = envelope.0.frozen(snapshot.clone()).unwrap();
        assert_eq!(envelope.into_frozen(snapshot).unwrap(), expected);
        for (sha256, byte_len) in [(String::new(), byte_len), ("a".repeat(64), 0)] {
            assert!(
                captured()
                    .into_frozen(ReferenceSnapshotRef {
                        capture_id: "fixture-capture".into(),
                        sha256,
                        byte_len
                    })
                    .is_err()
            );
        }
    }
    #[test]
    fn reference_fields_borrow_single_runs_and_preserve_interleaved_indices() {
        use rsi_ai_protocol::{ContentStart, FinishReason};
        let start = |index, content| LanguageEvent::ContentStarted { index, content };
        let delta = |index, text: &str| LanguageEvent::ContentDelta {
            index,
            delta: ContentDelta::Text(text.into()),
        };
        let body = settled(
            ModelEventPurpose::Conversation,
            [
                start(0, ContentStart::Text),
                start(1, ContentStart::Reasoning),
                start(2, ContentStart::Text),
                delta(2, "one fragment"),
                delta(0, "first "),
                LanguageEvent::ContentDelta {
                    index: 1,
                    delta: ContentDelta::Reasoning("hidden".into()),
                },
                delta(0, "second🦀"),
                LanguageEvent::Finished {
                    reason: FinishReason::MaxTokens,
                    replay: None,
                },
            ],
        );
        let fact = SessionFact::new(91, 1, body).unwrap();
        let encoded_bytes = fact.encoded_len();
        let window = rsi_agent_store_protocol::StoreFactWindow {
            after_seq: 90,
            through_seq: 91,
            durable_seq: 91,
            omitted: vec![],
            facts: vec![fact],
            encoded_bytes,
        };
        let fields: Vec<_> = crate::reference_texts(&window.facts[0]).collect();
        assert_eq!(fields.len(), 2);
        assert_eq!(
            (fields[0].record.content_index, fields[0].text.as_ref()),
            (0, "first second🦀")
        );
        assert_eq!(fields[1].record.content_index, 2);
        assert!(
            matches!(fields[1].text, std::borrow::Cow::Borrowed("one fragment")),
            "single text fragment was copied"
        );
        for field in &fields {
            let mut selection = rsi_agent_session_protocol::ReferenceSelection {
                record: field.record.clone(),
                through_seq: 91,
                start: 0,
                end: field.text.len(),
                text_sha256: hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
                    field.text.as_bytes(),
                )),
                scanned_bytes: encoded_bytes,
            };
            let selected =
                crate::selected_native_text(&window, &selection, field.text.len()).unwrap();
            assert_eq!(selected, field.text);
            selection.record.content_index = 1;
            assert!(crate::selected_native_text(&window, &selection, field.text.len()).is_err());
        }
    }

    fn model(purpose: ModelEventPurpose, delta: ContentDelta) -> SessionFactBody {
        use rsi_ai_protocol::{ContentStart, FinishReason, ToolCallKind};
        let content = match &delta {
            ContentDelta::Text(_) => ContentStart::Text,
            ContentDelta::Reasoning(_) => ContentStart::Reasoning,
            ContentDelta::ToolArguments(_) => ContentStart::ToolCall {
                id: "call".into(),
                name: "tool".into(),
                kind: ToolCallKind::Function,
            },
        };
        settled(
            purpose,
            [
                LanguageEvent::ContentStarted { index: 0, content },
                LanguageEvent::ContentDelta { index: 0, delta },
                LanguageEvent::Finished {
                    reason: FinishReason::MaxTokens,
                    replay: None,
                },
            ],
        )
    }
    fn settled(
        purpose: ModelEventPurpose,
        events: impl IntoIterator<Item = LanguageEvent>,
    ) -> SessionFactBody {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        SessionFactBody::ModelAttemptSettled {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new(format!("effect-{id}")).unwrap(),
            purpose,
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                events.into_iter().map(|event| (0, event)),
                true,
            )
            .unwrap(),
        }
    }
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "One sequential public-seam scenario preserves causality and exact evidence"
    )]
    fn export_excludes_reasoning_tools_injected_context_skills_and_nested_references() {
        let header = header();
        let nested = capture(
            &header,
            &header,
            suffix(
                0,
                vec![input(
                    InputMessageSource::Human {
                        attribution: None,
                        message_id: MessageId::new("nested").unwrap(),
                    },
                    text("nested-secret"),
                )],
            ),
        )
        .unwrap()
        .as_envelope()
        .frozen(ReferenceSnapshotRef {
            capture_id: "fixture-capture".into(),
            sha256: "b".repeat(64),
            byte_len: 100,
        })
        .unwrap();
        let exported = capture(
            &header,
            &header,
            suffix(
                0,
                vec![
                    input(
                        InputMessageSource::Human {
                            attribution: None,
                            message_id: MessageId::new("human").unwrap(),
                        },
                        vec![
                            AgentMessageContent::Text {
                                text: "visible-human".into(),
                            },
                            AgentMessageContent::Reference {
                                reference: Box::new(nested),
                            },
                        ],
                    ),
                    input(
                        InputMessageSource::AgentInstructions {
                            source: "instructions".into(),
                            sha256: "a".repeat(64),
                            replacement: false,
                            tombstone: false,
                        },
                        text("instruction-secret"),
                    ),
                    input(
                        InputMessageSource::SkillCatalog {
                            sha256: "a".repeat(64),
                        },
                        text("catalog-secret"),
                    ),
                    input(
                        InputMessageSource::UserSkillInvocation {
                            name: "skill".into(),
                            source: "skills/test/SKILL.md".into(),
                        },
                        text("skill-body-secret"),
                    ),
                    input(
                        InputMessageSource::PluginContext {
                            tool: None,
                            contribution_id: ContributionId::new("test.context").unwrap(),
                        },
                        text("plugin-secret"),
                    ),
                    input(
                        InputMessageSource::Agent {
                            message_id: MessageId::new("agent").unwrap(),
                            source_session_id: SessionId::new("child").unwrap(),
                        },
                        text("agent-message-secret"),
                    ),
                    model(
                        ModelEventPurpose::Conversation,
                        ContentDelta::Reasoning("reasoning-secret".into()),
                    ),
                    model(
                        ModelEventPurpose::ContextCompaction,
                        ContentDelta::Text("compaction-secret".into()),
                    ),
                    model(
                        ModelEventPurpose::Conversation,
                        ContentDelta::ToolArguments("tool-arguments-secret".into()),
                    ),
                    model(
                        ModelEventPurpose::Conversation,
                        ContentDelta::Text("visible-assistant".into()),
                    ),
                    SessionFactBody::ToolResult {
                        turn_id: TurnId::new("turn").unwrap(),
                        effect_id: EffectId::new("tool").unwrap(),
                        identity: rsi_tools_protocol::ToolResultIdentity::new(
                            "owner",
                            "invoke",
                            "call",
                            "a".repeat(64),
                        )
                        .unwrap(),
                        result: rsi_tools_protocol::ToolResult::new(
                            serde_json::json!({"data":"tool-result-secret"}),
                            vec![rsi_tools_protocol::ToolContent::Text {
                                text: "tool-content-secret".into(),
                            }],
                            false,
                        )
                        .unwrap()
                        .into(),
                        conclusion: None,
                    },
                ],
            ),
        )
        .unwrap();
        assert!(
            exported.as_envelope().text.contains("visible-human")
                && exported.as_envelope().text.contains("visible-assistant")
        );
        assert!(
            !exported.as_envelope().text.contains("secret"),
            "{}",
            exported.as_envelope().text
        );
        assert_eq!(exported.as_envelope().metadata.retained_interval().0, 1);
        assert_eq!(exported.as_envelope().metadata.retained_interval().1, 10);
    }
    #[test]
    fn streaming_deltas_coalesce_without_joining_distinct_model_blocks() {
        use rsi_ai_protocol::{ContentStart, FinishReason};
        let header = header();
        let envelope = capture(
            &header,
            &header,
            suffix(
                0,
                vec![
                    settled(
                        ModelEventPurpose::Conversation,
                        [
                            LanguageEvent::ContentStarted {
                                index: 0,
                                content: ContentStart::Reasoning,
                            },
                            LanguageEvent::ContentDelta {
                                index: 0,
                                delta: ContentDelta::Reasoning("hidden".into()),
                            },
                            LanguageEvent::ContentFinished { index: 0 },
                            LanguageEvent::ContentStarted {
                                index: 1,
                                content: ContentStart::Text,
                            },
                            LanguageEvent::ContentDelta {
                                index: 1,
                                delta: ContentDelta::Text("Hello ".into()),
                            },
                            LanguageEvent::ContentDelta {
                                index: 1,
                                delta: ContentDelta::Text("世界".into()),
                            },
                            LanguageEvent::ContentFinished { index: 1 },
                            LanguageEvent::ContentStarted {
                                index: 2,
                                content: ContentStart::Text,
                            },
                            LanguageEvent::ContentDelta {
                                index: 2,
                                delta: ContentDelta::Text("second block".into()),
                            },
                            LanguageEvent::ContentFinished { index: 2 },
                            LanguageEvent::Finished {
                                reason: FinishReason::Stop,
                                replay: None,
                            },
                        ],
                    ),
                    SessionFactBody::ImageRequested {
                        turn_id: TurnId::new("image").unwrap(),
                        model: rsi_ai_protocol::ModelRef::new("test", "image").unwrap(),
                        request: rsi_ai_protocol::ImageRequest::new(
                            "A visible human image prompt",
                            1,
                        )
                        .unwrap(),
                    },
                ],
            ),
        )
        .unwrap();
        assert!(envelope.as_envelope().text.contains("Hello 世界"));
        assert_eq!(envelope.as_envelope().text.matches("[Assistant").count(), 2);
        assert!(
            envelope
                .as_envelope()
                .text
                .contains("A visible human image prompt")
        );
        assert!(!envelope.as_envelope().text.contains("hidden"));
    }
    #[test]
    fn utf8_content_preview_and_source_coordinates_keep_their_exact_bounds() {
        let header = header();
        let envelope = capture(
            &header,
            &header,
            suffix(
                9_007_199_254_740_992,
                vec![model(
                    ModelEventPurpose::Conversation,
                    ContentDelta::Text("界".repeat(400_000)),
                )],
            ),
        )
        .unwrap();
        assert!(envelope.as_envelope().text.len() <= MAXIMUM_REFERENCE_TEXT_BYTES);
        assert!(envelope.as_envelope().preview.len() <= MAXIMUM_REFERENCE_PREVIEW_BYTES);
        assert!(
            envelope
                .as_envelope()
                .text
                .starts_with(&envelope.as_envelope().preview)
        );
        assert_eq!(
            envelope.as_envelope().metadata.omissions(),
            vec![
                ReferenceOmission::FactLimit,
                ReferenceOmission::ContentBytes
            ]
        );
        let value = serde_json::to_value(&envelope).unwrap();
        assert_eq!(
            value["metadata"]["capture"]["interval"]["through_seq"],
            "9007199254740993"
        );
        let decoded: ReferenceSnapshotEnvelope = serde_json::from_value(value).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded, envelope.0);
        let mut invalid = envelope.0;
        invalid.preview.push('x');
        assert!(ValidatedEnvelope::new(invalid).is_err());
        assert!(
            capture(
                &header,
                &header,
                suffix(
                    0,
                    vec![model(
                        ModelEventPurpose::Conversation,
                        ContentDelta::Reasoning("not exported".into())
                    )]
                )
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn verified_envelopes_reuse_decoding_but_keep_binding_checks_and_two_entry_bound() {
        let header = header();
        let store = rsi_agent_testkit::MemoryStore::default();
        let cache = std::sync::Mutex::new(crate::VerifiedEnvelopes::default());
        let stop = CancellationToken::new();
        let mut saved = Vec::new();
        for text in ["first", "second", "third"] {
            let envelope = capture(
                &header,
                &header,
                suffix(
                    0,
                    vec![model(
                        ModelEventPurpose::Conversation,
                        ContentDelta::Text(text.into()),
                    )],
                ),
            )
            .unwrap();
            let object = store
                .put_cas(serde_json::to_vec(&envelope).unwrap().into())
                .await
                .unwrap();
            let reference = envelope
                .as_envelope()
                .frozen(ReferenceSnapshotRef {
                    capture_id: "fixture-capture".into(),
                    sha256: object.sha256.clone(),
                    byte_len: object.byte_len,
                })
                .unwrap();
            let (first, _publication) = crate::load(&store, &header, &reference, &stop, &cache)
                .await
                .unwrap();
            for _ in 0..16 {
                let (again, _publication) = crate::load(&store, &header, &reference, &stop, &cache)
                    .await
                    .unwrap();
                assert!(
                    std::sync::Arc::ptr_eq(&first, &again),
                    "cache hits must reuse the decoded envelope"
                );
            }
            let mut tampered = reference.clone();
            tampered.preview = "changed".into();
            assert!(
                crate::load(&store, &header, &tampered, &stop, &cache)
                    .await
                    .is_err()
            );
            tampered = reference.clone();
            tampered.snapshot.byte_len += 1;
            assert!(
                crate::load(&store, &header, &tampered, &stop, &cache)
                    .await
                    .is_err()
            );
            saved.push((reference, first));
            assert!(cache.lock().unwrap().0.len() <= 2);
        }
        let (first, _publication) = crate::load(&store, &header, &saved[0].0, &stop, &cache)
            .await
            .unwrap();
        assert!(
            !std::sync::Arc::ptr_eq(&first, &saved[0].1),
            "oldest entry must be evicted"
        );
        assert_eq!(cache.lock().unwrap().0.len(), 2);
    }

    #[tokio::test]
    async fn reference_worker_panic_remains_distinct_from_caller_cancellation() {
        let runtime = rsi_meta::Runtime::default();
        let owner = crate::References::new(
            std::sync::Arc::new(rsi_agent_testkit::MemoryStore::default()),
            runtime.execution().clone(),
        );
        let result = owner
            .run::<(), _, _>(CancellationToken::new(), |_, _, _| async {
                panic!("injected reference worker failure")
            })
            .await;
        assert!(matches!(result, Err(ReferenceError::WorkerFailed)));
        owner.close().await;
        assert!(runtime.shutdown().await.is_clean());
    }
}
