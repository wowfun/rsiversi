use super::*;
use rsi_agent_context::{
    ContextBuilderIdentity, ContextInit, ContextPage, DefaultContextBuilder, ModelContextBuilder,
    ModelContextCursor, ModelContextState,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[test]
fn projected_messages_keep_admission_after_the_source_fold_drops() {
    let budget = rsi_agent_context::ContextBudget::new(1024 * 1024).unwrap();
    let mut fold = ContextFold::new(header("system"), budget.clone()).unwrap();
    fold.apply(&complete_facts()).unwrap();
    let projection = fold.project(ContextLimits::default()).unwrap();
    let expected = serde_json::to_vec(projection.messages()).unwrap();
    drop(fold);
    assert!(budget.used() > 0, "projected storage lost its admission");
    assert_eq!(serde_json::to_vec(projection.messages()).unwrap(), expected);
    drop(projection);
    assert_eq!(budget.used(), 0);
}

#[derive(Debug)]
struct SelectedBuilder {
    identity: ContextBuilderIdentity,
    opened: Arc<AtomicUsize>,
    wrong_restore_position: bool,
}

impl ModelContextBuilder for SelectedBuilder {
    fn identity(&self) -> &ContextBuilderIdentity {
        &self.identity
    }

    fn open(
        &self,
        init: ContextInit<'_>,
    ) -> rsi_agent_context::Result<Box<dyn ModelContextCursor>> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        let restoring = init.checkpoint.is_some();
        let cursor = DefaultContextBuilder::default().open(init)?;
        if restoring && self.wrong_restore_position {
            Ok(Box::new(WrongPosition(cursor)))
        } else {
            Ok(cursor)
        }
    }
}

fn selected(id: &str, version: &str, digest: &str) -> Arc<SelectedBuilder> {
    Arc::new(SelectedBuilder {
        identity: ContextBuilderIdentity::new(id, version, digest).unwrap(),
        opened: Arc::new(AtomicUsize::new(0)),
        wrong_restore_position: false,
    })
}

#[derive(Debug)]
struct WrongPosition(Box<dyn ModelContextCursor>);
impl ModelContextCursor for WrongPosition {
    fn step_prompt(&self) -> &rsi_agent_session_protocol::StepPrompt {
        self.0.step_prompt()
    }
    fn runtime_context(&self) -> Option<&str> {
        self.0.runtime_context()
    }
    fn previous_context_input_at_ms(
        &self,
        producer: &rsi_agent_session_protocol::ContributionId,
    ) -> Option<u64> {
        self.0.previous_context_input_at_ms(producer)
    }
    fn claimed_inputs(
        &self,
        turn: &rsi_agent_session_protocol::TurnId,
    ) -> rsi_agent_context::Result<&[rsi_agent_session_protocol::SessionFact]> {
        self.0.claimed_inputs(turn)
    }
    fn ingest(&mut self, page: ContextPage<'_>) -> rsi_agent_context::Result<()> {
        self.0.ingest(page)
    }
    fn build(
        &mut self,
        options: rsi_ai_protocol::LanguageRequestOptions,
        model: &rsi_ai_protocol::ModelRef,
        profile: &rsi_ai_protocol::LanguageProfile,
    ) -> rsi_agent_context::Result<rsi_ai_protocol::LanguageRequest> {
        self.0.build(options, model, profile)
    }
    fn is_exact_prefix(&self) -> bool {
        self.0.is_exact_prefix()
    }
    fn checkpoint(&self) -> rsi_agent_context::Result<rsi_agent_context::CheckpointPayload<'_>> {
        self.0.checkpoint()
    }
    fn through_seq(&self) -> u64 {
        self.0.through_seq() + 1
    }
}

