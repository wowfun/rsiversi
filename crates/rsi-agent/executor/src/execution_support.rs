use super::*;

pub(super) async fn run_executor_pool(
    driver: Arc<Driver>,
    stop: CancellationToken,
) -> std::result::Result<(), String> {
    let admission = Arc::new(Semaphore::new(driver.config.maximum_active_turns));
    let mut lanes = JoinSet::<std::result::Result<(), String>>::new();
    let mut failure = None;
    loop {
        while let Some(result) = lanes.try_join_next() {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    failure.get_or_insert(error);
                    stop.cancel();
                }
                Err(error) => {
                    failure.get_or_insert_with(|| format!("Agent executor task failed: {error}"));
                    stop.cancel();
                }
            }
        }
        let claim = match driver.claim_next(&stop).await {
            Ok(Some(claim)) => claim,
            Ok(None) => {
                break;
            }
            Err(error) => {
                failure.get_or_insert_with(|| format!("Agent executor claim lane failed: {error}"));
                stop.cancel();
                break;
            }
        };
        let observation_slot = if driver.observer.is_some() {
            let Some(slot) = driver.observations.reserve(&stop).await else {
                let _ignored = driver.turns.release(&claim);
                break;
            };
            Some(slot)
        } else {
            None
        };
        let permit = tokio::select! {
            () = stop.cancelled() => {
                let _ignored = driver.turns.release(&claim);
                break;
            }
            permit = async { rsi_counters::observe!(Budgets); Arc::clone(&admission).acquire_owned().await } => {
                permit.map_err(|_| "Agent executor admission closed".to_owned())?
            }
        };
        let lane_service = Arc::new(ExecutorLaneParking {
            admission: Arc::clone(&admission),
            permit: Mutex::new(Some(permit)),
            stop: stop.clone(),
            closed: CancellationToken::new(),
        });
        let parking = ToolLaneParkingAuthority::new(lane_service.clone());
        let task_driver = Arc::clone(&driver);
        let task_stop = stop.clone();
        let task_failure_stop = stop.clone();
        lanes.spawn(EXECUTOR_LANE_PARKING.scope(parking, async move {
            let result = Box::pin(
                AssertUnwindSafe(task_driver.run_claim(claim, &task_stop, observation_slot))
                    .catch_unwind(),
            )
            .await;
            lane_service.close();
            if result.is_ok() {
                Ok(())
            } else {
                task_failure_stop.cancel();
                Err("Agent executor claim task panicked".into())
            }
        }));
    }
    while let Some(result) = lanes.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                failure.get_or_insert(error);
            }
            Err(error) => {
                failure.get_or_insert_with(|| format!("Agent executor task failed: {error}"));
            }
        }
    }
    driver.abort_retirement_tasks().await;
    if driver.observations.failed() {
        failure.get_or_insert_with(|| "Agent execution observer task panicked".into());
    }
    // All lanes have joined, so no effect can add another tracking pin. A lane
    // panic may bypass normal terminal retirement while this Driver stays alive.
    let abandoned = std::mem::take(
        &mut *driver
            .controlled_work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    drop(abandoned);
    failure.map_or(Ok(()), Err)
}

