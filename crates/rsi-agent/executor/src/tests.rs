use super::*;
use rsi_agent_session_protocol::{
    AgentPath, AgentPresetId, ForkOrigin, ForkTurnSelection, FrozenAgentSettings, InputClaimRef,
    MAXIMUM_AGENT_DIAGNOSTIC_BYTES, PreparedInput, SessionHeader, SessionId, StepId,
    StepInputDecision, TurnId,
};
use rsi_agent_turn_protocol::{ContextCheckpoint, ExecutorLease, ForkFactPage};
use rsi_media_protocol::MediaId;
use rsi_sandbox::SandboxMode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

#[test]
fn model_attempt_refusals_keep_the_prefix_and_distinguish_stream_from_capacity() {
    use rsi_ai_protocol::{ContentDelta, ContentStart, ErrorPhase};
    for (delta, capacity, kind, phase) in [
        (
            ContentDelta::Reasoning("wrong block".into()),
            false,
            ErrorKind::Protocol,
            ErrorPhase::Stream,
        ),
        (
            ContentDelta::Text("\x01".repeat(6 * 1024 * 1024)),
            true,
            ErrorKind::OutputValidation,
            ErrorPhase::Assemble,
        ),
    ] {
        let mut builder = rsi_agent_session_protocol::ModelAttemptBuilder::new();
        let start = LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        };
        assert!(!driver::record_event(&mut builder, 0, Ok(start.clone())).unwrap());
        assert!(builder.terminal().is_none());
        let event = LanguageEvent::ContentDelta { index: 0, delta };
        assert_eq!(
            driver::record_event(&mut builder, 13, Ok(event)).unwrap(),
            capacity
        );
        assert_eq!(builder.assembled_bytes(), 0);
        let log = builder.finish(true).unwrap();
        let LanguageEvent::Failed { error, .. } = log.terminal() else {
            panic!("missing failure")
        };
        assert_eq!(error.kind(), kind);
        assert_eq!(error.phase(), phase);
        assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
        assert_eq!(
            error.provider_code(),
            capacity.then_some("model_output.capacity")
        );
        let accepted = log
            .events()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(accepted, [(0, start), (13, log.terminal().clone())]);
    }
}

#[tokio::test]
async fn parked_tool_lane_releases_admission_and_reacquires_before_resume() {
    let admission = Arc::new(Semaphore::new(1));
    let permit = Arc::clone(&admission).acquire_owned().await.unwrap();
    let parking = Arc::new(ExecutorLaneParking {
        admission: Arc::clone(&admission),
        permit: Mutex::new(Some(permit)),
        stop: CancellationToken::new(),
        closed: CancellationToken::new(),
    });

    parking.park().await.unwrap();
    let replacement = Arc::clone(&admission).acquire_owned().await.unwrap();
    let resuming = tokio::spawn({
        let parking = Arc::clone(&parking);
        async move { parking.resume(CancellationToken::new()).await }
    });
    tokio::task::yield_now().await;
    assert!(!resuming.is_finished());
    drop(replacement);
    resuming.await.unwrap().unwrap();
    assert_eq!(admission.available_permits(), 0);
    parking.park().await.unwrap();
    assert_eq!(admission.available_permits(), 1);
}

#[tokio::test]
async fn parked_tool_lane_cancellation_bounds_reacquisition() {
    let admission = Arc::new(Semaphore::new(1));
    let permit = Arc::clone(&admission).acquire_owned().await.unwrap();
    let parking = Arc::new(ExecutorLaneParking {
        admission: Arc::clone(&admission),
        permit: Mutex::new(Some(permit)),
        stop: CancellationToken::new(),
        closed: CancellationToken::new(),
    });
    parking.park().await.unwrap();
    let replacement = Arc::clone(&admission).acquire_owned().await.unwrap();
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    assert_eq!(
        parking.resume(cancellation).await.unwrap_err(),
        ToolError::Cancelled
    );
    drop(replacement);
}

#[tokio::test]
async fn settled_lane_reclaims_admission_from_a_retained_tool_extension() {
    let admission = Arc::new(Semaphore::new(1));
    let permit = Arc::clone(&admission).acquire_owned().await.unwrap();
    let parking = Arc::new(ExecutorLaneParking {
        admission: Arc::clone(&admission),
        permit: Mutex::new(Some(permit)),
        stop: CancellationToken::new(),
        closed: CancellationToken::new(),
    });
    let retained_extension = ToolLaneParkingAuthority::new(parking.clone());

    parking.close();

    assert_eq!(admission.available_permits(), 1);
    assert_eq!(
        retained_extension.park().await.unwrap_err(),
        ToolError::ShuttingDown
    );
}

#[test]
fn prepared_executor_charge_includes_inline_and_dynamic_config_state() {
    let config = ExecutorConfig {
        observe_execution: false,
        optional_tool_evidence_bytes: default_optional_tool_evidence_bytes(),
        executor_id: "executor".into(),
        maximum_active_turns: 1,
        maximum_parallel_tool_calls: default_maximum_parallel_tool_calls(),
        max_context_messages: default_context_messages(),
        max_context_bytes: default_context_bytes(),
        durability_wait_ms: default_durability_wait_ms(),
        finalization_wait_ms: default_finalization_wait_ms(),
        retained_tool_wait_ms: default_retained_tool_wait_ms(),
        checkpoint_min_facts: default_checkpoint_min_facts(),
        checkpoint_min_bytes: default_checkpoint_min_bytes(),
    };

    assert_eq!(
        executor_config_retained_bytes(&config).unwrap(),
        std::mem::size_of::<ExecutorConfig>() + config.executor_id.len()
    );
}

#[test]
fn executor_checkpoint_thresholds_are_validated_at_their_config_owner() {
    let defaults: ExecutorConfig = serde_json::from_value(serde_json::json!({
        "executor_id": "executor",
    }))
    .unwrap();
    assert_eq!(defaults.checkpoint_min_facts, DEFAULT_CHECKPOINT_MIN_FACTS);
    assert_eq!(defaults.checkpoint_min_bytes, DEFAULT_CHECKPOINT_MIN_BYTES);
    defaults.validate().unwrap();

    for invalid in [
        serde_json::json!({
            "executor_id": "executor",
            "checkpoint_min_facts": 0,
        }),
        serde_json::json!({
            "executor_id": "executor",
            "checkpoint_min_bytes": 0,
        }),
    ] {
        let config: ExecutorConfig = serde_json::from_value(invalid).unwrap();
        assert!(matches!(config.validate(), Err(ExecutorError::Invalid(_))));
    }
}

#[test]
fn executor_concurrency_is_validated_at_its_config_owner() {
    for maximum_active_turns in [1, MAXIMUM_EXECUTOR_ACTIVE_TURNS] {
        let config: ExecutorConfig = serde_json::from_value(serde_json::json!({
            "executor_id": "executor",
            "maximum_active_turns": maximum_active_turns,
        }))
        .unwrap();
        config.validate().unwrap();
    }
    for maximum_active_turns in [0, MAXIMUM_EXECUTOR_ACTIVE_TURNS + 1] {
        let config: ExecutorConfig = serde_json::from_value(serde_json::json!({
            "executor_id": "executor",
            "maximum_active_turns": maximum_active_turns,
        }))
        .unwrap();
        assert!(matches!(config.validate(), Err(ExecutorError::Invalid(_))));
    }
}

#[test]
fn context_failure_diagnostic_is_utf8_safe_and_protocol_bounded() {
    let outcome = failure_outcome(
        "context.invalid",
        "界".repeat(MAXIMUM_AGENT_DIAGNOSTIC_BYTES),
    );
    outcome.validate().unwrap();
    let TurnOutcome::Failed { message, .. } = outcome else {
        panic!("context failure must preserve its typed terminal class");
    };
    assert!(message.len() <= MAXIMUM_AGENT_DIAGNOSTIC_BYTES);
    assert!(std::str::from_utf8(message.as_bytes()).is_ok());
}

#[test]
fn tool_admission_failures_keep_their_stable_terminal_codes() {
    for (error, expected_code, expected_message) in [
        (
            ToolError::Capacity,
            "tool.capacity",
            "Tool capacity is exhausted",
        ),
        (
            ToolError::ShuttingDown,
            "tool.shutting_down",
            "Tool provider is shutting down",
        ),
    ] {
        let DriveFailure::Turn(TurnOutcome::Failed { code, message }) = tool_failure(&error) else {
            panic!("tool admission failure changed terminal class")
        };
        assert_eq!(code, expected_code);
        assert_eq!(message, expected_message);
    }
}

#[test]
fn finalization_priority_matrix_preserves_partial_media_and_ignores_blockers_for_failures() {
    let media = MediaRef::new(MediaId::new("a".repeat(64)).unwrap(), "image/png", 1, 1, 1).unwrap();
    assert_eq!(
        apply_finalization_failure(
            TurnOutcome::PartialFailed {
                media: vec![media.clone()],
                code: "image.failure".into(),
                message: "image failed".into(),
            },
            "jobs.cleanup",
            "cleanup failed",
            true,
        ),
        TurnOutcome::PartialFailed {
            media: vec![media],
            code: "jobs.cleanup".into(),
            message: "cleanup failed".into(),
        }
    );
    assert_eq!(
        apply_finalization_failure(
            TurnOutcome::Cancelled,
            "jobs.unreported",
            "output was not collected",
            false,
        ),
        TurnOutcome::Cancelled
    );
    assert!(matches!(
        apply_finalization_failure(
            TurnOutcome::MaxTokens,
            "jobs.cleanup",
            "cleanup failed",
            true,
        ),
        TurnOutcome::Failed { code, .. } if code == "jobs.cleanup"
    ));
}

