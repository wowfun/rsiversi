use super::*;
use rsi_agent_session_protocol::{EffectId, ModelAttemptBuilder, ModelEventPurpose, SessionFact};
use rsi_agent_turn_protocol::{ModelLiveSnapshot, ModelLiveStatus, ObservationRetention};
use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason};

#[test]
fn maintenance_text_result_is_json_on_stdout() {
    let mut renderer = CliRenderState::default();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let value = serde_json::json!({"operation_id":"purge-test","complete":true});
    renderer
        .write(
            &mut stdout,
            &mut stderr,
            OutputMode::Text,
            &CliEvent::Notice {
                kind: "session_maintenance",
                value: value.clone(),
            },
        )
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&stdout).unwrap(),
        value
    );
    assert!(stderr.is_empty());
}

#[tokio::test]
async fn resume_workspace_accepts_same_directory_and_rejects_different_directory() {
    let temporary = tempfile::tempdir().unwrap();
    let root =
        rsi_workspace_protocol::canonical_native_path(temporary.path().canonicalize().unwrap());
    let workspace = root.join("workspace");
    let other = root.join("other");
    std::fs::create_dir_all(workspace.join("child")).unwrap();
    std::fs::create_dir(&other).unwrap();
    // This is the ordinary absolute path accepted at the user-facing boundary.
    let expected = workspace.to_str().unwrap();
    check_resume_workspace(&workspace, expected).await.unwrap();
    check_resume_workspace(&workspace.join("child").join(".."), expected)
        .await
        .unwrap();
    let mismatch = check_resume_workspace(&other, expected).await.unwrap_err();
    assert!(
        mismatch
            .to_string()
            .contains("does not match the durable Session workspace")
    );
    assert!(
        check_resume_workspace(&temporary.path().join("missing"), expected)
            .await
            .is_err()
    );
}

fn streaming_text(
    text: &str,
    session_id: &SessionId,
    turn_id: &TurnId,
    effect_id: &EffectId,
    pool: &ObservationRetention,
) -> (ModelAttemptBuilder, CliEvent) {
    let mut builder = ModelAttemptBuilder::new();
    builder
        .push(
            0,
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
        )
        .unwrap();
    builder
        .push(
            1,
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Text(text.into()),
            },
        )
        .unwrap();
    let model = CliEvent::Model {
        snapshot: pool
            .retain_model(Arc::new(ModelLiveSnapshot {
                after_seq: 0,
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
                purpose: ModelEventPurpose::Conversation,
                revision: 1,
                prefix: builder.prefix(),
                status: ModelLiveStatus::Streaming,
            }))
            .unwrap(),
    };
    (builder, model)
}

#[test]
fn model_prefix_before_started_is_replayed_once_when_start_arrives() {
    let session_id = SessionId::new("session").unwrap();
    let turn_id = TurnId::new("turn").unwrap();
    let effect_id = EffectId::new("effect").unwrap();
    let pool = ObservationRetention::default();
    let (mut builder, model) =
        streaming_text("head 界🦀", &session_id, &turn_id, &effect_id, &pool);
    let fact = |seq, body| CliEvent::Fact {
        session_id: session_id.clone(),
        fact: pool
            .retain_fact(Arc::new(SessionFact::new(seq, seq, body).unwrap()))
            .unwrap(),
        durable_seq: seq,
    };
    let started = fact(
        1,
        SessionFactBody::ModelStarted {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
        },
    );
    let mut renderer = CliRenderState::default();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    renderer
        .write(&mut stdout, &mut stderr, OutputMode::Text, &model)
        .unwrap();
    assert!(stdout.is_empty());
    renderer
        .write(&mut stdout, &mut stderr, OutputMode::Text, &started)
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&stdout), "head 界🦀");
    renderer
        .write(&mut stdout, &mut stderr, OutputMode::Text, &model)
        .unwrap();
    builder
        .push(
            2,
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Text(" tail".into()),
            },
        )
        .unwrap();
    builder
        .push(3, LanguageEvent::ContentFinished { index: 0 })
        .unwrap();
    builder
        .push(
            4,
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        )
        .unwrap();
    let settled = fact(
        2,
        SessionFactBody::ModelAttemptSettled {
            turn_id,
            effect_id,
            purpose: ModelEventPurpose::Conversation,
            attempt: builder.finish(true).unwrap(),
        },
    );
    renderer
        .write(&mut stdout, &mut stderr, OutputMode::Text, &settled)
        .unwrap();
    renderer
        .write(&mut stdout, &mut stderr, OutputMode::Text, &model)
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&stdout), "head 界🦀 tail");
    drop(model);
    drop(started);
    drop(settled);
    assert_eq!(pool.retained_bytes(), 0);
}

#[test]
fn pending_model_credit_is_released_by_settlement_or_terminal() {
    for settle in [false, true] {
        let session_id = SessionId::new("session").unwrap();
        let turn_id = TurnId::new("turn").unwrap();
        let effect_id = EffectId::new("effect").unwrap();
        let pool = ObservationRetention::default();
        let mut renderer = CliRenderState::default();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (mut builder, model) =
            streaming_text("pending", &session_id, &turn_id, &effect_id, &pool);
        renderer
            .write(&mut stdout, &mut stderr, OutputMode::Text, &model)
            .unwrap();
        drop(model);
        assert!(stdout.is_empty());
        assert!(pool.retained_bytes() > 0);
        let body = if settle {
            builder
                .push(2, LanguageEvent::ContentFinished { index: 0 })
                .unwrap();
            builder
                .push(
                    3,
                    LanguageEvent::Finished {
                        reason: FinishReason::Stop,
                        replay: None,
                    },
                )
                .unwrap();
            SessionFactBody::ModelAttemptSettled {
                turn_id,
                effect_id,
                purpose: ModelEventPurpose::Conversation,
                attempt: builder.finish(true).unwrap(),
            }
        } else {
            SessionFactBody::TurnTerminal {
                turn_id,
                outcome: TurnOutcome::Cancelled,
                result: None,
            }
        };
        renderer
            .write(
                &mut stdout,
                &mut stderr,
                OutputMode::Text,
                &CliEvent::Fact {
                    session_id,
                    durable_seq: 1,
                    fact: pool
                        .retain_fact(Arc::new(SessionFact::new(1, 1, body).unwrap()))
                        .unwrap(),
                },
            )
            .unwrap();
        assert_eq!(pool.retained_bytes(), 0);
        assert_eq!(
            String::from_utf8_lossy(&stdout),
            if settle { "pending" } else { "" }
        );
    }
}

#[test]
fn cli_export_accepts_inline_values_for_every_short_option() {
    use rsi_session_protocol::export::ExportInclude::{Header, Messages};
    for arguments in [
        vec!["--export", "latest", "-f=json", "-i=h,m", "-o=out.json"],
        vec![
            "--export",
            "latest",
            "--format=json",
            "--include=h,m",
            "--export-path=out.json",
        ],
    ] {
        let command =
            SessionCommand::parse(arguments.into_iter().map(OsString::from).collect()).unwrap();
        assert_eq!(
            command.export_command.options.format,
            rsi_session_protocol::export::ExportFormat::Json
        );
        assert_eq!(command.export_command.path.as_deref(), Some("out.json"));
        assert_eq!(
            command.export_command.options.include,
            rsi_session_protocol::export::ExportSections::try_from(
                std::collections::BTreeSet::from([Header, Messages])
            )
            .unwrap()
        );
    }
}