#[test]
fn opening_state_admits_the_shared_header_once_per_cursor() {
    use rsi_agent_context::ContextBudget;

    let header = header(&"system ".repeat(1024));
    let bare = ContextBudget::default();
    let fold = ContextFold::new(header.clone(), bare.clone()).unwrap();
    let peak = (2 * crate::budget::weight(&header).unwrap()).max(bare.used());
    let open = |budget: ContextBudget| {
        ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header.clone(),
            ContextLimits::default(),
            budget,
        )
    };

    let short = ContextBudget::new(peak - 1).unwrap();
    assert!(matches!(open(short.clone()), Err(ContextError::Capacity)));
    assert_eq!(short.used(), 0);
    let exact = ContextBudget::new(peak).unwrap();
    let state = open(exact.clone()).unwrap();
    assert_eq!(exact.used(), bare.used());
    drop(state);
    assert_eq!(exact.used(), 0);
    drop(fold);
    assert_eq!(bare.used(), 0);
}

#[test]
fn checkpoint_minimum_uses_the_encoded_suffix_and_never_excludes_hidden_facts() {
    let open = || {
        ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header("system"),
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap()
    };
    let mut state = open();
    let facts = complete_facts();
    let count = facts.len() as u64;
    let bytes = facts.iter().map(|f| f.encoded_len()).sum::<usize>();
    state.ingest(ContextPage::Canonical(&facts)).unwrap();
    assert!(state.below_checkpoint_minimum(count + 1, bytes + 1));
    assert!(!state.below_checkpoint_minimum(count, bytes + 1));
    assert!(!state.below_checkpoint_minimum(count + 1, bytes));
    let saved = state.checkpoint().unwrap();
    assert!(state.restore(b"invalid").is_err());
    assert!(!state.below_checkpoint_minimum(1, 1));
    state.restore(&saved).unwrap();
    assert!(state.below_checkpoint_minimum(1, 1));
    assert!(
        state
            .restored(&saved)
            .unwrap()
            .below_checkpoint_minimum(1, 1)
    );
    state
        .ingest(ContextPage::ClaimVisible {
            facts: &[],
            through_seq: count + 1,
        })
        .unwrap();
    assert!(!state.below_checkpoint_minimum(1, 1));
}