#[tokio::test]
async fn completed_drive_wins_when_host_stop_is_also_ready() {
    let stop = CancellationToken::new();
    stop.cancel();

    let drive = select_drive_or_stop(
        &stop,
        std::future::ready(Err(DriveFailure::Turn(TurnOutcome::Completed))),
    )
    .await;

    assert!(matches!(
        drive,
        Err(DriveFailure::Turn(TurnOutcome::Completed))
    ));
}

#[tokio::test(start_paused = true)]
async fn host_stop_waits_for_controlled_settlement_but_bounds_a_stuck_driver() {
    let stop = CancellationToken::new();
    let released = CancellationToken::new();
    let started = tokio::time::Instant::now();
    let mut drive = Box::pin(select_drive_or_stop(&stop, async {
        let _capture = released.clone().drop_guard();
        std::future::pending::<()>().await;
        Ok(())
    }));
    assert!(futures_util::poll!(drive.as_mut()).is_pending());
    stop.cancel();
    assert!(futures_util::poll!(drive.as_mut()).is_pending());
    assert!(!released.is_cancelled());
    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(matches!(drive.await, Err(DriveFailure::Stopped)));
    assert!(released.is_cancelled());
    assert_eq!(
        tokio::time::Instant::now() - started,
        Duration::from_secs(4)
    );
}

#[tokio::test(start_paused = true)]
async fn host_stop_preserves_a_driver_settlement_during_the_grace_period() {
    let stop = CancellationToken::new();
    stop.cancel();
    let result = select_drive_or_stop(&stop, async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        Err(DriveFailure::Turn(TurnOutcome::Cancelled))
    })
    .await;
    assert!(matches!(
        result,
        Err(DriveFailure::Turn(TurnOutcome::Cancelled))
    ));
}

#[derive(Debug, Default)]
struct FullBeforePublish {
    publish_error: Option<(usize, TurnError)>,
    facts: Vec<Arc<SessionFact>>,
    required_flush_seq: u64,
    durable_seq: AtomicU64,
    publish_calls: AtomicUsize,
    flushes: Mutex<Vec<u64>>,
    shutdown_on_publish: bool,
    capture_tokens: Option<Arc<Mutex<Vec<CancellationToken>>>>,
}

#[derive(Debug)]
struct CheckpointFixture {
    facts: Vec<Arc<SessionFact>>,
    fork_facts: Vec<Arc<SessionFact>>,
    writes: Mutex<Vec<ContextCheckpoint>>,
    fault: u8,
}