pub(super) async fn publish_nonterminal_with_capacity_retry(
    turns: &dyn TurnExecution,
    config: &ExecutorConfig,
    claim: &TurnClaim,
    mut bodies: Vec<SessionFactBody>,
) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::PublishedFacts> {
    let mut flushed = false;
    loop {
        let fallback = evidence::budget_fallback(&bodies);
        match turns.publish(claim, bodies).await {
            Ok(PublishAttempt::Published(facts)) => return Ok(facts),
            Ok(PublishAttempt::FlushRequired { unpublished }) if !flushed => {
                let tail = live_tail(turns, claim).await?;
                if tail == 0 {
                    return Err(TurnError::Invariant(
                        "Fact publication requires a nonempty flushable prefix".into(),
                    ));
                }
                flush_execution_prefix(turns, config, claim, tail).await?;
                flushed = true;
                bodies = unpublished;
            }
            Ok(PublishAttempt::FlushRequired { .. }) => {
                return Err(TurnError::Invariant(
                    "Fact publication remained full after its durable flush".into(),
                ));
            }
            Err(TurnError::EvidenceBudget) if fallback.is_some() => {
                bodies = fallback.expect("available evidence has a bounded replacement");
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) async fn publish_terminal(
    turns: &dyn TurnExecution,
    config: &ExecutorConfig,
    claim: &TurnClaim,
    outcome: TurnOutcome,
) -> std::result::Result<Arc<SessionFact>, DriveFailure> {
    tokio::time::timeout(config.durability_wait(), turns.finish_turn(claim, &outcome))
        .await
        .map_err(|_| {
            fatal(format!(
                "Turn ending wait exceeded {} ms",
                config.durability_wait_ms
            ))
        })?
        .map_err(turn_failure)
}

async fn live_tail(
    turns: &dyn TurnExecution,
    claim: &TurnClaim,
) -> rsi_agent_turn_protocol::Result<u64> {
    // Facts at or before the claim were already represented by its live watermark.
    // Only scan the executor-owned suffix when recovering publication capacity.
    let mut cursor = claim.live_seq();
    loop {
        let page = turns
            .read_facts(
                claim,
                cursor,
                rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ,
            )
            .await?;
        let tail = page.through_seq;
        if tail == cursor {
            return Ok(cursor);
        }
        if tail <= cursor {
            return Err(TurnError::Invariant(
                "Fact scan made no progress before terminal retry".into(),
            ));
        }
        cursor = tail;
    }
}

pub(super) async fn flush_execution_prefix(
    turns: &dyn TurnExecution,
    config: &ExecutorConfig,
    claim: &TurnClaim,
    through_seq: u64,
) -> rsi_agent_turn_protocol::Result<u64> {
    tokio::time::timeout(config.durability_wait(), turns.flush(claim, through_seq))
        .await
        .map_err(|_| {
            TurnError::Flush(format!(
                "Fact durability wait exceeded {} ms",
                config.durability_wait_ms
            ))
        })?
}

static EFFECT_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EFFECT_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn effect_seed() -> Result<u64> {
    let existing = EFFECT_SEED.load(std::sync::atomic::Ordering::Acquire);
    if existing != 0 {
        return Ok(existing);
    }
    let mut entropy = [0_u8; 8];
    getrandom::fill(&mut entropy)
        .map_err(|error| ExecutorError::Invalid(format!("OS entropy failed: {error}")))?;
    let candidate = match u64::from_le_bytes(entropy) {
        0 => 1,
        value => value,
    };
    match EFFECT_SEED.compare_exchange(
        0,
        candidate,
        std::sync::atomic::Ordering::AcqRel,
        std::sync::atomic::Ordering::Acquire,
    ) {
        Ok(_) => Ok(candidate),
        Err(winner) => Ok(winner),
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

pub(super) fn next_effect_id() -> Result<EffectId> {
    next_effect_id_with_sample().map(|(id, _)| id)
}

pub(super) fn next_effect_id_with_sample() -> Result<(EffectId, u32)> {
    let seed = effect_seed()?;
    let seq = EFFECT_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = EffectId::new(format!("effect-{seed:016x}-{seq}"))
        .map_err(|error| ExecutorError::Invalid(error.to_string()))?;
    let sample = (splitmix64(seed ^ seq) >> 32) as u32;
    Ok((id, sample))
}

pub(super) fn should_retry(
    snapshot: &PreparedCallSnapshot,
    error: &rsi_ai_protocol::AiError,
    attempt: u8,
    codes: &[String],
) -> bool {
    attempt < snapshot.retry_policy.max_retries()
        && error.kind() != ErrorKind::Cancelled
        && (snapshot
            .retry_policy
            .retryable_kinds()
            .contains(&error.kind())
            || error
                .provider_code()
                .is_some_and(|code| codes.iter().any(|item| item == code)))
        && snapshot
            .retry_policy
            .permits_dispatch(snapshot.capability, error.dispatch_status())
        && error
            .retry_after_ms()
            .is_none_or(|delay| delay <= snapshot.retry_policy.max_delay_ms())
}

pub(super) fn retry_delay_ms(
    policy: &rsi_ai_protocol::RetryPolicy,
    error: &rsi_ai_protocol::AiError,
    attempt: u8,
    sample: u32,
) -> u64 {
    if let Some(delay) = error.retry_after_ms() {
        return delay;
    }
    // The admitted policy permits up to 16 retries, 60,000 ms and 100% jitter.
    let base = (policy.initial_delay_ms() << attempt).min(policy.max_delay_ms());
    let spread = base * u64::from(policy.jitter_per_mille()) / 1_000;
    if spread == 0 {
        return base;
    }
    (base - spread + u64::from(sample) % (2 * spread + 1)).min(policy.max_delay_ms())
}

pub(super) struct CombinedCancellation {
    token: CancellationToken,
    listener: JoinHandle<()>,
}

impl CombinedCancellation {
    pub(super) fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub(super) fn cancel(&self) {
        self.token.cancel();
    }
}

impl Drop for CombinedCancellation {
    fn drop(&mut self) {
        self.token.cancel();
        self.listener.abort();
    }
}

pub(super) fn combine_cancellation(
    turn: &CancellationToken,
    stop: &CancellationToken,
) -> CombinedCancellation {
    let combined = CancellationToken::new();
    let output = combined.clone();
    let done = combined.clone();
    let turn = turn.clone();
    let stop = stop.clone();
    let listener = tokio::spawn(async move {
        tokio::select! {
            () = turn.cancelled() => output.cancel(),
            () = stop.cancelled() => output.cancel(),
            () = done.cancelled() => {}
        }
    });
    CombinedCancellation {
        token: combined,
        listener,
    }
}

pub(super) fn context_failure(
    fallback: &'static str,
    error: &rsi_agent_context::ContextError,
) -> DriveFailure {
    failed(
        if matches!(error, rsi_agent_context::ContextError::Capacity) {
            "context.capacity"
        } else {
            fallback
        },
        error.to_string(),
    )
}

pub(super) fn ai_failure(error: &rsi_ai_protocol::AiError) -> DriveFailure {
    if error.kind() == ErrorKind::Cancelled {
        return DriveFailure::Turn(TurnOutcome::Cancelled);
    }
    if error.dispatch_status() == DispatchStatus::Unknown {
        return DriveFailure::Turn(TurnOutcome::Interrupted {
            effect: Some(EffectKind::Model),
            reason: bounded(error.safe_summary()),
        });
    }
    DriveFailure::Turn(TurnOutcome::Failed {
        code: error.kind().code().into(),
        message: bounded(error.safe_summary()),
    })
}

pub(super) fn image_ai_failure(
    error: &rsi_ai_protocol::AiError,
    media: Vec<MediaRef>,
) -> DriveFailure {
    if media.is_empty() {
        if error.kind() == ErrorKind::Cancelled {
            return DriveFailure::Turn(TurnOutcome::Cancelled);
        }
        if error.dispatch_status() == DispatchStatus::Unknown {
            return DriveFailure::Turn(TurnOutcome::Interrupted {
                effect: Some(EffectKind::Image),
                reason: bounded(error.safe_summary()),
            });
        }
    }
    image_operation_failure(media, error.kind().code(), error.safe_summary())
}

pub(super) fn image_operation_failure(
    media: Vec<MediaRef>,
    code: impl Into<String>,
    message: impl Into<String>,
) -> DriveFailure {
    let code = bounded(&code.into());
    let message = bounded(&message.into());
    if media.is_empty() {
        DriveFailure::Turn(TurnOutcome::Failed { code, message })
    } else {
        DriveFailure::Turn(TurnOutcome::PartialFailed {
            media,
            code,
            message,
        })
    }
}

pub(super) fn tool_failure(error: &ToolError) -> DriveFailure {
    match error {
        ToolError::OutcomeUnknown => DriveFailure::Turn(TurnOutcome::Interrupted {
            effect: Some(EffectKind::Tool),
            reason: error.to_string(),
        }),
        ToolError::Cancelled => DriveFailure::Turn(TurnOutcome::Cancelled),
        ToolError::Timeout => failed("tool.timeout", "Tool invocation timed out"),
        ToolError::Capacity => failed("tool.capacity", "Tool capacity is exhausted"),
        ToolError::ShuttingDown => failed("tool.shutting_down", "Tool provider is shutting down"),
        ToolError::InvalidInput(_)
        | ToolError::Duplicate(_)
        | ToolError::Unknown(_)
        | ToolError::Withdrawn(_)
        | ToolError::Sealed
        | ToolError::Sandbox(_)
        | ToolError::Execution(_) => failed("tool.execution", error.to_string()),
    }
}

pub(super) fn failed(code: impl Into<String>, message: impl Into<String>) -> DriveFailure {
    DriveFailure::Turn(failure_outcome(code, message))
}

pub(super) fn failure_outcome(code: impl Into<String>, message: impl Into<String>) -> TurnOutcome {
    let code = code.into();
    let message = message.into();
    TurnOutcome::Failed {
        code: bounded(&code),
        message: bounded(&message),
    }
}

pub(super) fn fatal(error: impl fmt::Display) -> DriveFailure {
    DriveFailure::Fatal(bounded(&error.to_string()))
}

pub(super) fn admit_claim_execution(
    claim: &TurnClaim,
) -> std::result::Result<Option<rsi_execution::ExecutionOperation>, Box<DriveFailure>> {
    claim
        .execution()
        .map(rsi_execution::ExecutionLease::admit)
        .transpose()
        .map_err(|error| {
            Box::new(match error {
                rsi_process::ProcessError::Capacity => {
                    failed("execution.capacity", "Execution admission is at capacity")
                }
                _ => DriveFailure::Turn(TurnOutcome::Interrupted {
                    effect: None,
                    reason: "Execution authority is unavailable".into(),
                }),
            })
        })
}

pub(super) fn turn_failure(error: TurnError) -> DriveFailure {
    match error {
        TurnError::ShuttingDown => DriveFailure::Stopped,
        TurnError::Cancelled => DriveFailure::Turn(TurnOutcome::Cancelled),
        TurnError::ExecutionUnavailable
        | TurnError::ExecutionOutcomeUnknown
        | TurnError::Store(_)
        | TurnError::Capacity => DriveFailure::Turn(TurnOutcome::Interrupted {
            effect: None,
            reason: bounded(&error.to_string()),
        }),
        other => fatal(other),
    }
}

pub(super) fn apply_finalization_failure(
    outcome: TurnOutcome,
    code: &str,
    message: &str,
    cleanup_failed: bool,
) -> TurnOutcome {
    let code = bounded(code);
    let message = bounded(message);
    match outcome {
        TurnOutcome::PartialFailed { media, .. } => TurnOutcome::PartialFailed {
            media,
            code,
            message,
        },
        interrupted @ TurnOutcome::Interrupted { .. } => interrupted,
        TurnOutcome::Completed => TurnOutcome::Failed { code, message },
        _ if cleanup_failed => TurnOutcome::Failed { code, message },
        original => original,
    }
}

pub(super) fn bounded(value: &str) -> String {
    let mut output = String::new();
    for character in value.chars() {
        let character = if matches!(character, '\0' | '\u{7f}') {
            '\u{fffd}'
        } else {
            character
        };
        if output.len().saturating_add(character.len_utf8()) > MAXIMUM_AGENT_DIAGNOSTIC_BYTES {
            break;
        }
        output.push(character);
    }
    if output.is_empty() {
        output.push_str("Agent executor failed");
    }
    output
}

#[derive(Debug)]
pub(super) enum DriveFailure {
    Stopped,
    Turn(TurnOutcome),
    SettledTool {
        outcome: TurnOutcome,
        identity: ToolResultIdentity,
    },
    Fatal(String),
}

/// Constructs all mandatory effect-bound extensions before any external Tool work.
pub(super) fn tool_start_extensions(
    turns: &dyn TurnExecution,
    claim: &TurnClaim,
    effect_id: &EffectId,
    evidence_bytes: usize,
) -> std::result::Result<rsi_tools_protocol::ToolExecutionExtensions, TurnError> {
    let rsi_agent_turn_protocol::ToolStartAuthorities {
        caller,
        background,
        program,
    } = turns.tool_start_authorities(claim, effect_id)?;
    let mut extensions = rsi_tools_protocol::ToolExecutionExtensions::default()
        .with(Arc::new(rsi_tools_protocol::ToolExecutionSession {
            direct_model: background.is_some(),
            scope: rsi_spill::SpillScope::new("session", claim.session_id().as_str()),
        }))
        .map_err(|error| TurnError::Invalid(error.to_string()))?
        .with(Arc::new(
            rsi_jobs::JobOrigin::new(effect_id.as_str().to_owned())
                .map_err(|error| TurnError::Invalid(error.to_string()))?,
        ))
        .map_err(|error| TurnError::Invalid(error.to_string()))?
        .with(Arc::new(rsi_tools_protocol::ToolEvidenceBudget::new(
            evidence_bytes,
        )))
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
    if let Some(execution) = claim.execution() {
        extensions = extensions
            .with(Arc::new(execution.clone()))
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
    }
    if let Some(program) = program {
        extensions = extensions
            .with(program)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
    }
    if let Some(background) = background {
        extensions = extensions
            .with(background)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
    }
    extensions = extensions
        .with(Arc::new(caller))
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
    Ok(extensions)
}

#[cfg(test)]
mod execution_error_tests {
    use super::*;
    #[test]
    fn composition_boundary_races_preserve_recoverable_outcome_classes() {
        assert!(matches!(
            turn_failure(TurnError::ShuttingDown),
            DriveFailure::Stopped
        ));
        assert!(matches!(
            turn_failure(TurnError::Cancelled),
            DriveFailure::Turn(TurnOutcome::Cancelled)
        ));
        for error in [
            TurnError::Store("temporarily unavailable".into()),
            TurnError::Capacity,
        ] {
            assert!(matches!(
                turn_failure(error),
                DriveFailure::Turn(TurnOutcome::Interrupted { .. })
            ));
        }
        assert!(matches!(
            turn_failure(TurnError::Invariant("corrupt".into())),
            DriveFailure::Fatal(_)
        ));
    }
    #[test]
    fn lost_execution_authority_interrupts_without_claiming_definite_failure() {
        for error in [
            TurnError::ExecutionUnavailable,
            TurnError::ExecutionOutcomeUnknown,
        ] {
            assert!(matches!(
                turn_failure(error),
                DriveFailure::Turn(TurnOutcome::Interrupted { .. })
            ));
        }
    }
}