#[test]
fn interrupted_line_reads_preserve_the_partial_input() {
    struct Source(usize);
    impl std::io::Read for Source {
        fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
            self.0 += 1;
            match self.0 {
                1 => {
                    output[..3].copy_from_slice(b"one");
                    Ok(3)
                }
                2 | 3 => Err(std::io::ErrorKind::Interrupted.into()),
                4 => {
                    output[..4].copy_from_slice(b"two\n");
                    Ok(4)
                }
                _ => Ok(0),
            }
        }
    }
    let mut reader = std::io::BufReader::new(Source(0));
    assert!(
        matches!(read_bounded_stdin_line(&mut reader), SessionInput::Line(text) if text == "onetwo")
    );
    assert!(matches!(
        read_bounded_stdin_line(&mut reader),
        SessionInput::Eof
    ));
}

#[test]
fn terminal_rendering_neutralizes_bidi_controls_without_removing_joiners() {
    assert_eq!(
        crate::terminal_text("ab\u{202e}cd\u{202c}\u{2066}x\u{2069}\u{200f}\u{061c}\r"),
        "ab�cd��x����"
    );
    assert_eq!(
        crate::terminal_text("中文\n\t👩\u{200d}💻"),
        "中文\n\t👩\u{200d}💻"
    );
}

#[test]
fn text_session_queries_write_their_results_to_stdout() {
    let mut output = Vec::new();
    let mut wrote = false;
    let mut newline = false;
    crate::write_text_event(&mut output, &crate::CliEvent::Notice {
        kind: "sessions", value: serde_json::json!({"sessions": [{"session_id": "readable-session"}], "has_more": false}),
    }, &mut wrote, &mut newline).unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("readable-session"),
        "text query results were omitted from stdout"
    );
    assert!(wrote && newline);
}

#[tokio::test]
async fn cancelled_terminal_keeps_its_finish_line_under_renderer_backpressure() {
    use crate::{CliRenderMessage, send_finish_line};
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    sender.send(CliRenderMessage::FinishLine).await.unwrap();
    let stopped = CancellationToken::new();
    let mut finishing = Box::pin(send_finish_line(&sender, &stopped));
    assert!(
        futures_util::poll!(&mut finishing).is_pending(),
        "cancelled terminal discarded its trailing newline under pressure"
    );
    receiver.recv().await.unwrap();
    finishing.await.unwrap();
    assert!(matches!(
        receiver.recv().await,
        Some(CliRenderMessage::FinishLine)
    ));
}

#[derive(Debug, Default)]
pub(crate) struct UnknownThenAcceptedHandle {
    pub(crate) created: std::sync::Mutex<Vec<CreateSession>>,
    pub(crate) draft_header:
        std::sync::Mutex<Option<Arc<rsi_agent_session_protocol::SessionHeader>>>,
    pub(crate) approvals: std::sync::Mutex<Vec<rsi_approval_protocol::ApprovalRequest>>,
    pub(crate) approval_answers: std::sync::atomic::AtomicUsize,
    pub(crate) approval_failure: std::sync::atomic::AtomicBool,
    pub(crate) capture: std::sync::Mutex<Option<rsi_agent_session_protocol::FrozenReference>>,
    pub(crate) capture_gate: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    pub(crate) captures: std::sync::atomic::AtomicUsize,
    pub(crate) preview_failure: std::sync::atomic::AtomicBool,
    pub(crate) release_failure: std::sync::atomic::AtomicBool,
    pub(crate) released_references:
        std::sync::Mutex<Vec<rsi_agent_session_protocol::ReferenceSnapshotRef>>,
    pub(crate) queue_requests:
        std::sync::Mutex<Vec<rsi_agent_session_protocol::QueueMutationRequest>>,
    pub(crate) queue_receipt:
        std::sync::Mutex<Option<rsi_agent_session_protocol::QueueMutationReceipt>>,

    pub(crate) answers: std::sync::Mutex<Vec<rsi_user_questions_protocol::QuestionAnswer>>,
    pub(crate) commands:
        std::sync::Mutex<Vec<rsi_agent_session_protocol::SessionCommandInvocation>>,
    pub(crate) command_receipt:
        std::sync::Mutex<Option<rsi_agent_session_protocol::SessionCommandReceipt>>,
    pub(crate) submitted_requests: std::sync::Mutex<Vec<SubmitInput>>,
    pub(crate) inspection:
        std::sync::Mutex<Option<rsi_agent_store_protocol::StoreSessionInspection>>,
    pub(crate) inspection_capacity: std::sync::atomic::AtomicUsize,
    pub(crate) submissions: std::sync::atomic::AtomicUsize,
    pub(crate) cancellation_race: bool,
    pub(crate) observation_gate: Option<Arc<tokio::sync::Semaphore>>,
    pub(crate) query_finds_message: bool,
    pub(crate) status_error: std::sync::Mutex<Option<SessionError>>,
    pub(crate) queries: std::sync::atomic::AtomicUsize,
    pub(crate) cancellations: std::sync::Mutex<Vec<CancelTarget>>,
    pub(crate) fail_observation: bool,
    pub(crate) observations: std::sync::atomic::AtomicUsize,
    pub(crate) first_status_error: Option<SessionError>,
    pub(crate) interaction_polls: std::sync::atomic::AtomicUsize,
    pub(crate) model_observations: std::sync::atomic::AtomicUsize,
    pub(crate) interaction_failures: std::sync::atomic::AtomicUsize,
    pub(crate) interaction_capacity: std::sync::atomic::AtomicUsize,
    pub(crate) capacity_error: Option<SessionError>,
    pub(crate) observation_capacity: std::sync::atomic::AtomicUsize,
    pub(crate) pending_question:
        std::sync::Mutex<Option<rsi_user_questions_protocol::QuestionRequest>>,
    pub(crate) history_error: Option<SessionError>,
    pub(crate) history_facts:
        std::sync::Mutex<Option<Vec<rsi_agent_session_protocol::SessionFact>>>,
    pub(crate) history_requests: std::sync::Mutex<Vec<Option<u64>>>,
    pub(crate) read_gate: Option<Arc<tokio::sync::Semaphore>>,
    pub(crate) read_active: std::sync::atomic::AtomicUsize,
    pub(crate) export_gate: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    pub(crate) exports_entered: std::sync::atomic::AtomicUsize,
}

impl UnknownThenAcceptedHandle {
    async fn wait_read(&self) {
        if let Some(gate) = &self.read_gate {
            struct Active<'a>(&'a std::sync::atomic::AtomicUsize);
            impl Drop for Active<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            self.read_active
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _active = Active(&self.read_active);
            gate.acquire().await.unwrap().forget();
        }
    }
}