#[async_trait]
impl TurnExecution for CheckpointFixture {
    async fn park_human_wait(
        &self,
        _claim: &TurnClaim,
        _executor: rsi_tools_protocol::ToolLaneParkingAuthority,
    ) -> rsi_agent_turn_protocol::Result<Box<dyn rsi_agent_turn_protocol::HumanWait>> {
        unreachable!("this fixture never waits for a human")
    }
    fn open_model_attempt(
        &self,
        _claim: &TurnClaim,
        _effect_id: EffectId,
        _purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> rsi_agent_turn_protocol::Result<Box<dyn rsi_agent_turn_protocol::ModelAttemptLease>> {
        unreachable!("fixture does not dispatch Language")
    }
    fn register(&self, _executor_id: String) -> rsi_agent_turn_protocol::Result<ExecutorLease> {
        unreachable!("checkpoint writer test does not register")
    }

    async fn claim(
        &self,
        _executor_id: &str,
        _cancellation: CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<Option<TurnClaim>> {
        unreachable!("checkpoint writer test does not claim")
    }

    fn composition(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<AgentCompositionPin> {
        unreachable!("checkpoint writer test does not resolve composition")
    }

    async fn open_fork_history(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>> {
        unreachable!("this fixture never reconstructs live fork history")
    }

    async fn claim_pending_step_messages(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<usize> {
        unreachable!("checkpoint writer does not enter messages")
    }

    async fn close_current_step(
        &self,
        _claim: &TurnClaim,
        _outcome: &TurnOutcome,
    ) -> rsi_agent_turn_protocol::Result<()> {
        unreachable!("checkpoint writer does not close Steps")
    }

    async fn finish_turn(
        &self,
        _claim: &TurnClaim,
        _outcome: &TurnOutcome,
    ) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::TurnEnding> {
        unreachable!("checkpoint writer does not settle activations")
    }

    async fn read_facts(
        &self,
        _claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::ClaimFactPage> {
        // A Store may return one item even when the requested count is larger.
        let facts = self
            .facts
            .iter()
            .filter(|fact| fact.seq() > after_seq)
            .take(limit.min(1))
            .cloned()
            .collect::<Vec<_>>();
        Ok(rsi_agent_turn_protocol::ClaimFactPage {
            through_seq: facts.last().map_or(after_seq, |fact| fact.seq()),
            facts,
        })
    }

    async fn checkpoint_target<'a>(
        &'a self,
        claim: &'a TurnClaim,
        after_seq: u64,
        minimum: rsi_agent_turn_protocol::CheckpointMinimum,
    ) -> rsi_agent_turn_protocol::Result<Option<rsi_agent_turn_protocol::CheckpointTarget<'a>>>
    {
        match self.fault {
            1 => return Err(TurnError::Capacity),
            2 => return Err(TurnError::Store("secret error content".into())),
            3 => return Ok(None),
            4 => std::future::pending::<()>().await,
            5 => return Err(TurnError::Cancelled),
            _ => {}
        }
        let suffix = &self.facts[self.facts.partition_point(|fact| fact.seq() <= after_seq)..];
        if suffix.is_empty()
            || ((suffix.len() as u64) < minimum.facts
                && suffix.iter().map(|fact| fact.encoded_len()).sum::<usize>() < minimum.bytes)
        {
            return Ok(None);
        }
        Ok(Some(test_claim_issuer().checkpoint_target(
            claim.session_id(),
            self.facts.last().unwrap().seq(),
        )))
    }

    async fn read_checkpoint_facts(
        &self,
        target: &rsi_agent_turn_protocol::CheckpointTarget<'_>,
        after_seq: u64,
    ) -> rsi_agent_turn_protocol::Result<Option<Vec<Arc<SessionFact>>>> {
        test_claim_issuer().checkpoint_session(target)?;
        if self.fault == 8 && after_seq != 0 {
            return Ok(None);
        }
        assert_ne!(self.fault, 9, "unexpected maintenance Fact read");
        let count = if self.fault == 8 {
            1
        } else {
            rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ
        };
        let suffix = &self.facts[self.facts.partition_point(|fact| fact.seq() <= after_seq)..];
        Ok(Some(suffix.iter().take(count).cloned().collect()))
    }

    async fn open_checkpoint_fork_history(
        &self,
        claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<Option<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>>>
    {
        Ok(Some(Arc::new(CheckpointForkReader {
            sources: vec![claim.header().clone()],
            facts: self.fork_facts.clone(),
        })))
    }

    async fn read_context_checkpoint(
        &self,
        _session: &SessionId,
        _reservation: rsi_api_protocol::ByteAdmission,
    ) -> rsi_agent_turn_protocol::Result<Option<ContextCheckpoint>> {
        Ok(self.writes.lock().unwrap().last().cloned())
    }

    async fn write_context_checkpoint(
        &self,
        _claim: &TurnClaim,
        checkpoint: ContextCheckpoint,
    ) -> rsi_agent_turn_protocol::Result<bool> {
        if self.fault == 6 {
            return Ok(false);
        }
        if self.fault == 7 {
            return Err(TurnError::Store("secret write error".into()));
        }
        self.writes.lock().unwrap().push(checkpoint);
        Ok(true)
    }

    async fn publish(
        &self,
        _claim: &TurnClaim,
        _bodies: Vec<SessionFactBody>,
    ) -> rsi_agent_turn_protocol::Result<PublishAttempt> {
        unreachable!("checkpoint writer test does not publish")
    }

    async fn flush(
        &self,
        _claim: &TurnClaim,
        _through_seq: u64,
    ) -> rsi_agent_turn_protocol::Result<u64> {
        unreachable!("checkpoint writer test does not flush")
    }

    fn cancellation(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<CancellationToken> {
        unreachable!("checkpoint writer test does not cancel")
    }

    fn release(&self, _claim: &TurnClaim) -> rsi_agent_turn_protocol::Result<()> {
        unreachable!("checkpoint writer test does not release")
    }
}

#[async_trait]
impl TurnExecution for FullBeforePublish {
    async fn request_step(
        &self,
        _: &TurnClaim,
        domain: Option<&str>,
        _: Vec<rsi_agent_session_protocol::SettledToolContext>,
        _: CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<(
        rsi_agent_session_protocol::StepId,
        Option<rsi_agent_session_protocol::DomainStateView>,
    )> {
        use rsi_agent_session_protocol::{
            DomainIdentity, DomainRevision, DomainSnapshot, DomainStateValue, DomainStateView,
            ModelSelection, StepId,
        };
        let selection = domain.map(|id| {
            assert_eq!(id, rsi_agent_model_selection::DOMAIN);
            let model = ModelSelection {
                model: ModelRef::new("fixture", "persisted").unwrap(),
                reasoning_effort: None,
            };
            DomainStateView {
                revision: DomainRevision::new(1),
                snapshot: DomainSnapshot::new(
                    DomainIdentity::new(id, 1).unwrap(),
                    DomainStateValue::new(serde_json::to_value(model).unwrap()).unwrap(),
                ),
            }
        });
        let step = if selection.is_some() {
            "selected"
        } else {
            "explicit"
        };
        Ok((StepId::new(step).unwrap(), selection))
    }
    async fn contribution_context(
        &self,
        _: &TurnClaim,
        _: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<rsi_agent_composition_protocol::ContributionContext> {
        self.capture_tokens
            .as_ref()
            .expect("pending capture fixture")
            .lock()
            .unwrap()
            .push(cancellation);
        std::future::pending().await
    }

    async fn park_human_wait(
        &self,
        _claim: &TurnClaim,
        _executor: rsi_tools_protocol::ToolLaneParkingAuthority,
    ) -> rsi_agent_turn_protocol::Result<Box<dyn rsi_agent_turn_protocol::HumanWait>> {
        unreachable!("this fixture never waits for a human")
    }
    fn open_model_attempt(
        &self,
        _claim: &TurnClaim,
        _effect_id: EffectId,
        _purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> rsi_agent_turn_protocol::Result<Box<dyn rsi_agent_turn_protocol::ModelAttemptLease>> {
        unreachable!("fixture does not dispatch Language")
    }
    fn register(&self, _executor_id: String) -> rsi_agent_turn_protocol::Result<ExecutorLease> {
        unreachable!("terminal publication test does not register")
    }

    async fn claim(
        &self,
        _executor_id: &str,
        _cancellation: CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<Option<TurnClaim>> {
        unreachable!("terminal publication test does not claim")
    }

    fn composition(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<AgentCompositionPin> {
        unreachable!("terminal publication test does not resolve composition")
    }

    async fn open_fork_history(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>> {
        unreachable!("this fixture never reconstructs live fork history")
    }

    async fn claim_pending_step_messages(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<usize> {
        unreachable!("terminal publication test does not enter messages")
    }

    async fn close_current_step(
        &self,
        _claim: &TurnClaim,
        _outcome: &TurnOutcome,
    ) -> rsi_agent_turn_protocol::Result<()> {
        Ok(())
    }

    async fn finish_turn(
        &self,
        claim: &TurnClaim,
        outcome: &TurnOutcome,
    ) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::TurnEnding> {
        if self.shutdown_on_publish {
            return Err(TurnError::ShuttingDown);
        }
        Ok(rsi_agent_turn_protocol::TurnEnding::Terminal(Arc::new(
            SessionFact::new(
                2,
                42,
                SessionFactBody::TurnTerminal {
                    turn_id: claim.turn_id().clone(),
                    outcome: outcome.clone(),
                    result: None,
                },
            )
            .unwrap(),
        )))
    }

    async fn read_facts(
        &self,
        _claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::ClaimFactPage> {
        let facts = self
            .facts
            .iter()
            .filter(|fact| fact.seq() > after_seq)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        Ok(rsi_agent_turn_protocol::ClaimFactPage {
            through_seq: facts.last().map_or(after_seq, |fact| fact.seq()),
            facts,
        })
    }

    async fn publish(
        &self,
        _claim: &TurnClaim,
        bodies: Vec<SessionFactBody>,
    ) -> rsi_agent_turn_protocol::Result<PublishAttempt> {
        if self.shutdown_on_publish {
            return Err(TurnError::ShuttingDown);
        }
        let call = self.publish_calls.fetch_add(1, Ordering::SeqCst);
        if let Some((failed_call, error)) = &self.publish_error
            && call == *failed_call
        {
            return Err(error.clone());
        }
        if call == 0 {
            return Ok(PublishAttempt::FlushRequired {
                unpublished: bodies,
            });
        }
        if self.durable_seq.load(Ordering::SeqCst) < self.required_flush_seq {
            return Ok(PublishAttempt::FlushRequired {
                unpublished: bodies,
            });
        }
        let next_seq = self
            .facts
            .last()
            .map_or(1, |fact| fact.seq().saturating_add(1));
        Ok(PublishAttempt::Published(
            test_claim_issuer().published(
                _claim,
                bodies
                    .into_iter()
                    .enumerate()
                    .map(|(index, body)| {
                        let seq = next_seq + u64::try_from(index).unwrap();
                        Arc::new(SessionFact::new(seq, seq, body).unwrap())
                    })
                    .collect(),
            )?,
        ))
    }

    async fn flush(
        &self,
        _claim: &TurnClaim,
        through_seq: u64,
    ) -> rsi_agent_turn_protocol::Result<u64> {
        self.flushes.lock().unwrap().push(through_seq);
        self.durable_seq.store(through_seq, Ordering::SeqCst);
        Ok(through_seq)
    }

    fn cancellation(
        &self,
        _claim: &TurnClaim,
    ) -> rsi_agent_turn_protocol::Result<CancellationToken> {
        unreachable!("terminal publication test does not cancel")
    }

    fn release(&self, _claim: &TurnClaim) -> rsi_agent_turn_protocol::Result<()> {
        unreachable!("terminal publication test does not release")
    }
}

pub(super) fn claim() -> (TurnClaim, SessionFact) {
    claim_turn("turn-terminal-retry")
}

fn claim_turn(id: &str) -> (TurnClaim, SessionFact) {
    let session_id = SessionId::new("session-terminal-retry").unwrap();
    let turn_id = TurnId::new(id).unwrap();
    let header = SessionHeader::new_local(
        session_id.clone(),
        1,
        "/tmp",
        AgentPresetId::new("test-agent").unwrap(),
        FrozenAgentSettings::new(
            "test",
            "system",
            ModelRef::new("test", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap();
    let accepted = SessionFact::new(
        1,
        1,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn_id.clone(),
            text: "task".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap();
    (
        test_claim_issuer().issue(
            "executor".into(),
            1,
            session_id,
            turn_id,
            Arc::new(header),
            1,
            1,
            1,
        ),
        accepted,
    )
}

fn test_claim_issuer() -> &'static rsi_agent_turn_protocol::TurnClaimIssuer {
    static ISSUER: std::sync::OnceLock<rsi_agent_turn_protocol::TurnClaimIssuer> =
        std::sync::OnceLock::new();
    ISSUER.get_or_init(rsi_agent_turn_protocol::TurnClaimIssuer::new)
}

fn completed_turn_facts(turn_id: TurnId, text: &str) -> Vec<Arc<SessionFact>> {
    vec![
        Arc::new(
            SessionFact::new(
                1,
                1,
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id: turn_id.clone(),
                    text: text.into(),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap(),
        ),
        Arc::new(entered_input_fact(turn_id.clone(), 2, 1)),
        Arc::new(
            SessionFact::new(
                3,
                3,
                SessionFactBody::TurnTerminal {
                    turn_id,
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        ),
    ]
}

fn entered_input_fact(turn_id: TurnId, seq: u64, claimed_seq: u64) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::StepInputsPrepared {
            turn_id,
            step_id: StepId::new("fixture-input").unwrap(),
            decision: StepInputDecision::enter(vec![PreparedInput::Claimed {
                claim: InputClaimRef::new(claimed_seq, 0).unwrap(),
            }])
            .unwrap(),
        },
    )
    .unwrap()
}

fn fork_checkpoint_claim(parent_session_id: SessionId) -> TurnClaim {
    let session_id = SessionId::new("session-checkpoint-child").unwrap();
    let turn_id = TurnId::new("turn-checkpoint-child").unwrap();
    let header = SessionHeader::new_local(
        session_id.clone(),
        1,
        "/tmp",
        AgentPresetId::new("test-agent").unwrap(),
        FrozenAgentSettings::new(
            "test",
            "system",
            ModelRef::new("test", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap()
    .with_fork_origin(ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: parent_session_id.clone(),
            parent_header_fingerprint: "a".repeat(64),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("turn-checkpoint-spawn").unwrap(),
            },
            resolved_after_seq: 0,
            resolved_fact_seq: 3,
            resolved_control_seq: 1,
            requested_turns: ForkTurnSelection::All,
            effective_turns: 1,
        }
        .into(),
        root_session_id: parent_session_id,
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "checkpoint-child".into(),
    })
    .unwrap();
    rsi_agent_turn_protocol::TurnClaimIssuer::new().issue(
        "executor".into(),
        1,
        session_id,
        turn_id,
        Arc::new(header),
        1,
        1,
        3,
    )
}

#[tokio::test]
async fn terminal_publication_delegates_durable_ending_to_kernel() {
    let (claim, accepted) = claim();
    let turns = FullBeforePublish {
        facts: vec![Arc::new(accepted)],
        required_flush_seq: 1,
        ..Default::default()
    };
    let config = ExecutorConfig {
        observe_execution: false,
        optional_tool_evidence_bytes: default_optional_tool_evidence_bytes(),
        executor_id: "executor".into(),
        maximum_active_turns: 1,
        maximum_parallel_tool_calls: default_maximum_parallel_tool_calls(),
        max_context_messages: default_context_messages(),
        max_context_bytes: default_context_bytes(),
        durability_wait_ms: 1_000,
        finalization_wait_ms: 1_000,
        retained_tool_wait_ms: 1_000,
        checkpoint_min_facts: default_checkpoint_min_facts(),
        checkpoint_min_bytes: default_checkpoint_min_bytes(),
    };

    publish_terminal(&turns, &config, &claim, TurnOutcome::Completed)
        .await
        .unwrap();
    assert_eq!(turns.publish_calls.load(Ordering::SeqCst), 0);
    assert!(turns.flushes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn terminal_publication_treats_kernel_shutdown_as_driver_stop() {
    let (claim, accepted) = claim();
    let turns = FullBeforePublish {
        facts: vec![Arc::new(accepted)],
        required_flush_seq: 1,
        shutdown_on_publish: true,
        ..Default::default()
    };
    let config = ExecutorConfig {
        observe_execution: false,
        optional_tool_evidence_bytes: default_optional_tool_evidence_bytes(),
        executor_id: "executor".into(),
        maximum_active_turns: 1,
        maximum_parallel_tool_calls: default_maximum_parallel_tool_calls(),
        max_context_messages: default_context_messages(),
        max_context_bytes: default_context_bytes(),
        durability_wait_ms: 1_000,
        finalization_wait_ms: 1_000,
        retained_tool_wait_ms: 1_000,
        checkpoint_min_facts: default_checkpoint_min_facts(),
        checkpoint_min_bytes: default_checkpoint_min_bytes(),
    };

    assert!(matches!(
        publish_terminal(&turns, &config, &claim, TurnOutcome::Completed).await,
        Err(DriveFailure::Stopped)
    ));
}

#[tokio::test]
async fn nonterminal_publication_flushes_the_live_tail_when_the_fold_lags() {
    let (claim, accepted) = claim();
    let later = SessionFact::new(
        2,
        2,
        SessionFactBody::CancelRequested {
            turn_id: claim.turn_id().clone(),
            reason: Some("published outside the fold".into()),
        },
    )
    .unwrap();
    let turns = FullBeforePublish {
        facts: vec![Arc::new(accepted), Arc::new(later)],
        required_flush_seq: 2,
        ..Default::default()
    };
    let config = ExecutorConfig {
        observe_execution: false,
        optional_tool_evidence_bytes: default_optional_tool_evidence_bytes(),
        executor_id: "executor".into(),
        maximum_active_turns: 1,
        maximum_parallel_tool_calls: default_maximum_parallel_tool_calls(),
        max_context_messages: default_context_messages(),
        max_context_bytes: default_context_bytes(),
        durability_wait_ms: 1_000,
        finalization_wait_ms: 1_000,
        retained_tool_wait_ms: 1_000,
        checkpoint_min_facts: default_checkpoint_min_facts(),
        checkpoint_min_bytes: default_checkpoint_min_bytes(),
    };

    let facts = publish_nonterminal_with_capacity_retry(
        &turns,
        &config,
        &claim,
        vec![SessionFactBody::CancelRequested {
            turn_id: claim.turn_id().clone(),
            reason: Some("retry".into()),
        }],
    )
    .await
    .unwrap();

    assert_eq!(facts.facts().last().unwrap().seq(), 3);
    assert_eq!(turns.flushes.lock().unwrap().as_slice(), [2]);
}

#[tokio::test]
async fn capacity_retry_preserves_the_prepared_batch_and_stops_on_publication_error() {
    use rsi_agent_session_protocol::{EvidencePart, ModelPurpose, RequestEvidence};
    let config: ExecutorConfig =
        serde_json::from_value(serde_json::json!({"executor_id":"fixture"})).unwrap();
    let (claim, accepted) = claim();
    let effect_id = EffectId::new("same-prepared-effect").unwrap();
    let context = rsi_ai_testkit::language_context("fixture", "fixture", "model", None, None);
    let batch = vec![
        SessionFactBody::ModelIntent {
            turn_id: claim.turn_id().clone(),
            effect_id: effect_id.clone(),
            purpose: ModelPurpose::Conversation,
            price_quote: None,
            evidence: RequestEvidence::Available {
                configuration: EvidencePart::inline("{}".into()),
                system: EvidencePart::inline("system".into()),
                tools: EvidencePart::inline("[]".into()),
                manifest: vec![],
            },
            snapshot: context.snapshot().clone(),
        },
        SessionFactBody::ModelStarted {
            turn_id: claim.turn_id().clone(),
            effect_id,
        },
    ];
    for publish_error in [
        None,
        Some((0, TurnError::Flush("uncertain durable write".into()))),
        Some((
            0,
            TurnError::Invalid("plugin checkpoint prefix changed".into()),
        )),
        Some((1, TurnError::Flush("uncertain write after flush".into()))),
    ] {
        let turns = FullBeforePublish {
            publish_error,
            facts: vec![Arc::new(accepted.clone())],
            required_flush_seq: 1,
            ..Default::default()
        };
        let result =
            publish_nonterminal_with_capacity_retry(&turns, &config, &claim, batch.clone()).await;
        let calls = if let Some((call, expected)) = turns.publish_error {
            assert_eq!(result.unwrap_err(), expected);
            call + 1
        } else {
            let published = result.unwrap();
            assert!(published.facts().iter().map(|fact| fact.body()).eq(&batch));
            2
        };
        assert_eq!(turns.publish_calls.load(Ordering::SeqCst), calls);
        assert_eq!(
            *turns.flushes.lock().unwrap(),
            if calls == 2 { vec![1] } else { vec![] }
        );
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn checkpoint_writer_drains_a_coalesced_request_after_close() {
    let (claim, accepted) = claim();
    let queued_turn = TurnId::new("turn-queued").unwrap();
    let fixture = Arc::new(CheckpointFixture {
        facts: vec![
            Arc::new(accepted),
            Arc::new(
                SessionFact::new(
                    2,
                    2,
                    SessionFactBody::TurnTerminal {
                        turn_id: claim.turn_id().clone(),
                        outcome: TurnOutcome::Completed,
                        result: None,
                    },
                )
                .unwrap(),
            ),
            Arc::new(
                SessionFact::new(
                    3,
                    3,
                    SessionFactBody::TurnAccepted {
                        reasoning_effort: None,
                        turn_id: queued_turn.clone(),
                        text: "queued task".into(),
                        model: None,
                        sandbox: SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
            ),
        ],
        fork_facts: vec![],
        writes: Mutex::new(Vec::new()),
        fault: 0,
    });
    let turns: Arc<dyn TurnExecution> = fixture.clone();
    let scheduler = Arc::new(CheckpointScheduler::new());
    let request = CheckpointRequest::new(
        claim.clone(),
        ContextLimits::default(),
        context_pin(),
        rsi_agent_context::ContextBudget::default(),
        1,
        1,
    );
    scheduler.schedule(request.clone(), None);
    scheduler.schedule(request.clone(), None);
    let checkpoint_task =
        tokio::spawn(run_checkpoint_writer(turns.clone(), Arc::clone(&scheduler)));
    scheduler.close();
    tokio::time::timeout(Duration::from_secs(1), checkpoint_task)
        .await
        .expect("checkpoint writer did not drain the admitted request")
        .unwrap();

    checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &request)
        .await
        .unwrap();
    assert_eq!(
        fixture.writes.lock().unwrap().len(),
        1,
        "unchanged checkpoint was rewritten"
    );
    fixture.writes.lock().unwrap()[0].header_fingerprint = "0".repeat(64);
    checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &request)
        .await
        .unwrap();
    let writes = fixture.writes.lock().unwrap();
    assert_eq!(
        writes.len(),
        2,
        "invalid checkpoint at the same position must be rebuilt"
    );
    let repaired = writes.last().unwrap();
    assert_eq!(repaired.through_seq, 3);
    let budget = rsi_agent_context::ContextBudget::new(1024 * 1024).unwrap();
    let mut restored = ModelContextState::open(
        context_pin().context_builder(),
        claim.header().clone(),
        ContextLimits::default(),
        budget.clone(),
    )
    .unwrap();
    let pressure = budget.reserve(budget.maximum() - budget.used()).unwrap();
    let mut mismatched = repaired.clone();
    mismatched.through_seq += 1;
    assert!(!mismatched.restore_into(&mut restored).unwrap());
    assert!(matches!(
        repaired.restore_into(&mut restored),
        Err(rsi_agent_context::ContextError::Capacity)
    ));
    assert_eq!(restored.through_seq(), 0);
    drop(pressure);
    assert!(repaired.restore_into(&mut restored).unwrap());
    assert_eq!(restored.through_seq(), 3);
    let has_queued_input = |state: &mut ModelContextState| {
        serde_json::to_string(
            &state
                .build(
                    rsi_ai_protocol::LanguageRequestOptions::default(),
                    &rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
                    &context_test_profile(),
                )
                .unwrap()
                .messages(),
        )
        .unwrap()
        .contains("queued task")
    };
    assert!(
        !has_queued_input(&mut restored),
        "checkpoint restoration must not enter pending input before preparation"
    );
    restored
        .ingest(ContextPage::Canonical(&[Arc::new(entered_input_fact(
            queued_turn,
            4,
            3,
        ))]))
        .unwrap();
    assert!(has_queued_input(&mut restored));
}

#[tokio::test]
async fn first_fork_checkpoint_includes_the_terminal_parent_prefix() {
    let parent_session_id = SessionId::new("session-checkpoint-parent").unwrap();
    let parent_facts = completed_turn_facts(
        TurnId::new("turn-checkpoint-parent").unwrap(),
        "inherited task",
    );
    let claim = fork_checkpoint_claim(parent_session_id);
    let child_facts =
        completed_turn_facts(TurnId::new("turn-checkpoint-child").unwrap(), "child task");
    let fixture = Arc::new(CheckpointFixture {
        facts: child_facts,
        fork_facts: parent_facts,
        writes: Mutex::new(Vec::new()),
        fault: 0,
    });
    let turns: Arc<dyn TurnExecution> = fixture.clone();
    let scheduler = Arc::new(CheckpointScheduler::new());
    scheduler.schedule(
        CheckpointRequest::new(
            claim.clone(),
            ContextLimits::default(),
            context_pin(),
            rsi_agent_context::ContextBudget::default(),
            1,
            1,
        ),
        None,
    );
    let checkpoint_task = tokio::spawn(run_checkpoint_writer(turns, Arc::clone(&scheduler)));
    scheduler.close();
    tokio::time::timeout(Duration::from_secs(1), checkpoint_task)
        .await
        .expect("fork checkpoint writer did not settle")
        .unwrap();

    let writes = fixture.writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    let checkpoint = &writes[0];
    let mut restored = ModelContextState::open(
        context_pin().context_builder(),
        claim.header().clone(),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    restored.restore(&checkpoint.bytes).unwrap();
    let messages = serde_json::to_string(
        &restored
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
                &context_test_profile(),
            )
            .unwrap()
            .messages(),
    )
    .unwrap();
    assert!(messages.contains("inherited task"));
    assert!(messages.contains("child task"));
    assert_eq!(checkpoint.through_seq, 3);
}

fn completed_model_with_tool_call() -> (TurnClaim, Vec<Arc<SessionFact>>) {
    let (claim, accepted) = claim();
    let effect_id = EffectId::new("effect-model-complete").unwrap();
    let facts = vec![
        accepted,
        SessionFact::new(
            2,
            2,
            SessionFactBody::ModelIntent {
                evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                    reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                },
                price_quote: None,
                purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                turn_id: claim.turn_id().clone(),
                effect_id: effect_id.clone(),
                snapshot: PreparedCallSnapshot {
                    language_settings: None,
                    call_id: "call-1".into(),
                    deployment_id: "test".into(),
                    provider_family: "test".into(),
                    capability: rsi_ai_protocol::AiCapability::Language,
                    model: "model".into(),
                    protocol: "test".into(),
                    transport: "memory".into(),
                    endpoint_fingerprint: "endpoint".into(),
                    config_generation: 1,
                    credential_source: None,
                    retry_policy: rsi_ai_protocol::RetryPolicy::default(),
                },
            },
        )
        .unwrap(),
        SessionFact::new(
            3,
            3,
            SessionFactBody::ModelStarted {
                turn_id: claim.turn_id().clone(),
                effect_id: effect_id.clone(),
            },
        )
        .unwrap(),
        SessionFact::new(
            4,
            4,
            SessionFactBody::ModelAttemptSettled {
                turn_id: claim.turn_id().clone(),
                effect_id: effect_id.clone(),
                purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    [
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: rsi_ai_protocol::ContentStart::ToolCall {
                                id: "call".into(),
                                name: "read".into(),
                                kind: rsi_ai_protocol::ToolCallKind::Function,
                            },
                        },
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: rsi_ai_protocol::ContentDelta::ToolArguments("{}".into()),
                        },
                        LanguageEvent::ContentFinished { index: 0 },
                        LanguageEvent::Finished {
                            reason: FinishReason::ToolCalls,
                            replay: None,
                        },
                    ]
                    .into_iter()
                    .map(|event| (0, event)),
                    true,
                )
                .unwrap(),
            },
        )
        .unwrap(),
    ];
    (claim, facts.into_iter().map(Arc::new).collect())
}

#[test]
fn scan_turn_retains_max_tokens_as_a_settled_attempt_without_successor() {
    let (claim, mut facts) = completed_model_with_tool_call();
    let last = facts.pop().unwrap();
    let mut body = last.body().clone();
    if let SessionFactBody::ModelAttemptSettled { attempt: log, .. } = &mut body {
        let mut events = log
            .events()
            .collect::<rsi_agent_session_protocol::Result<Vec<_>>>()
            .unwrap();
        events.last_mut().unwrap().1 = LanguageEvent::Finished {
            reason: FinishReason::MaxTokens,
            replay: None,
        };
        *log = rsi_agent_session_protocol::ModelAttemptLog::from_events(events, true).unwrap();
    }
    facts.push(Arc::new(
        SessionFact::new(last.seq(), last.timestamp_ms(), body).unwrap(),
    ));
    let mut state = ScannedTurn::default();
    scan_turn(&claim, &mut state, &facts).unwrap();
    assert!(state.completed_model_without_successor);
    assert!(state.effects.is_empty());
}

#[test]
fn completed_model_without_a_successor_is_not_classified_as_fresh_work() {
    let (claim, facts) = completed_model_with_tool_call();
    let mut state = ScannedTurn::default();
    scan_turn(&claim, &mut state, &facts).unwrap();
    assert!(state.completed_model_without_successor);
    assert!(state.effects.is_empty());

    let source = EffectId::new("effect-model-complete").unwrap();
    let supersession = |source| {
        Arc::new(
            SessionFact::new(
                8,
                8,
                SessionFactBody::ToolCallsSuperseded {
                    turn_id: claim.turn_id().clone(),
                    source_model_effect_id: source,
                },
            )
            .unwrap(),
        )
    };
    assert!(
        scan_turn(
            &claim,
            &mut state,
            &[supersession(EffectId::new("wrong-source").unwrap())]
        )
        .is_err()
    );
    assert!(state.completed_model_without_successor);
    scan_turn(&claim, &mut state, &[supersession(source)]).unwrap();
    assert!(!state.completed_model_without_successor);
    assert!(state.effects.is_empty());
}

#[test]
fn finalization_deadline_is_bounded_during_factory_preparation() {
    let factory = ExecutorFactory::default();
    for wait in [0, MAXIMUM_FINALIZATION_WAIT_MS + 1] {
        let error = factory
            .prepare(&serde_json::json!({
                "executor_id": "executor",
                "finalization_wait_ms": wait
            }))
            .expect_err("unbounded finalization deadline");
        assert!(error.to_string().contains("finalization_wait_ms"));
    }
}

#[test]
fn retained_tool_deadline_is_bounded_during_factory_preparation() {
    let factory = ExecutorFactory::default();
    for wait in [0, MAXIMUM_RETAINED_TOOL_WAIT_MS + 1] {
        let error = factory
            .prepare(&serde_json::json!({
                "executor_id": "executor",
                "retained_tool_wait_ms": wait
            }))
            .expect_err("unbounded retained Tool deadline");
        assert!(error.to_string().contains("retained_tool_wait_ms"));
    }
}

#[derive(Debug)]
struct FixtureTools(Vec<rsi_tools_protocol::ToolDefinition>);

#[async_trait]
impl rsi_tools_protocol::ToolRuntime for FixtureTools {
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        self.0.iter().for_each(visitor);
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.definition(name)
            .map(|definition| definition.scheduling())
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        self.definition(name)
            .map(|definition| definition.program_role())
    }
    fn definition(&self, name: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        self.0.iter().find(|tool| tool.name() == name).cloned()
    }

    fn prepare(
        &self,
        invocation: rsi_tools_protocol::ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
        Err(rsi_tools_protocol::ToolError::Unknown(
            invocation.into_call().name,
        ))
    }

    fn query(
        &self,
        _identity: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        Ok(RetainedToolResult::Absent)
    }

    async fn wait(
        &self,
        _identity: &ToolResultIdentity,
        _cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        Ok(RetainedToolResult::Absent)
    }

    fn commit(&self, _identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        Err(rsi_tools_protocol::ToolError::InvalidInput("absent".into()))
    }
}

pub(super) fn context_pin() -> AgentCompositionPin {
    context_pin_with_tools(Vec::new())
}

pub(super) fn context_pin_with_tools(
    tools: Vec<rsi_tools_protocol::ToolDefinition>,
) -> AgentCompositionPin {
    AgentCompositionPin::new(
        rsi_agent_session_protocol::AgentPresetId::new("test-agent").unwrap(),
        "a".repeat(64),
        Arc::new(FixtureTools(tools)),
        Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
        rsi_agent_composition_protocol::DomainCatalog::default(),
        rsi_agent_composition_protocol::ContributionCatalog::default(),
        Arc::new(()),
    )
    .unwrap()
}

#[test]
fn a_rejected_tool_origin_cannot_construct_external_execution_authority() {
    let (claim, accepted) = claim();
    let turns = FullBeforePublish {
        facts: vec![Arc::new(accepted)],
        ..Default::default()
    };
    let effect = EffectId::new("unauthenticated-tool").unwrap();
    assert!(turns.tool_caller(&claim, (&effect, 1)).is_err());
    assert!(
        crate::execution_support::tool_start_extensions(&turns, &claim, (&effect, 1), 32 * 1024)
            .is_err()
    );
    assert_eq!(turns.publish_calls.load(Ordering::SeqCst), 0);
}

pub(super) fn pending_context(
    tokens: Arc<Mutex<Vec<CancellationToken>>>,
) -> Arc<dyn TurnExecution> {
    Arc::new(FullBeforePublish {
        capture_tokens: Some(tokens),
        ..Default::default()
    })
}

#[test]
fn supersession_requires_outstanding_completed_conversation_calls() {
    for mode in ["stop", "empty", "consumed", "duplicate"] {
        let (claim, mut facts) = completed_model_with_tool_call();
        if mode == "empty" || mode == "stop" {
            let last = facts.pop().unwrap();
            let mut body = last.body().clone();
            if let SessionFactBody::ModelAttemptSettled { attempt: log, .. } = &mut body {
                let events = if mode == "empty" {
                    vec![LanguageEvent::Finished {
                        reason: FinishReason::MaxTokens,
                        replay: None,
                    }]
                } else {
                    vec![
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: rsi_ai_protocol::ContentStart::Text,
                        },
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: rsi_ai_protocol::ContentDelta::Text("text".into()),
                        },
                        LanguageEvent::ContentFinished { index: 0 },
                        LanguageEvent::Finished {
                            reason: FinishReason::Stop,
                            replay: None,
                        },
                    ]
                };
                *log = rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    events.into_iter().map(|event| (0, event)),
                    true,
                )
                .unwrap();
            }
            facts.push(Arc::new(
                SessionFact::new(last.seq(), last.timestamp_ms(), body).unwrap(),
            ));
        }
        let mut state = ScannedTurn::default();
        scan_turn(&claim, &mut state, &facts).unwrap();
        let source = EffectId::new("effect-model-complete").unwrap();
        if mode == "consumed" {
            let intent = SessionFact::new(
                8,
                8,
                SessionFactBody::ToolIntent {
                    turn_id: claim.turn_id().clone(),
                    effect_id: EffectId::new("tool").unwrap(),
                    origin: rsi_agent_session_protocol::ToolOrigin::Model {
                        effect_id: source.clone(),
                    },
                    program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                    identity: ToolResultIdentity::new(
                        "owner",
                        "invocation",
                        "call",
                        "a".repeat(64),
                    )
                    .unwrap(),
                    name: "read".into(),
                    arguments: serde_json::json!({}).try_into().unwrap(),
                    approval: None,
                    parallel_safe: false,
                },
            )
            .unwrap();
            scan_turn(&claim, &mut state, &[Arc::new(intent)]).unwrap();
        }
        let marker = Arc::new(
            SessionFact::new(
                9,
                9,
                SessionFactBody::ToolCallsSuperseded {
                    turn_id: claim.turn_id().clone(),
                    source_model_effect_id: source,
                },
            )
            .unwrap(),
        );
        if mode == "duplicate" {
            scan_turn(&claim, &mut state, std::slice::from_ref(&marker)).unwrap();
        }
        assert!(scan_turn(&claim, &mut state, &[marker]).is_err(), "{mode}");
    }
}

pub(crate) fn context_test_profile() -> rsi_ai_protocol::LanguageProfile {
    rsi_ai_protocol::LanguageProfile::new(
        128_000,
        4_096,
        32_768,
        rsi_ai_protocol::ToolDialect::Responses,
        true,
        rsi_ai_protocol::ImageToolResultCapability::Yes(
            rsi_ai_protocol::ImageToolResultMode::FunctionOutput,
        ),
        vec![],
    )
    .unwrap()
}

#[test]
fn uncertain_tool_and_cleanup_failure_preserve_interruption() {
    let DriveFailure::Turn(outcome @ TurnOutcome::Interrupted { .. }) =
        tool_failure(&ToolError::OutcomeUnknown)
    else {
        panic!("uncertain Tool must interrupt");
    };
    assert_eq!(
        apply_finalization_failure(outcome.clone(), "cleanup.failed", "cleanup failed", true),
        outcome
    );
}

#[test]
fn language_regeneration_has_five_retries_and_bounded_truthful_dispatch_policy() {
    use rsi_ai_protocol::{
        AiCapability, AiError, DispatchStatus, ErrorKind, ErrorPhase, RetryPolicy,
    };
    let (_, facts) = completed_model_with_tool_call();
    let mut snapshot = facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ModelIntent { snapshot, .. } => Some(snapshot.clone()),
            _ => None,
        })
        .unwrap();
    snapshot.retry_policy = RetryPolicy::new(
        5,
        vec![
            ErrorKind::RateLimited,
            ErrorKind::Server,
            ErrorKind::Timeout,
            ErrorKind::Transport,
            ErrorKind::EmptyResponse,
        ],
        500,
        10_000,
        100,
    )
    .unwrap()
    .with_language_regeneration();
    let failure = AiError::new(
        ErrorKind::Server,
        ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        "fixture",
    )
    .unwrap();
    assert_eq!(
        [0, 50, 100].map(|sample| snapshot.retry_policy.delay_ms(&failure, 0, sample)),
        [450, 500, 550]
    );
    for dispatch in [
        DispatchStatus::NotStarted,
        DispatchStatus::NotDispatched,
        DispatchStatus::Dispatched,
        DispatchStatus::Unknown,
    ] {
        for kind in [
            ErrorKind::RateLimited,
            ErrorKind::Server,
            ErrorKind::Timeout,
            ErrorKind::Transport,
            ErrorKind::EmptyResponse,
        ] {
            let error = AiError::new(kind, ErrorPhase::Stream, dispatch, "fixture").unwrap();
            for attempt in 0..5 {
                assert!(snapshot.retry_policy.should_retry(
                    snapshot.capability,
                    &error,
                    attempt,
                    &[]
                ));
                assert!(snapshot.retry_policy.delay_ms(&error, attempt, u32::MAX) <= 10_000);
            }
            assert!(
                !snapshot
                    .retry_policy
                    .should_retry(snapshot.capability, &error, 5, &[])
            );
            let exact = error.clone().with_retry_after_ms(10_000);
            assert!(
                snapshot
                    .retry_policy
                    .should_retry(snapshot.capability, &exact, 0, &[])
            );
            assert_eq!(snapshot.retry_policy.delay_ms(&exact, 0, 0), 10_000);
            assert!(!snapshot.retry_policy.should_retry(
                snapshot.capability,
                &error.clone().with_retry_after_ms(10_001),
                0,
                &[]
            ));
            if matches!(
                dispatch,
                DispatchStatus::Dispatched | DispatchStatus::Unknown
            ) {
                let mut image = snapshot.clone();
                image.capability = AiCapability::Image;
                assert!(
                    !image
                        .retry_policy
                        .should_retry(image.capability, &error, 0, &[])
                );
                let mut generic = snapshot.clone();
                generic.retry_policy = RetryPolicy::default();
                assert!(
                    !generic
                        .retry_policy
                        .should_retry(generic.capability, &error, 0, &[])
                );
            }
        }
    }
}

#[test]
fn exact_provider_codes_cannot_bypass_retry_limits_or_dispatch() {
    use rsi_ai_protocol::{
        AiCapability, AiError, DispatchStatus, ErrorKind, ErrorPhase, RetryPolicy,
    };
    let (_, facts) = completed_model_with_tool_call();
    let mut snapshot = facts
        .iter()
        .find_map(|fact| match fact.body() {
            SessionFactBody::ModelIntent { snapshot, .. } => Some(snapshot.clone()),
            _ => None,
        })
        .unwrap();
    let failure = AiError::new(
        ErrorKind::InvalidRequest,
        ErrorPhase::Stream,
        DispatchStatus::Dispatched,
        "gateway_busy",
    )
    .unwrap();
    let codes = ["gateway_busy".to_owned()];
    let provider_error = failure.clone().with_provider_code("gateway_busy").unwrap();
    snapshot.retry_policy = RetryPolicy::new(1, vec![], 10, 100, 0).unwrap();
    assert!(
        !snapshot
            .retry_policy
            .should_retry(snapshot.capability, &provider_error, 0, &codes)
    );
    snapshot.retry_policy = snapshot.retry_policy.with_language_regeneration();
    assert!(
        snapshot
            .retry_policy
            .should_retry(snapshot.capability, &provider_error, 0, &codes)
    );
    assert!(
        !snapshot
            .retry_policy
            .should_retry(snapshot.capability, &failure, 0, &codes)
    );
    assert!(!snapshot.retry_policy.should_retry(
        snapshot.capability,
        &provider_error,
        0,
        &["Gateway_Busy".to_owned()]
    ));
    assert!(
        !snapshot
            .retry_policy
            .should_retry(snapshot.capability, &provider_error, 1, &codes)
    );
    assert!(!snapshot.retry_policy.should_retry(
        snapshot.capability,
        &provider_error.clone().with_retry_after_ms(101),
        0,
        &codes
    ));
    assert!(!snapshot.retry_policy.should_retry(
        snapshot.capability,
        &provider_error.clone().with_kind(ErrorKind::Cancelled),
        0,
        &codes
    ));
    snapshot.capability = AiCapability::Image;
    assert!(
        !snapshot
            .retry_policy
            .should_retry(snapshot.capability, &provider_error, 0, &codes)
    );
}

fn short_page_capture(snapshot: &PreparedCallSnapshot) -> evidence::Capture {
    let request = rsi_ai_protocol::LanguageRequest::new(vec![
        rsi_ai_protocol::Message::system_text("system").unwrap(),
        rsi_ai_protocol::Message::user_text("large input").unwrap(),
    ])
    .unwrap();
    evidence::Capture::new(&request, &context_test_profile(), snapshot).unwrap()
}

fn short_page_history(recovered: bool) -> (TurnClaim, CheckpointFixture) {
    use rsi_agent_session_protocol::{AgentMessageContent, InputMessageSource, MessageId, StepId};
    let (original, accepted) = claim();
    let turn_id = original.turn_id().clone();
    let step_id = StepId::new("short-page-step").unwrap();
    let mut facts = vec![
        Arc::new(accepted),
        Arc::new(
            SessionFact::new(
                2,
                2,
                SessionFactBody::StepStarted {
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                },
            )
            .unwrap(),
        ),
        Arc::new(
            SessionFact::new(
                3,
                3,
                SessionFactBody::InputMessageClaimed {
                    turn_id,
                    step_id,
                    source: InputMessageSource::Human {
                        attribution: None,
                        message_id: MessageId::new("short-page-input").unwrap(),
                    },
                    content: vec![AgentMessageContent::Text {
                        text: "large input".into(),
                    }],
                },
            )
            .unwrap(),
        ),
    ];
    if recovered {
        let (_, completed) = completed_model_with_tool_call();
        let mut body = completed[1].body().clone();
        if let SessionFactBody::ModelIntent {
            snapshot, evidence, ..
        } = &mut body
        {
            *evidence = short_page_capture(snapshot).finish(None).unwrap();
        }
        facts.push(Arc::new(SessionFact::new(4, 4, body).unwrap()));
    }
    let claim = test_claim_issuer().issue(
        "executor".into(),
        1,
        original.session_id().clone(),
        original.turn_id().clone(),
        Arc::new(original.header().clone()),
        1,
        1,
        facts.last().unwrap().seq(),
    );
    (
        claim,
        CheckpointFixture {
            facts,
            fork_facts: vec![],
            writes: Mutex::new(vec![]),
            fault: 0,
        },
    )
}

#[tokio::test]
async fn short_fact_pages_do_not_hide_recovered_execution() {
    for recovered in [false, true] {
        let (claim, turns) = short_page_history(recovered);
        assert_eq!(
            Driver::observation_recovered(
                &turns,
                &claim,
                &CancellationToken::new(),
                tokio::time::Instant::now() + Duration::from_secs(1)
            )
            .await,
            recovered
        );
    }
    let (claim, mut turns) = short_page_history(false);
    turns.facts.clear();
    let initial = test_claim_issuer()
        .bind_execution(claim, None, None, true)
        .unwrap();
    assert!(
        !Driver::observation_recovered(
            &turns,
            &initial,
            &CancellationToken::new(),
            tokio::time::Instant::now() + Duration::from_secs(1)
        )
        .await
    );
    let (claim, mut turns) = short_page_history(true);
    turns.facts.truncate(2);
    assert!(
        Driver::observation_recovered(
            &turns,
            &claim,
            &CancellationToken::new(),
            tokio::time::Instant::now() + Duration::from_secs(1)
        )
        .await
    );
}

#[tokio::test]
async fn replayed_fact_metadata_deduplicates_without_retaining_bodies() {
    let (claim, turns) = short_page_history(true);
    let cache = Mutex::new(evidence::EvidenceCache::default());
    for fact in &turns.facts {
        cache.lock().unwrap().observe(claim.session_id(), fact);
    }
    let SessionFactBody::ModelIntent { snapshot, .. } = turns.facts.last().unwrap().body() else {
        panic!("model intent")
    };
    let deduplicated = short_page_capture(snapshot)
        .finish(Some((claim.session_id(), &cache)))
        .unwrap();
    assert!(deduplicated.parts().all(|(_, part)| matches!(
        part,
        rsi_agent_session_protocol::EvidencePart::Reference { seq: 4, .. }
    )));
}

#[tokio::test(start_paused = true)]
async fn checkpoint_writer_preserves_failure_phase_and_declines() {
    use crate::checkpoint::CheckpointFailure::{Cancelled, Capacity, Storage, Timeout};
    for (fault, result) in [
        (1, Err(("rebuild", Capacity))),
        (2, Err(("rebuild", Storage))),
        (3, Ok(())),
        (4, Err(("rebuild", Timeout))),
        (5, Err(("rebuild", Cancelled))),
        (6, Ok(())),
        (7, Err(("write", Storage))),
        (8, Ok(())), // The durable tail moved between pages.
    ] {
        let (claim, _) = claim();
        let fixture = Arc::new(CheckpointFixture {
            facts: completed_turn_facts(claim.turn_id().clone(), "checkpoint test"),
            fork_facts: vec![],
            writes: Mutex::new(vec![]),
            fault,
        });
        let turns: Arc<dyn TurnExecution> = fixture.clone();
        let request = CheckpointRequest::new(
            claim,
            ContextLimits::default(),
            context_pin(),
            rsi_agent_context::ContextBudget::default(),
            1,
            1,
        );
        assert_eq!(
            checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &request).await,
            result,
            "fault {fault}"
        );
        assert!(fixture.writes.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn checkpoint_writer_skips_an_unsettled_model_in_the_following_turn() {
    let (prior, _) = claim_turn("prior-turn");
    let (next, model_facts) = completed_model_with_tool_call();
    let request = CheckpointRequest::new(
        prior.clone(),
        ContextLimits::default(),
        context_pin(),
        rsi_agent_context::ContextBudget::default(),
        1,
        1,
    );
    let mut facts = completed_turn_facts(prior.turn_id().clone(), "prior task");
    facts.push(Arc::new(
        SessionFact::new(4, 4, model_facts[0].body().clone()).unwrap(),
    ));
    facts.push(Arc::new(entered_input_fact(next.turn_id().clone(), 5, 4)));
    for fact in &model_facts[1..] {
        let seq = fact.seq() + 4;
        facts.push(Arc::new(
            SessionFact::new(seq, seq, fact.body().clone()).unwrap(),
        ));
    }

    for (tail, expected_writes) in [(7, 0), (8, 1)] {
        let fixture = Arc::new(CheckpointFixture {
            facts: facts[..tail].to_vec(),
            fork_facts: vec![],
            writes: Mutex::new(vec![]),
            fault: 0,
        });
        let turns: Arc<dyn TurnExecution> = fixture.clone();
        checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &request)
            .await
            .unwrap();
        assert_eq!(fixture.writes.lock().unwrap().len(), expected_writes);
    }
}

#[tokio::test]
async fn checkpoint_writer_skips_short_histories_until_fact_or_byte_threshold_is_crossed() {
    let (claim, _) = claim_turn("threshold-turn");
    let facts = completed_turn_facts(claim.turn_id().clone(), "short task");
    let total_bytes: usize = facts.iter().map(|fact| fact.encoded_len()).sum();
    let fixture = Arc::new(CheckpointFixture {
        facts: facts.clone(),
        fork_facts: vec![],
        writes: Mutex::new(vec![]),
        fault: 0,
    });
    let turns: Arc<dyn TurnExecution> = fixture.clone();

    // Below both default thresholds (1,024 facts / 512 KiB): no `.ckpt.zst` write.
    let default_request = CheckpointRequest::new(
        claim.clone(),
        ContextLimits::default(),
        context_pin(),
        rsi_agent_context::ContextBudget::default(),
        DEFAULT_CHECKPOINT_MIN_FACTS,
        DEFAULT_CHECKPOINT_MIN_BYTES,
    );
    checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &default_request)
        .await
        .unwrap();
    assert!(
        fixture.writes.lock().unwrap().is_empty(),
        "short session below fact and byte thresholds must not emit a checkpoint"
    );

    // Crossing the fact threshold writes a checkpoint even when byte threshold is higher.
    let fact_threshold_request = CheckpointRequest::new(
        claim.clone(),
        ContextLimits::default(),
        context_pin(),
        rsi_agent_context::ContextBudget::default(),
        facts.len() as u64,
        total_bytes + 1,
    );
    checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &fact_threshold_request)
        .await
        .unwrap();
    assert_eq!(fixture.writes.lock().unwrap().len(), 1);

    // Clearing prior write: crossing the byte threshold writes even when fact threshold is higher.
    fixture.writes.lock().unwrap().clear();
    let byte_threshold_request = CheckpointRequest::new(
        claim,
        ContextLimits::default(),
        context_pin(),
        rsi_agent_context::ContextBudget::default(),
        facts.len() as u64 + 1,
        total_bytes,
    );
    checkpoint::save_checkpoint(&CheckpointScheduler::new(), &turns, &byte_threshold_request)
        .await
        .unwrap();
    assert_eq!(fixture.writes.lock().unwrap().len(), 1);
}

fn recovery_attempt(turn: usize) -> rsi_agent_session_protocol::ModelAttemptLog {
    let answer = format!(
        "Reviewed: Storage corpus turn {:03}. Summary of workspace checks and verified file state for step {turn}.",
        turn + 1
    );
    rsi_agent_session_protocol::ModelAttemptLog::from_events(
        [
            LanguageEvent::ContentStarted {
                index: 0,
                content: rsi_ai_protocol::ContentStart::Text,
            },
            LanguageEvent::ContentDelta {
                index: 0,
                delta: rsi_ai_protocol::ContentDelta::Text(answer),
            },
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        ]
        .into_iter()
        .map(|event| (0, event)),
        true,
    )
    .unwrap()
}

fn recovery_corpus(turns: usize) -> (SessionHeader, Vec<Arc<SessionFact>>, usize) {
    let (claim, _) = claim_turn("bench-turn-0");
    let header = claim.header().clone();
    let mut facts = Vec::with_capacity(turns * 6);
    let fact = |seq, body| Arc::new(SessionFact::new(seq, seq, body).unwrap());
    for turn in 0..turns {
        let turn_id = TurnId::new(format!("bench-turn-{turn}")).unwrap();
        let effect_id = EffectId::new(format!("bench-effect-{turn}")).unwrap();
        let first = u64::try_from(facts.len()).unwrap() + 1;
        facts.push(fact(
            first,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: turn_id.clone(),
                text: format!("Storage corpus turn {:03}", turn + 1),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        ));
        facts.push(Arc::new(entered_input_fact(
            turn_id.clone(),
            first + 1,
            first,
        )));
        facts.push(fact(
            first + 2,
            SessionFactBody::ModelIntent {
                evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                    reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                },
                price_quote: None,
                purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
                snapshot: PreparedCallSnapshot {
                    language_settings: None,
                    call_id: format!("call-{turn}"),
                    deployment_id: "test".into(),
                    provider_family: "test".into(),
                    capability: rsi_ai_protocol::AiCapability::Language,
                    model: "model".into(),
                    protocol: "test".into(),
                    transport: "memory".into(),
                    endpoint_fingerprint: "endpoint".into(),
                    config_generation: 1,
                    credential_source: None,
                    retry_policy: rsi_ai_protocol::RetryPolicy::default(),
                },
            },
        ));
        facts.push(fact(
            first + 3,
            SessionFactBody::ModelStarted {
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
            },
        ));
        facts.push(fact(
            first + 4,
            SessionFactBody::ModelAttemptSettled {
                turn_id: turn_id.clone(),
                effect_id,
                purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                attempt: recovery_attempt(turn),
            },
        ));
        facts.push(fact(
            first + 5,
            SessionFactBody::TurnTerminal {
                turn_id,
                outcome: TurnOutcome::Completed,
                result: None,
            },
        ));
    }
    let encoded_bytes: usize = facts.iter().map(|fact| fact.encoded_len()).sum();
    (header, facts, encoded_bytes)
}

#[test]
#[ignore = "empirical cold ModelContextState recovery benchmark for checkpoint threshold calibration"]
fn empirical_cold_context_recovery_benchmark() {
    let builder = context_pin().context_builder();
    for turns in [45_usize, 240_usize] {
        let (header, facts, encoded_bytes) = recovery_corpus(turns);
        let mut replay_us = Vec::new();
        let mut replay_peak_bytes = 0_usize;
        let mut ckpt_bytes = None;
        for _ in 0..7 {
            let budget = rsi_agent_context::ContextBudget::default();
            let start = std::time::Instant::now();
            let mut state = ModelContextState::open(
                builder.clone(),
                header.clone(),
                ContextLimits::default(),
                budget.clone(),
            )
            .unwrap();
            state.ingest(ContextPage::Canonical(&facts)).unwrap();
            let elapsed = start.elapsed().as_micros();
            replay_peak_bytes = replay_peak_bytes.max(budget.used());
            replay_us.push(elapsed);
            if ckpt_bytes.is_none() {
                ckpt_bytes = Some(state.checkpoint().unwrap());
            }
        }
        replay_us.sort_unstable();
        let ckpt = ckpt_bytes.unwrap();
        let mut restore_us = Vec::new();
        let mut restore_peak_bytes = 0_usize;
        for _ in 0..7 {
            let budget = rsi_agent_context::ContextBudget::default();
            let start = std::time::Instant::now();
            let mut state = ModelContextState::open(
                builder.clone(),
                header.clone(),
                ContextLimits::default(),
                budget.clone(),
            )
            .unwrap();
            state.restore(&ckpt).unwrap();
            let elapsed = start.elapsed().as_micros();
            restore_peak_bytes = restore_peak_bytes.max(budget.used());
            restore_us.push(elapsed);
        }
        restore_us.sort_unstable();
        eprintln!(
            "COLD_RECOVERY turns={turns} facts={} encoded_bytes={} replay_median_us={} replay_peak_bytes={} ckpt_raw_bytes={} restore_median_us={} restore_peak_bytes={}",
            facts.len(),
            encoded_bytes,
            replay_us[replay_us.len() / 2],
            replay_peak_bytes,
            ckpt.len(),
            restore_us[restore_us.len() / 2],
            restore_peak_bytes
        );
    }
}

#[derive(Debug)]
struct CheckpointForkReader {
    sources: Vec<SessionHeader>,
    facts: Vec<Arc<SessionFact>>,
}
#[async_trait]
impl rsi_agent_turn_protocol::ForkHistoryReader for CheckpointForkReader {
    fn sources(&self) -> &[SessionHeader] {
        &self.sources
    }
    async fn read_facts(
        &self,
        _source: &SessionId,
        after_parent_seq: u64,
        limit: usize,
    ) -> rsi_agent_turn_protocol::Result<Option<ForkFactPage>> {
        let facts = self
            .facts
            .iter()
            .filter(|fact| fact.seq() > after_parent_seq)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            !facts.is_empty(),
            "checkpoint reconstruction must stop at the known inherited boundary"
        );
        Ok(Some(ForkFactPage {
            through_parent_seq: facts.last().map_or(after_parent_seq, |fact| fact.seq()),
            facts,
        }))
    }
}

#[tokio::test]
async fn retained_prefix_checkpoints_without_a_page_read_then_serves_the_next_claim() {
    let pin = context_pin();
    let builder = pin.context_builder();
    let (header, facts, _) = recovery_corpus(2);
    let limits = ContextLimits::default();
    let budget = rsi_agent_context::ContextBudget::default();
    let mut fold =
        ModelContextState::open(builder.clone(), header.clone(), limits, budget.clone()).unwrap();
    fold.ingest(ContextPage::ClaimVisible {
        facts: &facts[..6],
        through_seq: 6,
    })
    .unwrap();
    let fixture = Arc::new(CheckpointFixture {
        facts: facts[..6].to_vec(),
        fork_facts: vec![],
        writes: Mutex::new(vec![]),
        fault: 9,
    });
    let turns: Arc<dyn TurnExecution> = fixture.clone();
    let (claim, _) = claim_turn("bench-turn-0");
    let request = CheckpointRequest::new(claim, limits, pin, budget.clone(), 1, 1);
    let scheduler = CheckpointScheduler::new();
    scheduler.schedule(request.clone(), Some(fold));
    checkpoint::save_checkpoint(&scheduler, &turns, &request)
        .await
        .unwrap();
    let mut canonical =
        ModelContextState::open(builder.clone(), header.clone(), limits, budget.clone()).unwrap();
    canonical
        .ingest(ContextPage::Canonical(&facts[..6]))
        .unwrap();
    assert_eq!(
        fixture.writes.lock().unwrap()[0].bytes.as_ref(),
        canonical.checkpoint().unwrap().as_ref()
    );
    drop(canonical);
    let second = test_claim_issuer().issue(
        "executor".into(),
        2,
        header.session_id().clone(),
        TurnId::new("bench-turn-1").unwrap(),
        Arc::new(header),
        7,
        7,
        12,
    );
    let mut reused = scheduler
        .take_for_claim(&second, builder.identity(), limits)
        .unwrap();
    assert_eq!(reused.through_seq(), 6);
    assert!(
        reused.below_checkpoint_minimum(1, 1),
        "the checkpoint covers this prefix"
    );
    reused.ingest(ContextPage::Canonical(&facts[6..])).unwrap();
    assert_eq!(reused.through_seq(), 12);
    assert!(!reused.below_checkpoint_minimum(6, usize::MAX));
    assert!(reused.below_checkpoint_minimum(7, usize::MAX));
    scheduler.schedule(request, Some(reused));
    fixture.writes.lock().unwrap().clear();
    assert!(budget.used() > 0);
    assert!(
        scheduler
            .take_for_claim(&second, builder.identity(), limits)
            .is_none(),
        "a prefix through the acceptance cannot serve that claim"
    );
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn a_declined_or_older_checkpoint_does_not_reset_the_retained_interval() {
    let (header, facts, _) = recovery_corpus(2);
    let limits = ContextLimits::default();
    let second = test_claim_issuer().issue(
        "executor".into(),
        2,
        header.session_id().clone(),
        TurnId::new("next").unwrap(),
        Arc::new(header.clone()),
        13,
        13,
        13,
    );
    for (fault, prefix) in [(6, 6), (0, 12)] {
        let pin = context_pin();
        let builder = pin.context_builder();
        let budget = rsi_agent_context::ContextBudget::default();
        let mut fold =
            ModelContextState::open(builder.clone(), header.clone(), limits, budget.clone())
                .unwrap();
        fold.ingest(ContextPage::Canonical(&facts[..prefix]))
            .unwrap();
        let fixture = Arc::new(CheckpointFixture {
            facts: facts[..6].to_vec(),
            fork_facts: vec![],
            writes: Mutex::new(vec![]),
            fault,
        });
        let turns: Arc<dyn TurnExecution> = fixture.clone();
        let (claim, _) = claim_turn("bench-turn-0");
        let request = CheckpointRequest::new(claim, limits, pin, budget, 1, 1);
        let scheduler = CheckpointScheduler::new();
        scheduler.schedule(request.clone(), Some(fold));
        checkpoint::save_checkpoint(&scheduler, &turns, &request)
            .await
            .unwrap();
        assert_eq!(
            fixture.writes.lock().unwrap().len(),
            usize::from(fault == 0)
        );
        let retained = scheduler
            .take_for_claim(&second, builder.identity(), limits)
            .unwrap();
        assert_eq!(retained.through_seq(), prefix as u64);
        assert!(!retained.below_checkpoint_minimum(1, 1));
    }
}

#[tokio::test]
async fn checkpoint_replays_queued_history_hidden_from_the_execution_cursor() {
    let (claim, _) = claim_turn("bench-turn-0");
    let pin = context_pin();
    let builder = pin.context_builder();
    let (header, facts, _) = recovery_corpus(2);
    let limits = ContextLimits::default();
    let budget = rsi_agent_context::ContextBudget::default();
    let open = || {
        ModelContextState::open(builder.clone(), header.clone(), limits, budget.clone()).unwrap()
    };
    let mut fold = open();
    fold.ingest(ContextPage::ClaimVisible {
        facts: &facts[..6],
        through_seq: 7,
    })
    .unwrap();
    assert!(!fold.reusable_for(&header, builder.identity(), limits));
    let fixture = Arc::new(CheckpointFixture {
        facts: facts[..7].to_vec(),
        fork_facts: vec![],
        writes: Mutex::new(vec![]),
        fault: 0,
    });
    let turns: Arc<dyn TurnExecution> = fixture.clone();
    let request = CheckpointRequest::new(claim, limits, pin, budget.clone(), 1, 1);
    let scheduler = CheckpointScheduler::new();
    scheduler.schedule(request.clone(), Some(fold));
    checkpoint::save_checkpoint(&scheduler, &turns, &request)
        .await
        .unwrap();
    let mut canonical = open();
    canonical
        .ingest(ContextPage::Canonical(&facts[..7]))
        .unwrap();
    assert_eq!(
        fixture.writes.lock().unwrap()[0].bytes.as_ref(),
        canonical.checkpoint().unwrap().as_ref()
    );
}

#[tokio::test]
async fn scoped_cancellation_drains_only_the_current_preparation() {
    let parent = CancellationToken::new();
    let sibling = parent.child_token();
    let stop = CancellationToken::new();
    let operation = execution_support::with_cancellation(&parent, &stop, async |child| {
        child.cancelled().await;
        tokio::task::yield_now().await;
        42
    });
    let mut running = std::pin::pin!(operation);
    assert!(futures_util::poll!(running.as_mut()).is_pending());
    stop.cancel();
    assert_eq!(running.await, 42);
    let already_stopped =
        execution_support::with_cancellation(&parent, &stop, async |child| child.is_cancelled())
            .await;
    assert!(
        already_stopped,
        "an already withdrawn caller must start cancelled"
    );
    assert!(!parent.is_cancelled());
    assert!(!sibling.is_cancelled());
    let stop = CancellationToken::new();
    let mut escaped = None;
    {
        let operation = execution_support::with_cancellation(&parent, &stop, async |child| {
            escaped = Some(child.clone());
            std::future::pending::<()>().await;
        });
        let mut running = std::pin::pin!(operation);
        assert!(futures_util::poll!(running.as_mut()).is_pending());
    }
    assert!(escaped.unwrap().is_cancelled());
    assert!(!sibling.is_cancelled());
    let mut running = std::pin::pin!(execution_support::with_cancellation(
        &parent,
        &stop,
        async |child| {
            child.cancelled().await;
        }
    ));
    assert!(futures_util::poll!(running.as_mut()).is_pending());
    parent.cancel();
    running.await;
    assert!(!stop.is_cancelled());
}