#[test]
fn restored_provider_position_must_match_the_envelope_before_replacing_state() {
    let provider = Arc::new(SelectedBuilder {
        identity: ContextBuilderIdentity::new("wrong.context", "1.0.0", "a".repeat(64)).unwrap(),
        opened: Arc::new(AtomicUsize::new(0)),
        wrong_restore_position: true,
    });
    let mut state = ModelContextState::open(
        provider.clone(),
        header("system"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    state
        .ingest(ContextPage::Canonical(&complete_facts()))
        .unwrap();
    let position = state.through_seq();
    let checkpoint = state.checkpoint().unwrap();
    assert!(state.restore_if(&checkpoint, |p| p != position).is_err());
    assert_eq!(provider.opened.load(Ordering::SeqCst), 1);
    assert_eq!(state.through_seq(), position);
    assert!(state.restore(&checkpoint).is_err());
    assert_eq!(provider.opened.load(Ordering::SeqCst), 2);
    assert_eq!(state.through_seq(), position);
}

#[test]
fn builder_identity_constructor_and_decode_share_the_same_bounds() {
    let valid = ContextBuilderIdentity::new("test.context", "1.0.0", "a".repeat(64)).unwrap();
    let encoded = serde_json::to_value(&valid).unwrap();
    assert_eq!(
        serde_json::from_value::<ContextBuilderIdentity>(encoded.clone()).unwrap(),
        valid
    );
    for (field, value) in [
        ("id", String::new()),
        ("id", "x".repeat(257)),
        ("id", "bad id".to_owned()),
        ("semantic_version", String::new()),
        ("semantic_version", "v".repeat(65)),
        ("config_sha256", "A".repeat(64)),
        ("config_sha256", "a".repeat(63)),
    ] {
        let mut invalid = encoded.clone();
        invalid[field] = value.into();
        assert!(serde_json::from_value::<ContextBuilderIdentity>(invalid).is_err());
    }
    let mut unknown = encoded;
    unknown["ignored"] = true.into();
    assert!(serde_json::from_value::<ContextBuilderIdentity>(unknown).is_err());
}

fn complete_facts() -> Vec<Arc<SessionFact>> {
    let turn = TurnId::new("turn-builder").unwrap();
    entered_facts(vec![
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn.clone(),
            text: "retained input".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::TurnTerminal {
            turn_id: turn,
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ])
    .into_iter()
    .map(Arc::new)
    .collect()
}

#[test]
fn pending_tool_messages_survive_checkpoint_and_selected_fork_until_each_root_enters_them() {
    use rsi_tools_protocol::ToolContextMessage;
    let message = ToolContextMessage {
        id: "from-hook".into(),
        source: json!({"kind":"post-tool","hook":"original"}),
        text: vec!["first".into(), "second".into()],
    };
    let mut result = ToolResult::new(json!("done"), vec![], false)
        .unwrap()
        .into_fields();
    result.additional_contexts.push(message.clone());
    let result = ToolResult::try_from(result).unwrap();
    let mut facts: Vec<_> = tool_result_facts(result)
        .into_iter()
        .map(Arc::new)
        .collect();
    let terminal = facts.last().unwrap().seq() + 1;
    facts.push(Arc::new(
        SessionFact::new(
            terminal,
            terminal,
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("turn-1").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    ));
    let open = |header| {
        ModelContextState::open(
            Arc::new(DefaultContextBuilder::default()),
            header,
            ContextLimits::default(),
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap()
    };
    let parent = header("");
    let mut state = open(parent.clone());
    state.ingest(ContextPage::Canonical(&facts)).unwrap();
    let mut restored = open(parent.clone());
    restored.restore(&state.checkpoint().unwrap()).unwrap();
    let mut fork = open(fork_header("", terminal, 1));
    fork.ingest(ContextPage::ForkSource(&fork.header().clone()))
        .unwrap();
    fork.ingest(ContextPage::ForkSeed(&facts)).unwrap();
    fork.ingest(ContextPage::FinishSeed).unwrap();
    let turn = TurnId::new("follow-up").unwrap();
    let step = StepId::new("next").unwrap();
    for (cursor, after) in [(&mut restored, terminal), (&mut fork, 0)] {
        let pending = cursor.pending_tool_inputs();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].message, message);
        let inputs: Vec<_> =
            rsi_agent_session_protocol::SettledToolContext::claim(pending, &turn, &step)
                .into_iter()
                .collect();
        assert!(matches!(inputs.as_slice(),
            [SessionFactBody::ToolContextsClaimed { messages, .. }]
            if matches!(messages.as_slice(), [input] if input.session == *parent.session_id()
                && input.effect.as_str() == "tool-1" && input.ordinal == 0 && input.message == message)
        ));
        let mut next = vec![SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn.clone(),
            text: "continue".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        }];
        next.extend(inputs);
        let entered: Vec<_> = entered_facts_after(after, next)
            .into_iter()
            .map(Arc::new)
            .collect();
        cursor.ingest(ContextPage::Canonical(&entered)).unwrap();
        assert!(cursor.pending_tool_inputs().is_empty());
        cursor.restore(&cursor.checkpoint().unwrap()).unwrap();
        assert!(cursor.pending_tool_inputs().is_empty());
    }
    assert!(!state.pending_tool_inputs().is_empty());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one selected-builder fixture checks exact projection and complete cache binding"
)]
fn selected_builder_matches_fold_and_restores_only_its_bound_cache() {
    let builder = selected("test.context", "1.0.0", &"a".repeat(64));
    let limits = ContextLimits::default();
    let history = complete_facts();
    let mut state = ModelContextState::open(
        builder.clone(),
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    state.ingest(ContextPage::Canonical(&history)).unwrap();
    let mut fold = ContextFold::with_limits(
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    fold.apply(&history).unwrap();
    let model = ModelRef::new("deployment", "model").unwrap();
    assert_eq!(
        state
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &super::compaction::profile()
            )
            .unwrap(),
        fold.request(limits, rsi_ai_protocol::LanguageRequestOptions::default())
            .unwrap()
    );
    let checkpoint = state.checkpoint().unwrap();
    let mut restored = ModelContextState::open(
        builder.clone(),
        header("system"),
        limits,
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let header_id = restored.header().session_id().as_str().as_ptr();
    restored.restore(&checkpoint).unwrap();
    assert_eq!(restored.header().session_id().as_str().as_ptr(), header_id);
    assert_eq!(restored.through_seq(), state.through_seq());
    assert_eq!(
        restored
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &super::compaction::profile()
            )
            .unwrap(),
        state
            .build(
                rsi_ai_protocol::LanguageRequestOptions::default(),
                &model,
                &super::compaction::profile()
            )
            .unwrap()
    );
    assert_eq!(builder.opened.load(Ordering::SeqCst), 3);

    for other in [
        selected("other.context", "1.0.0", &"a".repeat(64)),
        selected("test.context", "2.0.0", &"a".repeat(64)),
        selected("test.context", "1.0.0", &"b".repeat(64)),
    ] {
        let mut other_state = ModelContextState::open(
            other.clone(),
            header("system"),
            limits,
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        assert!(other_state.restore(&checkpoint).is_err());
        assert_eq!(
            other.opened.load(Ordering::SeqCst),
            1,
            "mismatched bytes reached provider"
        );
        assert_eq!(other_state.through_seq(), 0);
    }
    for (header, limits) in [
        (header("changed"), limits),
        (
            header("system"),
            ContextLimits::new(17, limits.max_bytes).unwrap(),
        ),
    ] {
        let mut wrong = ModelContextState::open(
            builder.clone(),
            header,
            limits,
            rsi_agent_context::ContextBudget::default(),
        )
        .unwrap();
        let before = builder.opened.load(Ordering::SeqCst);
        assert!(wrong.restore(&checkpoint).is_err());
        assert_eq!(builder.opened.load(Ordering::SeqCst), before);
        assert_eq!(wrong.through_seq(), 0);
    }
    let mut corrupt = checkpoint.to_vec();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 1;
    assert!(restored.restore(&corrupt).is_err());
    assert_eq!(
        restored.through_seq(),
        state.through_seq(),
        "failed restore replaced live cursor"
    );
    assert!(
        restored.restore(&fold.checkpoint_bytes().unwrap()).is_err(),
        "old unbound cache admitted"
    );
    assert!(
        restored
            .restore(&vec![
                0;
                rsi_agent_context::MAXIMUM_CONTEXT_CHECKPOINT_BYTES + 1
            ])
            .is_err()
    );
}

#[test]
fn selected_cursor_retains_claim_holes_and_fork_seed_ownership() {
    let builder = Arc::new(DefaultContextBuilder::default());
    let history = complete_facts();
    let mut child = ModelContextState::open(
        builder.clone(),
        fork_header("system", history.last().unwrap().seq(), 1),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    child
        .ingest(ContextPage::ForkSource(&child.header().clone()))
        .unwrap();
    child.ingest(ContextPage::ForkSeed(&history[..1])).unwrap();
    assert!(child.ingest(ContextPage::FinishSeed).is_err());
    child.ingest(ContextPage::ForkSeed(&history[1..])).unwrap();
    child.ingest(ContextPage::FinishSeed).unwrap();
    assert_eq!(child.through_seq(), 0, "seed advanced child prefix");
    let model = ModelRef::new("deployment", "model").unwrap();
    assert!(
        serde_json::to_string(
            &child
                .build(
                    rsi_ai_protocol::LanguageRequestOptions::default(),
                    &model,
                    &super::compaction::profile()
                )
                .unwrap()
        )
        .unwrap()
        .contains("retained input")
    );

    let mut claim = ModelContextState::open(
        builder,
        header("system"),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    claim
        .ingest(ContextPage::ClaimVisible {
            facts: &history,
            through_seq: history.last().unwrap().seq() + 1,
        })
        .unwrap();
    assert_eq!(claim.through_seq(), history.last().unwrap().seq() + 1);
    assert!(
        claim.checkpoint().is_err(),
        "filtered scan became canonical checkpoint"
    );
}

#[test]
fn shared_context_pressure_precedes_copy_and_keeps_parked_state_and_restore_source() {
    let budget = rsi_agent_context::ContextBudget::new(1024 * 1024).unwrap();
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("system"),
        ContextLimits::default(),
        budget.clone(),
    )
    .unwrap();
    state
        .ingest(ContextPage::Canonical(&complete_facts()))
        .unwrap();
    let checkpoint = state.checkpoint().unwrap();
    let position = state.through_seq();
    let retained = budget.used();
    let model = ModelRef::new("deployment", "model").unwrap();
    let hold = budget.reserve(budget.maximum() - retained).unwrap();
    assert!(matches!(
        state.build(
            rsi_ai_protocol::LanguageRequestOptions::default(),
            &model,
            &super::compaction::profile()
        ),
        Err(rsi_agent_context::ContextError::Capacity)
    ));
    assert!(matches!(
        state.restore(&checkpoint),
        Err(rsi_agent_context::ContextError::Capacity)
    ));
    assert_eq!(state.through_seq(), position);
    assert_eq!(budget.used(), budget.maximum());
    drop(hold);
    let request = state
        .build(
            rsi_ai_protocol::LanguageRequestOptions::default(),
            &model,
            &super::compaction::profile(),
        )
        .unwrap();
    let sibling = request.clone();
    assert_eq!(request.messages().as_ptr(), sibling.messages().as_ptr());
    assert!(
        sibling
            .clone()
            .with_settings(rsi_ai_protocol::LanguageSettings::default())
            .is_err()
    );
    assert!(sibling.clone().into_messages().is_err());
    let slice = checkpoint.slice(1..2).unwrap();
    assert_eq!(slice.allocation_weight(), checkpoint.allocation_weight());
    drop(state);
    drop(checkpoint);
    drop(request);
    assert!(budget.used() > 0);
    drop(sibling);
    assert!(budget.used() > 0);
    drop(slice);
    assert_eq!(budget.used(), 0);
}

#[test]
fn checkpoint_restore_needs_headroom_beyond_read_and_decode_and_preserves_old_state() {
    let budget = rsi_agent_context::ContextBudget::new(1024 * 1024).unwrap();
    let history = complete_facts();
    let mut provider = ContextFold::new(
        header("system"),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    provider.apply(&history).unwrap();
    let decode_bytes = 3 * provider.checkpoint_bytes().unwrap().len();
    let restore_bytes = decode_bytes + provider.budget.used();
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header("system"),
        ContextLimits::default(),
        budget.clone(),
    )
    .unwrap();
    state.ingest(ContextPage::Canonical(&history)).unwrap();
    let expected = state.checkpoint().unwrap().to_vec();
    let held = budget
        .reserve(budget.maximum() - budget.used() - expected.len())
        .unwrap();
    let checkpoint = state.checkpoint().unwrap();
    assert_eq!(checkpoint.as_bytes(), expected);
    assert_eq!(budget.used(), budget.maximum());
    drop(held);
    let read = budget
        .checkpoint_read()
        .reserve(checkpoint.len())
        .unwrap()
        .copy(&checkpoint)
        .unwrap();
    drop(checkpoint);
    let retained = budget.used();
    let other = state.restored(&read).unwrap();
    assert_eq!(budget.used(), retained + provider.budget.used());
    drop(other);
    assert_eq!(budget.used(), retained);
    let position = state.through_seq();
    let mut held = budget
        .reserve(budget.maximum() - retained - (restore_bytes - 1))
        .unwrap();
    assert!(matches!(state.restore(&read), Err(ContextError::Capacity)));
    assert_eq!(state.through_seq(), position);
    assert_eq!(budget.used(), retained + held.bytes());
    held.resize(held.bytes() - 1).unwrap();
    state.restore(&read).unwrap();
    drop(held);
    assert_eq!(state.through_seq(), position);
    assert_eq!(
        budget.used(),
        retained,
        "restored accounting changed retained ownership"
    );
    drop(state);
    assert_eq!(budget.used(), read.len());
    drop(read);
    assert_eq!(budget.used(), 0);
}