#[async_trait::async_trait]
impl SessionHandle for UnknownThenAcceptedHandle {
    async fn capture_reference(
        &self,
        _: SessionId,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::FrozenReference> {
        let index = self
            .captures
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let gate = self.capture_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
        let mut reference = self
            .capture
            .lock()
            .unwrap()
            .clone()
            .ok_or(SessionError::Capacity)?;
        reference.snapshot.capture_id = format!("capture-{index}");
        Ok(reference)
    }
    async fn preview_reference(
        &self,
        reference: rsi_agent_session_protocol::FrozenReference,
        offset: usize,
        _: usize,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::ReferenceTextPage> {
        if self
            .preview_failure
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(SessionError::Capacity);
        }
        Ok(rsi_agent_session_protocol::ReferenceTextPage {
            recorded: None,
            reference,
            offset,
            next_offset: offset,
            text: String::new(),
            has_more: false,
        })
    }

    async fn release_reference(
        &self,
        snapshot: rsi_agent_session_protocol::ReferenceSnapshotRef,
    ) -> rsi_session_protocol::Result<()> {
        if self
            .release_failure
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(SessionError::Capacity);
        }
        self.released_references.lock().unwrap().push(snapshot);
        Ok(())
    }
    async fn resume_queue(
        &self,
        _: rsi_agent_session_protocol::QueueResumeRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::QueueResumeReceipt> {
        unreachable!("this fixture exercises queue edits")
    }
    async fn mutate_queue(
        &self,
        edit: rsi_agent_session_protocol::FrozenQueueMutation,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::QueueMutationReceipt> {
        use rsi_agent_session_protocol::{
            QueueMutation, QueueMutationOutcome as Outcome, QueueMutationReceipt,
        };
        let (request, request_fingerprint) = edit.into_parts();
        let mut calls = self.queue_requests.lock().unwrap();
        calls.push(request.clone());
        let outcome = match &request.mutation {
            QueueMutation::Withdraw => Outcome::Withdrawn,
            QueueMutation::Replace { new_message_id, .. } => Outcome::Replaced {
                message_id: new_message_id.clone(),
                accepted_control_seq: 3,
            },
            QueueMutation::ConvertToSteer {
                new_message_id,
                expected_turn_id,
            } => Outcome::Converted {
                message_id: new_message_id.clone(),
                accepted_control_seq: 3,
                bound_turn_id: expected_turn_id.clone(),
            },
        };
        let receipt = QueueMutationReceipt {
            operation_id: request.operation_id.clone(),
            request_fingerprint,
            slot_id: request.slot_id,
            expected_message_id: request.expected_message_id,
            control_seq: 4,
            outcome,
        };
        *self.queue_receipt.lock().unwrap() = Some(receipt.clone());
        if calls.len() == 1 {
            Err(SessionError::QueueOutcomeUnknown {
                operation_id: request.operation_id,
            })
        } else {
            Ok(receipt)
        }
    }
    async fn queue_mutation_status(
        &self,
        _: &rsi_agent_session_protocol::QueueOperationId,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>>
    {
        Ok(self.queue_receipt.lock().unwrap().clone())
    }

    async fn export(
        &self,
        _: rsi_session_protocol::export::ExportOptions,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::export::ExportStream> {
        let gate = self.export_gate.lock().unwrap().clone();
        self.exports_entered
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gate) = gate {
            gate.acquire().await.unwrap().forget();
        }
        Err(SessionError::NotFound("fixture export".into()))
    }

    async fn tree_metrics(
        &self,
        _: bool,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::TreeMetricsRead> {
        Err(rsi_session_protocol::SessionError::NotFound(
            "fixture tree metrics".into(),
        ))
    }
    async fn peek_job(
        &self,
        _: rsi_agent_turn_protocol::JobPreviewRequest,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::JobPreviewPage> {
        self.wait_read().await;
        Err(rsi_session_protocol::SessionError::NotFound(
            "fixture preview".into(),
        ))
    }
    async fn draft_snapshot(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionDraftView> {
        Ok(rsi_session_protocol::SessionDraftView {
            header: self
                .draft_header
                .lock()
                .unwrap()
                .as_ref()
                .expect("fixture draft")
                .clone(),
            revision: 0,
            command_inputs: Vec::new(),
        })
    }
    async fn observe_draft(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::DraftRevisionStream> {
        panic!("unexpected draft observation")
    }
    async fn preset_view(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionPresetView> {
        let draft = self.draft_snapshot().await?;
        Ok(rsi_session_protocol::SessionPresetView {
            preset_id: draft.header.agent_preset_id().clone(),
            revision: Some(rsi_agent_session_protocol::CommandRevision::Draft {
                revision: draft.revision,
            }),
        })
    }
    async fn select_published_preset(
        &self,
        _: rsi_session_protocol::SelectPublishedPreset,
    ) -> rsi_session_protocol::Result<u64> {
        panic!("unexpected published preset selection")
    }
    async fn select_preset(
        &self,
        _: rsi_session_protocol::SelectDraftPreset,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionDraftView> {
        panic!("unexpected preset selection")
    }

    async fn commands(
        &self,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::SessionCommandsView> {
        use rsi_agent_session_protocol::*;
        Ok(SessionCommandsView::new(
            CommandRevision::Draft { revision: 0 },
            vec![
                SessionCommandDescriptor::new(
                    ContributionId::new("fixture.plan").unwrap(),
                    "plan",
                    "Plan on or off",
                    true,
                    Some(rsi_agent_session_protocol::ComposerCommandInput::Text {
                        attachments: false,
                        hint: "Arguments".into(),
                    }),
                )
                .unwrap(),
            ],
        )
        .unwrap())
    }
    async fn execute_command(
        &self,
        invocation: rsi_agent_session_protocol::SessionCommandInvocation,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::SessionCommandReceipt> {
        self.commands.lock().unwrap().push(invocation.clone());
        Err(SessionError::CommandOutcomeUnknown {
            request_id: invocation.request_id,
        })
    }
    async fn command_status(
        &self,
        _: &rsi_agent_session_protocol::DomainRequestId,
    ) -> rsi_session_protocol::Result<Option<rsi_agent_session_protocol::SessionCommandReceipt>>
    {
        Ok(self.command_receipt.lock().unwrap().clone())
    }

    async fn read_message(
        &self,
        _message_id: &MessageId,
        _accepted_control_seq: u64,
    ) -> rsi_session_protocol::Result<rsi_agent_session_protocol::AgentMessage> {
        self.wait_read().await;
        Err(SessionError::NotFound("fixture message body".into()))
    }

    async fn observe_models(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ModelLiveStream> {
        self.model_observations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::pin(futures_util::stream::pending()))
    }
    async fn observe_projections(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::ProjectionStream> {
        Ok(Box::pin(futures_util::stream::pending()))
    }
    async fn observe_interactions(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::InteractionStream> {
        let snapshot = rsi_session_protocol::InteractionRetention::default().retain(
            self.pending_approvals().await?,
            self.pending_questions().await?,
            None,
        )?;
        Ok(Box::pin(futures_util::StreamExt::chain(
            futures_util::stream::once(async move { Ok(snapshot) }),
            futures_util::stream::pending(),
        )))
    }
    async fn evidence(
        &self,
        _: rsi_session_protocol::EvidenceRead,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::EvidencePage> {
        Err(rsi_session_protocol::SessionError::NotFound(
            "fixture request evidence".into(),
        ))
    }
    async fn model_selection(
        &self,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionModelView> {
        Err(SessionError::NotFound("fixture model selection".into()))
    }
    async fn metrics(&self) -> rsi_session_protocol::Result<rsi_session_protocol::MetricsRead> {
        Err(rsi_session_protocol::SessionError::NotFound(
            "fixture metrics".into(),
        ))
    }
    async fn agent_subtree(
        &self,
    ) -> rsi_session_protocol::Result<rsi_agent_store_protocol::StoreAgentSubtreeSnapshot> {
        self.inspect().await.map(|snapshot| snapshot.tree)
    }
    async fn inspect(
        &self,
    ) -> rsi_session_protocol::Result<rsi_agent_store_protocol::StoreSessionInspection> {
        if self
            .inspection_capacity
            .fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
        {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Capacity));
        }
        self.inspection
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| SessionError::NotFound("fixture inspection".into()))
    }
    async fn hold_interaction(
        &self,
        _: rsi_session_protocol::HoldInteraction,
    ) -> rsi_session_protocol::Result<bool> {
        Ok(false)
    }
    async fn pending_questions(
        &self,
    ) -> rsi_session_protocol::Result<Vec<rsi_session_protocol::PendingQuestion>> {
        Ok(self
            .pending_question
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .map(|request| rsi_session_protocol::PendingQuestion {
                request,
                deadline_ms: None,
            })
            .collect())
    }
    async fn answer_question(
        &self,
        _: &str,
        answer: rsi_user_questions_protocol::QuestionAnswer,
    ) -> rsi_session_protocol::Result<bool> {
        self.answers.lock().unwrap().push(answer);
        Ok(false)
    }

    async fn header(
        &self,
    ) -> rsi_session_protocol::Result<Arc<rsi_agent_session_protocol::SessionHeader>> {
        use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionHeader};
        if let Some(header) = self.draft_header.lock().unwrap().as_ref() {
            return Ok(header.clone());
        }
        Ok(SessionHeader::new_local(
            SessionId::new("session-reconcile").unwrap(),
            1,
            std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap(),
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "test",
                "system",
                rsi_ai_protocol::ModelRef::new("test", "model").unwrap(),
                rsi_sandbox::SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap()
        .into())
    }

    async fn submit(
        &self,
        request: SubmitInput,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::MessageReceipt> {
        self.submitted_requests
            .lock()
            .unwrap()
            .push(request.clone());
        if !self.cancellation_race
            && self
                .submissions
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0
        {
            return Err(SessionError::MessageOutcomeUnknown {
                session: "session-reconcile".into(),
                message: request.message_id.to_string(),
            });
        }
        Ok(rsi_agent_turn_protocol::MessageReceipt {
            session_id: SessionId::new("session-reconcile").unwrap(),
            message_id: request.message_id,
            accepted_control_seq: 1,
            observed_fact_seq: 0,
            state: MessageState::Pending,
        })
    }

    async fn message_status(
        &self,
        message_id: &MessageId,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::MessageReceipt> {
        self.queries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(error) = &*self.status_error.lock().unwrap() {
            return Err(error.clone());
        }
        if message_id.as_str() == "a-first"
            && let Some(error) = &self.first_status_error
        {
            return Err(error.clone());
        }
        if !self.query_finds_message {
            return Err(SessionError::NotFound(message_id.to_string()));
        }
        Ok(rsi_agent_turn_protocol::MessageReceipt {
            session_id: SessionId::new("session-reconcile").unwrap(),
            message_id: message_id.clone(),
            accepted_control_seq: 1,
            observed_fact_seq: 0,
            state: MessageState::Pending,
        })
    }

    async fn generate_image(
        &self,
        _request: rsi_session_protocol::SubmitDirectImage,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::TurnReceipt> {
        unreachable!("not used")
    }

    async fn cancel(
        &self,
        target: CancelTarget,
        _reason: Option<rsi_agent_session_protocol::CancelReason>,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::CancelResult> {
        let accepted = matches!(target, CancelTarget::Turn(_));
        self.cancellations.lock().unwrap().push(target);
        Ok(rsi_agent_turn_protocol::CancelResult {
            accepted,
            already_terminal: false,
        })
    }

    async fn recorded_tool(
        &self,
        _: rsi_session_protocol::RecordedToolRead,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::RecordedToolResult> {
        unreachable!("unexpected historical Tool read")
    }
    async fn turn_outline(
        &self,
        _: std::num::NonZeroU64,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::TurnOutlineEntry> {
        unreachable!("this client reads original Session Facts")
    }
    async fn conversation_history_before(
        &self,
        _: Option<u64>,
        _: usize,
    ) -> rsi_session_protocol::Result<Arc<rsi_session_protocol::ConversationHistoryPage>> {
        panic!("terminal anchors require original Session Facts")
    }

    async fn history_before(
        &self,
        exclusive_before_seq: Option<u64>,
        limit: usize,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionHistoryPage> {
        self.wait_read().await;
        if let Some(error) = &self.history_error {
            return Err(error.clone());
        }
        if let Some(facts) = self.history_facts.lock().unwrap().as_ref() {
            self.history_requests
                .lock()
                .unwrap()
                .push(exclusive_before_seq);
            let end = exclusive_before_seq.map_or(facts.len(), |before| {
                facts.partition_point(|fact| fact.seq() < before)
            });
            let start = end.saturating_sub(limit);
            return Ok(rsi_session_protocol::SessionHistoryPage {
                durable_control_seq: 0,
                before_seq: exclusive_before_seq
                    .unwrap_or_else(|| facts.last().map_or(1, |fact| fact.seq() + 1)),
                durable_seq: facts
                    .last()
                    .map_or(0, rsi_agent_session_protocol::SessionFact::seq),
                has_more: start != 0,
                facts: facts[start..end].to_vec(),
            });
        }
        unreachable!("not used")
    }

    async fn observe(
        &self,
        cursor: ObservationCursor,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionObservationStream> {
        use rsi_agent_session_protocol::{ActivationId, AgentControlRecord, StepId};
        self.observations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self
            .observation_capacity
            .fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |left| left.checked_sub(1),
            )
            .is_ok()
        {
            return Err(self
                .capacity_error
                .clone()
                .unwrap_or(SessionError::Capacity));
        }
        if self.fail_observation {
            return Err(SessionError::Backend("persistent failure".into()));
        }
        let turn_id = TurnId::new("turn-reconcile").unwrap();
        let update = if cursor.fact_seq == 0 {
            SessionObservation::Control {
                fact_cursor: 0,
                record: rsi_agent_turn_protocol::ObservationRetention::default()
                    .retain_controls(vec![Arc::new(
                        AgentControlRecord::new(
                            2,
                            1,
                            AgentControlRecordBody::MessageClaimed {
                                message_id: MessageId::new("message-reconcile").unwrap(),
                                activation_id: ActivationId::new("activation-reconcile").unwrap(),
                                turn_id,
                                step_id: StepId::new("step-reconcile").unwrap(),
                                claimed_fact_seq: 1,
                            },
                        )
                        .unwrap(),
                    )])
                    .unwrap()
                    .pop()
                    .unwrap(),
                durable_control_seq: 2,
            }
        } else {
            SessionObservation::Fact {
                fact: rsi_agent_turn_protocol::ObservationRetention::default()
                    .retain_fact(Arc::new(
                        SessionFact::new(
                            2,
                            1,
                            SessionFactBody::TurnTerminal {
                                turn_id,
                                outcome: TurnOutcome::Completed,
                                result: None,
                            },
                        )
                        .unwrap(),
                    ))
                    .unwrap(),
                durable_fact_seq: 2,
            }
        };
        if cursor.fact_seq > 0
            && let Some(gate) = &self.observation_gate
        {
            let gate = gate.clone();
            return Ok(Box::pin(futures_util::stream::once(async move {
                let permit = gate.acquire().await.unwrap();
                tokio::time::sleep(Duration::from_millis(350)).await;
                drop(permit);
                Ok(update)
            })));
        }
        Ok(Box::pin(futures_util::stream::iter([Ok(update)])))
    }

    async fn pending_approvals(
        &self,
    ) -> rsi_session_protocol::Result<Vec<rsi_session_protocol::PendingApproval>> {
        use std::sync::atomic::Ordering;
        self.interaction_polls.fetch_add(1, Ordering::SeqCst);
        if self
            .interaction_capacity
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(self
                .capacity_error
                .clone()
                .unwrap_or(SessionError::Capacity));
        }
        if self
            .interaction_failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(SessionError::Backend("injected interaction failure".into()));
        }
        if let Some(gate) = &self.observation_gate {
            let _permit = gate.acquire().await.unwrap();
        }
        Ok(self
            .approvals
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .map(|request| rsi_session_protocol::PendingApproval {
                request,
                deadline_ms: None,
            })
            .collect())
    }

    async fn answer_approval(
        &self,
        _owner: &SessionId,
        _approval_id: &str,
        _decision: rsi_approval_protocol::ApprovalDecision,
    ) -> rsi_session_protocol::Result<bool> {
        self.approval_answers
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self
            .approval_failure
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(SessionError::Api(
                rsi_api_protocol::ApiError::OutcomeUnknown,
            ));
        }
        self.approvals.lock().unwrap().clear();
        Ok(true)
    }
}

#[tokio::test]
async fn unknown_message_outcome_retries_the_same_identity_once() {
    let concrete = Arc::new(UnknownThenAcceptedHandle::default());
    let handle: Arc<dyn SessionHandle> = concrete.clone();
    let message_id = MessageId::new("message-reconcile").unwrap();
    let receipt = submit_with_reconciliation(
        handle.as_ref(),
        SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: message_id.clone(),
            content: vec![MessageInput::Text {
                text: "reconcile".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(receipt.message_id, message_id);
    assert_eq!(
        concrete
            .submissions
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
}

fn parse_headless(arguments: &[&str]) -> Result<Command> {
    Command::parse(arguments.iter().map(OsString::from))
}

#[test]
fn enforces_input_model_and_session_exclusivity() {
    assert!(parse_headless(&[]).is_err());
    assert!(parse_headless(&["task", "--stdin"]).is_err());
    assert!(parse_headless(&["task", "--deployment", "one"]).is_err());
    assert!(
        parse_headless(&[
            "task",
            "--resume",
            "session-one",
            "--session-id",
            "session-two"
        ])
        .is_err()
    );
    assert!(
        parse_headless(&["task", "--deployment", "contains space", "--model", "model"]).is_err()
    );
    assert!(parse_headless(&["task", "--output", "text", "--output", "jsonl"]).is_err());
}

#[test]
fn parses_one_valid_agent_preset_only_for_a_fresh_session() {
    let command = parse_headless(&["task", "--agent-preset", "coding-agent"]).unwrap();
    assert_eq!(
        command.agent_preset.as_ref().map(AgentPresetId::as_str),
        Some("coding-agent")
    );
    let options = command.options("task".into()).unwrap();
    assert!(matches!(
        options.session,
        SessionSelection::Fresh {
            agent_preset_id: Some(ref id),
            ..
        } if id.as_str() == "coding-agent"
    ));
    assert!(
        parse_headless(&[
            "task",
            "--agent-preset",
            "coding-agent",
            "--agent-preset",
            "review-agent"
        ])
        .is_err()
    );
    assert!(parse_headless(&["task", "--agent-preset", "Upper"]).is_err());
    assert!(
        parse_headless(&[
            "task",
            "--resume",
            "session-one",
            "--agent-preset",
            "coding-agent"
        ])
        .is_err()
    );
}

#[test]
fn parses_repeat_images_and_message_identity() {
    let command = parse_headless(&[
        "task",
        "--message-id",
        "message-explicit",
        "-i",
        "first.png",
        "--image",
        "second.png",
    ])
    .unwrap();
    assert_eq!(
        command.message_id.as_ref().map(MessageId::as_str),
        Some("message-explicit")
    );
    assert_eq!(
        command.images,
        [PathBuf::from("first.png"), PathBuf::from("second.png")]
    );
    assert!(matches!(
        command.options("task".into()).unwrap().session,
        SessionSelection::Fresh { .. }
    ));
    assert!(parse_headless(&["task", "--resume", "session-one", "--trust-workspace"]).is_err());
    assert!(parse_headless(&["task", "--trust-workspace", "--trust-workspace"]).is_err());
    assert!(
        parse_headless(&[
            "task",
            "--message-id",
            "message-one",
            "--message-id",
            "message-two"
        ])
        .is_err()
    );
}

#[test]
fn removed_workspace_flag_is_unknown_but_literal_input_is_preserved() {
    let parsed = SessionCommand::parse(vec![OsString::from("--trust-workspace")]);
    assert!(
        matches!(parsed, Err(RsiError::Boot(message)) if message.contains("unknown Session application argument"))
    );
    assert!(parse_headless(&["--trust-workspace"]).is_err());
    assert_eq!(
        parse_headless(&["--", "--trust-workspace"])
            .unwrap()
            .positional
            .as_deref(),
        Some("--trust-workspace")
    );
    for help in [HEADLESS_HELP, CLI_HELP, TUI_HELP] {
        assert!(!help.contains("--trust-workspace"));
    }
}

#[tokio::test]
async fn image_count_is_rejected_before_any_path_is_opened() {
    let paths =
        vec![PathBuf::from("intentionally-missing.image"); MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS];
    assert!(matches!(
        load_cli_images(paths, &ApplicationWork::default()).await,
        Err(RsiError::Boot(message))
            if message.contains("at most 63 images")
    ));
}

#[test]
fn image_files_are_read_in_order_and_rejected_by_metadata_before_oversized_allocation() {
    let temporary = tempfile::tempdir().unwrap();
    let first = temporary.path().join("first.image");
    let second = temporary.path().join("second.image");
    std::fs::write(&first, [1_u8, 2, 3]).unwrap();
    std::fs::write(&second, [4_u8, 5]).unwrap();
    let images = read_cli_images(vec![first, second]).unwrap();
    assert!(matches!(
        images.as_slice(),
        [first, second] if first.as_ref() == [1, 2, 3] && second.as_ref() == [4, 5]
    ));

    let empty = temporary.path().join("empty.image");
    std::fs::write(&empty, []).unwrap();
    assert!(read_cli_images(vec![empty]).is_err());

    let oversized = temporary.path().join("oversized.image");
    let file = std::fs::File::create(&oversized).unwrap();
    file.set_len(u64::try_from(crate::MAXIMUM_CLI_IMAGE_BYTES).unwrap() + 1)
        .unwrap();
    assert!(read_cli_images(vec![oversized]).is_err());
}

#[cfg(unix)]
#[test]
fn image_fifo_is_rejected_without_waiting_for_a_writer() {
    let temporary = tempfile::tempdir().unwrap();
    let fifo = temporary.path().join("image.fifo");
    assert!(
        std::process::Command::new("/usr/bin/mkfifo")
            .env_clear()
            .args(["-m", "600"])
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );

    let started = std::time::Instant::now();
    assert!(matches!(
        read_cli_images(vec![fifo]),
        Err(RsiError::Boot(message)) if message.contains("not a regular file")
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn leading_slash_is_plain_task_and_dash_task_uses_separator() {
    let command = parse_headless(&["/status"]).unwrap();
    assert_eq!(command.positional.as_deref(), Some("/status"));
    let command = parse_headless(&["--", "--literal"]).unwrap();
    assert_eq!(command.positional.as_deref(), Some("--literal"));
}

#[test]
fn session_input_is_bounded_before_a_complete_line_is_allocated() {
    for capacity in [7, 8 * 1024] {
        let mut reader = std::io::BufReader::with_capacity(
            capacity,
            std::io::Cursor::new(format!("{}\nok\n", "x".repeat(MAXIMUM_TURN_TEXT_BYTES + 1))),
        );
        assert!(matches!(
            read_bounded_stdin_line(&mut reader),
            SessionInput::TooLarge
        ));
        assert!(matches!(
            read_bounded_stdin_line(&mut reader),
            SessionInput::Line(line) if line == "ok"
        ));
    }
}

#[tokio::test]
async fn session_input_reader_backpressures_after_one_complete_line() {
    let mut input = spawn_session_input_reader(std::io::Cursor::new("one\ntwo\nthree\n"));
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while input.len() != SESSION_INPUT_CHANNEL_CAPACITY {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reader did not fill its bounded handoff");
    assert_eq!(input.len(), 1);
    assert!(matches!(input.recv().await, Some(SessionInput::Line(line)) if line == "one"));
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while input.len() != SESSION_INPUT_CHANNEL_CAPACITY {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reader did not resume after consumer progress");
    assert_eq!(input.len(), 1);
}

#[tokio::test]
async fn interrupt_that_loses_message_claim_race_still_cancels_the_claimed_turn() {
    let concrete = Arc::new(UnknownThenAcceptedHandle {
        cancellation_race: true,
        ..Default::default()
    });
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let (render, _rendered) = tokio::sync::mpsc::channel(32);
    let (completion, mut completed) = tokio::sync::mpsc::channel(1);
    drive_application_turn(
        concrete.clone(),
        SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: MessageId::new("message-reconcile").unwrap(),
            content: vec![MessageInput::Text {
                text: "cancel".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        },
        cancellation,
        CancellationToken::new(),
        render,
        completion,
        ApplicationWork::default(),
    )
    .await;
    assert!(completed.recv().await.is_some());
    assert_eq!(
        *concrete.cancellations.lock().unwrap(),
        [
            CancelTarget::Message(MessageId::new("message-reconcile").unwrap()),
            CancelTarget::Turn(TurnId::new("turn-reconcile").unwrap()),
        ]
    );
}

#[tokio::test]
async fn unknown_message_outcome_queries_before_resending_input() {
    let concrete = Arc::new(UnknownThenAcceptedHandle {
        query_finds_message: true,
        ..Default::default()
    });
    let handle: Arc<dyn SessionHandle> = concrete.clone();
    let receipt = submit_with_reconciliation(
        handle.as_ref(),
        SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: MessageId::new("message-reconcile").unwrap(),
            content: vec![MessageInput::Text {
                text: "query accepted input".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(receipt.message_id.as_str(), "message-reconcile");
    assert_eq!(
        concrete
            .submissions
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        concrete.queries.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn interaction_refresh_cannot_deadlock_a_suspended_observation_read() {
    let concrete = Arc::new(UnknownThenAcceptedHandle {
        query_finds_message: false,
        observation_gate: Some(Arc::new(tokio::sync::Semaphore::new(1))),
        ..UnknownThenAcceptedHandle::default()
    });
    let (render, mut rendered) = tokio::sync::mpsc::channel(32);
    let rendering = tokio::spawn(async move { while rendered.recv().await.is_some() {} });
    let (completion, mut completed) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(drive_application_turn(
        concrete,
        SubmitInput {
            origin: rsi_session_protocol::SubmissionOrigin::User,
            attribution: None,
            reasoning_effort: None,
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            message_id: MessageId::new("message-reconcile").unwrap(),
            content: vec![MessageInput::Text {
                text: "observe".into(),
            }]
            .try_into()
            .unwrap(),
            model: None,
            sandbox: None,
        },
        CancellationToken::new(),
        CancellationToken::new(),
        render,
        completion,
        ApplicationWork::default(),
    ));
    let result = tokio::time::timeout(Duration::from_secs(2), completed.recv())
        .await
        .expect("stream must keep polling while interaction refresh awaits its read permit")
        .unwrap();
    assert_eq!(result.result.unwrap(), TurnOutcome::Completed);
    task.await.unwrap();
    rendering.await.unwrap();
}

#[tokio::test]
async fn cancelled_turn_still_delivers_terminal_envelopes_through_backpressure() {
    use crate::{CliEvent, CliRenderMessage, send_cli_event};
    let session_id = SessionId::new("terminal-render").unwrap();
    let turn_id = TurnId::new("terminal-turn").unwrap();
    let fact = Arc::new(
        rsi_agent_session_protocol::SessionFact::new(
            1,
            1,
            rsi_agent_session_protocol::SessionFactBody::TurnTerminal {
                turn_id: turn_id.clone(),
                outcome: TurnOutcome::Cancelled,
                result: None,
            },
        )
        .unwrap(),
    );
    for event in [
        CliEvent::Fact {
            session_id: session_id.clone(),
            fact: rsi_agent_turn_protocol::ObservationRetention::default()
                .retain_fact(fact)
                .unwrap(),
            durable_seq: 1,
        },
        CliEvent::Outcome {
            session_id,
            turn_id,
            outcome: TurnOutcome::Cancelled,
            durable_seq: 1,
        },
    ] {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        sender.send(CliRenderMessage::FinishLine).await.unwrap();
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let task = tokio::spawn(async move {
            send_cli_event(&sender, &CancellationToken::new(), &cancelled, event).await
        });
        tokio::task::yield_now().await;
        assert!(
            !task.is_finished(),
            "terminal event was dropped on cancellation"
        );
        receiver.recv().await.unwrap();
        assert!(matches!(
            receiver.recv().await,
            Some(CliRenderMessage::Event(_))
        ));
        task.await.unwrap().unwrap();
    }
}

#[async_trait::async_trait]
impl rsi_spill::SpillReader for UnknownThenAcceptedHandle {
    async fn read(
        &self,
        _: &rsi_spill::SpillLocator,
        _: u64,
        _: usize,
    ) -> rsi_spill::Result<rsi_spill::SpillPage> {
        self.wait_read().await;
        unreachable!("submission fixture does not finish Process output")
    }
}

#[async_trait::async_trait]
impl rsi_ai_protocol::LanguageModels for UnknownThenAcceptedHandle {
    async fn describe_model(
        &self,
        _: &rsi_ai_protocol::ModelRef,
    ) -> std::result::Result<rsi_ai_protocol::LanguageModelDescription, rsi_ai_protocol::ModelsError>
    {
        Err(rsi_ai_protocol::ModelsError::Invalid(
            "test catalog has no model profile".into(),
        ))
    }

    async fn list_models(
        &self,
        _: Option<&ModelRef>,
        _: usize,
    ) -> Result<rsi_ai_protocol::LanguageModelPage, rsi_ai_protocol::ModelsError> {
        unreachable!("submission fixture does not read the model catalog")
    }
}

#[derive(Debug)]
pub(crate) struct UnusedWorkspace;
#[async_trait::async_trait]
impl rsi_workspace_protocol::WorkspaceRegistry for UnusedWorkspace {
    async fn find(
        &self,
        _: &rsi_workspace_protocol::WorkspaceKey,
    ) -> rsi_workspace_protocol::Result<Option<rsi_workspace_protocol::WorkspaceRecord>> {
        panic!("coordinate lookup is not used by this fixture")
    }

    async fn display_order(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!("display ordering is not used by this fixture")
    }
    async fn insert_before(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!("display ordering is not used by this fixture")
    }

    async fn check_folders(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
        unreachable!("folder checks are not used by this fixture")
    }
    async fn update(
        &self,
        _id: &rsi_workspace_protocol::WorkspaceId,
        _name: Option<rsi_workspace_protocol::WorkspaceName>,
        _: Option<Vec<String>>,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
        unreachable!("updates are not used by this fixture")
    }
    async fn order_seed(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        unreachable!("workspace order membership is not used by this fixture")
    }
    async fn get(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
        unreachable!("not used")
    }
    async fn list(
        &self,
        _: Option<rsi_workspace_protocol::WorkspaceCursor>,
        _: usize,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspacePage> {
        unreachable!("not used")
    }
    async fn register_at(
        &self,
        _location: &rsi_workspace_protocol::ExecutionLocation,
        _: &std::path::Path,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
        unreachable!("not used")
    }
    async fn status(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceStatus> {
        unreachable!("not used")
    }
    async fn delete_registration(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
    ) -> rsi_workspace_protocol::Result<bool> {
        unreachable!("not used")
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct HeadlessDomain(Arc<UnknownThenAcceptedHandle>);
#[cfg(unix)]
#[async_trait::async_trait]
impl SessionService for HeadlessDomain {
    async fn read_summary(
        &self,
        _: &rsi_agent_session_protocol::SessionId,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
        panic!("unexpected durable Header read")
    }
    async fn create(
        &self,
        _: CreateSession,
    ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        Ok(self.0.clone())
    }
    async fn attach(&self, _: &SessionId) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
        Ok(self.0.clone())
    }
    async fn list_recent(
        &self,
        _: Option<&rsi_session_protocol::RecentSessionCursor>,
        _: usize,
    ) -> rsi_session_protocol::Result<rsi_session_protocol::RecentSessionPage> {
        unreachable!()
    }
}
#[cfg(unix)]
#[async_trait::async_trait]
impl rsi_media_protocol::Media for HeadlessDomain {
    async fn import_image_with_options(
        &self,
        _: bytes::Bytes,
        _: rsi_media_protocol::ImageImportOptions,
    ) -> rsi_media_protocol::Result<rsi_media_protocol::MediaRef> {
        unreachable!()
    }
    async fn read(
        &self,
        _: &rsi_media_protocol::MediaRef,
    ) -> rsi_media_protocol::Result<rsi_media_protocol::StoredMedia> {
        unreachable!()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn headless_sigint_bounds_stalled_terminal_observation() {
    const CHILD: &str = "RSI_TEST_HEADLESS_STALLED_OBSERVATION";
    if std::env::var_os(CHILD).is_none() {
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::headless_sigint_bounds_stalled_terminal_observation",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .await
            .unwrap();
        assert!(status.success());
        return;
    }
    let concrete = Arc::new(UnknownThenAcceptedHandle {
        query_finds_message: true,
        observation_gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..Default::default()
    });
    let domain = Arc::new(HeadlessDomain(concrete.clone()));
    let work = ApplicationWork::default();
    let running = tokio::spawn(run_headless_application(
        domain.clone(),
        Arc::new(UnusedWorkspace),
        domain,
        None,
        parse_headless(&[
            "task",
            "--resume",
            "session-reconcile",
            "--message-id",
            "message-reconcile",
        ])
        .unwrap(),
        work.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        while concrete
            .observations
            .load(std::sync::atomic::Ordering::SeqCst)
            < 2
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // The signal listener is armed before the observed message driver starts.
    rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::INT).unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .expect("SIGINT grace must bound local terminal observation")
        .unwrap();
    assert_eq!(exit, 130);
    assert!(
        concrete
            .cancellations
            .lock()
            .unwrap()
            .iter()
            .any(|t| matches!(t, CancelTarget::Turn(_)))
    );
    work.tasks.close();
    tokio::time::timeout(Duration::from_secs(1), work.tasks.wait())
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn line_sigint_interrupts_initial_service_queries_and_drains_presentation() {
    #[derive(Debug)]
    struct Stalled(CancellationToken);
    #[async_trait::async_trait]
    impl SessionService for Stalled {
        async fn read_summary(
            &self,
            _: &rsi_agent_session_protocol::SessionId,
        ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
            panic!("unexpected durable Header read")
        }
        async fn create(
            &self,
            _: CreateSession,
        ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
            unreachable!()
        }
        async fn attach(
            &self,
            _: &SessionId,
        ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
            self.0.cancel();
            std::future::pending().await
        }
        async fn list_recent(
            &self,
            _: Option<&rsi_session_protocol::RecentSessionCursor>,
            _: usize,
        ) -> rsi_session_protocol::Result<rsi_session_protocol::RecentSessionPage> {
            self.0.cancel();
            std::future::pending().await
        }
    }
    const CHILD: &str = "RSI_TEST_LINE_STALLED_QUERY";
    if std::env::var_os(CHILD).is_none() {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::line_sigint_interrupts_initial_service_queries_and_drains_presentation",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(10), child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        return;
    }
    for arguments in [vec!["--list"], vec!["--history", "session-reconcile"]] {
        let handle = Arc::new(UnknownThenAcceptedHandle::default());
        let (renderer, _events) = tokio::sync::mpsc::channel(32);
        let (runtime, surfaces) = crate::surfaces::fixture(handle.clone(), &renderer, false).await;
        surfaces.close().await.unwrap();
        let work = ApplicationWork::default();
        let entered = CancellationToken::new();
        let running = tokio::spawn(crate::session_cli::run_session_application(
            Arc::new(Stalled(entered.clone())),
            handle,
            Arc::new(UnusedWorkspace),
            SessionCommand::parse(arguments.into_iter().map(OsString::from).collect()).unwrap(),
            work.clone(),
            runtime.root(),
        ));
        tokio::time::timeout(Duration::from_secs(2), entered.cancelled())
            .await
            .unwrap();
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::INT)
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), running)
                .await
                .unwrap()
                .unwrap(),
            130
        );
        work.tasks.close();
        tokio::time::timeout(Duration::from_secs(1), work.tasks.wait())
            .await
            .unwrap();
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn headless_observations_start_only_after_claimed_turn_is_admitted() {
    use rsi_client::MessageSink;
    let handle = Arc::new(UnknownThenAcceptedHandle::default());
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    sender.send(CliRenderMessage::FinishLine).await.unwrap();
    let sink = CliMessageSink {
        handle: handle.clone(),
        renderer: sender,
        cancellation: CancellationToken::new(),
        stopped: CancellationToken::new(),
        work: ApplicationWork::default(),
        observations: std::sync::Mutex::new(None),
    };
    let claimed = || rsi_client::MessageEvent::Claimed {
        session_id: SessionId::new("session").unwrap(),
        message_id: MessageId::new("message").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
        claimed_fact_seq: 1,
    };
    let mut delivery = Box::pin(sink.event(claimed()));
    assert!(futures_util::poll!(&mut delivery).is_pending());
    tokio::task::yield_now().await;
    assert_eq!(
        handle
            .interaction_polls
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "watcher acquired the live stream before Turn admission"
    );
    assert_eq!(
        handle
            .model_observations
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    receiver.recv().await.unwrap();
    delivery.await.unwrap();
    assert!(matches!(
        receiver.recv().await,
        Some(CliRenderMessage::Event(CliEvent::Turn { .. }))
    ));
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
            .await
            .unwrap(),
        Some(CliRenderMessage::Event(CliEvent::Interactions { .. }))
    ));
    tokio::task::yield_now().await;
    assert_eq!(
        handle
            .model_observations
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    sink.observations.lock().unwrap().take();
    sink.stopped.cancel();
    let polls = handle
        .interaction_polls
        .load(std::sync::atomic::Ordering::SeqCst);
    sink.event(claimed()).await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(
        handle
            .interaction_polls
            .load(std::sync::atomic::Ordering::SeqCst),
        polls
    );
    assert_eq!(
        handle
            .model_observations
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(sink.observations.lock().unwrap().is_none());
}

#[test]
fn maintenance_commands_are_bounded_and_exclusive_from_session_work() {
    let parse =
        |values: &[&str]| SessionCommand::parse(values.iter().map(OsString::from).collect());
    assert!(matches!(
        parse(&["--cas-gc-preview", "256"]).unwrap().maintenance,
        Some(MaintenanceCommand::CasPreview(256))
    ));
    assert!(parse(&["--cas-gc-preview", "0"]).is_err());
    assert!(parse(&["--cas-gc-preview", "257"]).is_err());
    assert!(parse(&["--purge-status", "operation", "--list"]).is_err());
    assert!(parse(&["--purge-status", "operation", "--cas-gc-preview", "1"]).is_err());
    assert!(parse(&["--purge-status", "operation", "hello"]).is_err());
    let request=serde_json::json!({"operation_id":"purge","targets":[{"session_id":"session","header_sha256":"a".repeat(64),"fact_seq":2,"control_seq":1}]}).to_string();
    assert!(matches!(
        parse(&["--purge-preview", &request]).unwrap().maintenance,
        Some(MaintenanceCommand::Preview(_))
    ));
    let gc=serde_json::json!({"operation_id":"gc","target":{"object":{"sha256":"b".repeat(64),"byte_len":8},"generation":1}}).to_string();
    assert!(matches!(
        parse(&["--cas-gc", &gc]).unwrap().maintenance,
        Some(MaintenanceCommand::CasCollect(_))
    ));
}

#[test]
fn jsonl_projection_announces_the_current_domain_contract_and_rebuild_status() {
    use rsi_agent_session_protocol::{ProjectionCursor, SessionProjectionSnapshot};
    let pool = rsi_session_protocol::ProjectionRetention::default();
    for rebuilding in [true, false] {
        let snapshot = SessionProjectionSnapshot::new(
            SessionId::new("jsonl-rebuild").unwrap(),
            "a".repeat(64),
            "b".repeat(64),
            ProjectionCursor::Draft { revision: 0 },
            vec![],
        )
        .unwrap()
        .with_generation_rebuilding(rebuilding);
        let event = CliEvent::Projections {
            snapshot: pool.reserve_capture().unwrap().retain(snapshot).unwrap(),
        };
        let value: Value = serde_json::from_str(&event.json_line().unwrap()).unwrap();
        assert_eq!(value["version"], 7);
        assert_eq!(value["type"], "projections");
        assert_eq!(value["data"]["generation_rebuilding"], rebuilding);
        assert_eq!(value["data"]["cursor"]["revision"], 0);
    }
    assert_eq!(pool.retained_bytes(), 0);
}

#[test]
fn headless_auto_and_never_select_the_session_before_turn_limits() {
    let command = parse_headless(&[
        "task",
        "--permission-mode",
        "auto",
        "--approval-policy",
        "never",
        "--sandbox",
        "read-only",
    ])
    .unwrap();
    let options = command.options("task".into()).unwrap();
    assert_eq!(
        options.permission,
        Some(
            serde_json::json!({"preset":"auto","sandbox":"danger-full-access","approval":"never"})
        )
    );
    assert_eq!(options.sandbox, Some(SandboxMode::ReadOnly));
    let resumed = parse_headless(&["task", "--resume", "existing", "--approval-policy", "ask"])
        .unwrap()
        .options("task".into())
        .unwrap();
    assert_eq!(
        resumed.permission,
        Some(serde_json::json!({"approval":"ask"}))
    );
    assert!(parse_headless(&["task", "--approval-policy", "always"]).is_err());
    assert!(parse_headless(&["task", "--permission-mode", "wrong"]).is_err());
    assert!(
        parse_headless(&[
            "task",
            "--permission-mode",
            "auto",
            "--permission-mode",
            "read-only"
        ])
        .is_err()
    );
}
