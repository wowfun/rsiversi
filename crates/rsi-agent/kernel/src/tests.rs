use super::turn_state::apply_tool_body;
use super::*;

#[derive(Debug)]
pub(super) struct ClaimFixture;
#[async_trait]
impl rsi_tools_protocol::ToolRuntime for ClaimFixture {
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        let _ = visitor;
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.definition(name)
            .map(|definition| definition.scheduling())
    }
    fn program_role(&self, _: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        None
    }
    fn definition(&self, _: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        None
    }
    fn prepare(
        &self,
        _: rsi_tools_protocol::ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn rsi_tools_protocol::PreparedToolCall>> {
        unreachable!()
    }
    fn query(
        &self,
        _: &rsi_tools_protocol::ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
        unreachable!()
    }
    async fn wait(
        &self,
        _: &rsi_tools_protocol::ToolResultIdentity,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
        unreachable!()
    }
    fn commit(&self, _: &rsi_tools_protocol::ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        unreachable!()
    }
}
#[async_trait]
impl AgentComposition for ClaimFixture {
    async fn default_preset_id(
        &self,
    ) -> std::result::Result<rsi_agent_session_protocol::AgentPresetId, AgentCompositionError> {
        unreachable!()
    }
    async fn pin(
        &self,
        preset: &rsi_agent_session_protocol::AgentPresetId,
        _: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> std::result::Result<AgentCompositionPin, AgentCompositionError> {
        AgentCompositionPin::new(
            preset.clone(),
            "a".repeat(64),
            Arc::new(Self),
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            rsi_agent_composition_protocol::DomainCatalog::default(),
            rsi_agent_composition_protocol::ContributionCatalog::default(),
            Arc::new(()),
        )
    }
}

async fn session_fixture(name: &str) -> (AgentKernel, SessionHeader, AgentCompositionPin) {
    use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings};
    let kernel = AgentKernel::recover(
        Arc::new(rsi_agent_testkit::MemoryStore::new()),
        Arc::new(ClaimFixture),
    )
    .await
    .unwrap();
    let id = SessionId::new(name).unwrap();
    let header = SessionHeader::new_local(
        id,
        1,
        "/workspace",
        AgentPresetId::new("test").unwrap(),
        FrozenAgentSettings::new(
            "test",
            "system",
            rsi_ai_protocol::ModelRef::new("test", "test").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap();
    let pin = ClaimFixture
        .pin(header.agent_preset_id(), None)
        .await
        .unwrap();
    (kernel, header, pin)
}

fn fresh_session(
    kernel: &AgentKernel,
    header: SessionHeader,
    pin: AgentCompositionPin,
) -> SessionRuntime {
    let key = kernel
        .inner
        .submission_admission
        .register(header.session_id());
    let prepared = PreparedFreshSession::new(header, pin).unwrap();
    let controls = lifecycle::initial_controls(&prepared).unwrap();
    let review = kernel
        .bind_review(auto_review::fresh(&prepared).unwrap())
        .unwrap();
    SessionRuntime::fresh(prepared, controls, review, key)
}

fn accepted_fact(seq: u64, turn: &TurnId) -> Arc<SessionFact> {
    Arc::new(
        SessionFact::new(
            seq,
            seq,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: turn.clone(),
                text: "retained input".into(),
                model: None,
                sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                require_approval: false,
            },
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn a_pending_terminal_frees_exactly_one_turn_slot() {
    let (kernel, header, pin) = session_fixture("turn-limit").await;
    let id = header.session_id().clone();
    let full = MAXIMUM_LIVE_TURNS as u64;
    let mut session = SessionRuntime::new(
        Arc::new(header.clone()),
        pin.clone(),
        full,
        kernel.inner.submission_admission.register(&id),
    );
    for seq in 1..=full {
        let turn_id = TurnId::new(format!("turn-{seq}")).unwrap();
        apply_recovered_fact(
            &mut session.turns,
            &mut session.turn_order,
            &header,
            &accepted_fact(seq, &turn_id),
        )
        .unwrap();
    }
    let extra = accepted_fact(full + 1, &TurnId::new("over-limit").unwrap());
    #[cfg(feature = "parity-counters")]
    let budgets = || rsi_counters::snapshot(false)[rsi_counters::Category::Budgets as usize];
    #[cfg(feature = "parity-counters")]
    let before = budgets();
    assert!(matches!(
        apply_recovered_fact(&mut session.turns, &mut session.turn_order, &header, &extra),
        Err(KernelError::Invariant(_))
    ));
    #[cfg(feature = "parity-counters")]
    assert!(budgets() > before);

    let _executor = TurnExecution::register(&kernel, "turn-limit".into()).unwrap();
    {
        let mut state = lock_state(&kernel.inner);
        enqueue(&mut state, id.clone(), session.turn_order[0].clone());
        state.sessions.insert(id, session);
    }
    let claim = kernel
        .claim("turn-limit", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let accept = async |name: &str| {
        let admission = kernel
            .inner
            .submission_admission
            .acquire(header.session_id())
            .await
            .unwrap();
        let prepared = kernel
            .inner
            .resume_issuer
            .issue(header.clone(), pin.clone(), None)
            .unwrap();
        let turn_id = TurnId::new(name).unwrap();
        let body = accepted_fact(1, &turn_id).body().clone();
        #[cfg(feature = "parity-counters")]
        let before = budgets();
        let result = kernel.accept_turn(&admission, SubmitSession::Resume(prepared), turn_id, body);
        #[cfg(feature = "parity-counters")]
        assert!(budgets() > before);
        result
    };
    assert!(matches!(accept("next").await, Err(TurnError::Capacity)));
    kernel
        .publish(
            &claim,
            vec![SessionFactBody::TurnTerminal {
                turn_id: claim.turn_id().clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            }],
        )
        .await
        .unwrap();
    assert_eq!(accept("next").await.unwrap().0.accepted_seq, full + 2);
    assert!(matches!(accept("one-more").await, Err(TurnError::Capacity)));
}

#[tokio::test]
async fn claim_fact_page_keeps_captured_suffix_across_flush() {
    let (kernel, header, pin) = session_fixture("captured-session").await;
    let executor = TurnExecution::register(&kernel, "captured-reader".into()).unwrap();
    let session_id = header.session_id().clone();
    let turn_id = TurnId::new("captured-turn").unwrap();
    let mut session = fresh_session(&kernel, header.clone(), pin);
    let deferred = TurnId::new("queued-turn").unwrap();
    let fact = accepted_fact(1, &turn_id);
    for (id, entry) in [
        (&turn_id, Arc::clone(&fact)),
        (&deferred, accepted_fact(2, &deferred)),
    ] {
        session
            .turns
            .insert(id.clone(), TurnControl::accepted(&header, &entry));
        session.turn_order.push(id.clone());
        push_pending(&kernel.inner, &mut session, entry).unwrap();
    }
    {
        let mut state = lock_state(&kernel.inner);
        state.sessions.insert(session_id.clone(), session);
        enqueue(&mut state, session_id.clone(), turn_id);
    }
    let claim = kernel
        .claim("captured-reader", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let hidden = kernel.read_facts(&claim, 1, 1).await.unwrap();
    assert_eq!(hidden.through_seq, 2);
    assert!(hidden.facts.is_empty());
    let mixed = kernel.read_facts(&claim, 0, 2).await.unwrap();
    assert_eq!(mixed.through_seq, 2);
    assert_eq!(mixed.facts.len(), 1);
    assert!(Arc::ptr_eq(&mixed.facts[0], &fact));
    let read = execution::ClaimFactRead::capture(&kernel, &claim, 0, 1).unwrap();
    let workers = kernel.start_workers();
    kernel.flush_resident_admitted(&session_id).await.unwrap();
    let page = read.read(&kernel, &claim).await.unwrap();
    let review = kernel.read_review_facts(&claim, 0, 2).await.unwrap();
    assert_eq!(review.through_seq, 2);
    assert_eq!(review.facts, std::slice::from_ref(fact.as_ref()));
    let earlier = kernel.read_review_facts(&claim, 0, 1).await.unwrap();
    assert_eq!(earlier.through_seq, 1);
    assert_eq!(earlier.facts, review.facts);
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert!(matches!(
        kernel.read_facts(&claim, 1, 1).await,
        Err(TurnError::StaleClaim)
    ));
    drop((claim, executor));
    kernel.shutdown(workers).await.unwrap();

    assert_eq!(page.through_seq, 1);
    assert_eq!(page.facts.len(), 1);
    assert!(Arc::ptr_eq(&page.facts[0], &fact));
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one poisoned and one healthy Session share the same claim queue"
)]
async fn invalid_claim_quarantines_only_its_session_and_releases_its_prepared_lane() {
    use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings};
    let kernel = AgentKernel::recover(
        Arc::new(rsi_agent_testkit::MemoryStore::new()),
        Arc::new(ClaimFixture),
    )
    .await
    .unwrap();
    let _executor = TurnExecution::register(&kernel, "binding-worker".into()).unwrap();
    let header = SessionHeader::new_local(
        SessionId::new("binding-session").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test").unwrap(),
        FrozenAgentSettings::new(
            "test",
            "system",
            rsi_ai_protocol::ModelRef::new("test", "test").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap();
    let session_id = header.session_id().clone();
    let turn_id = TurnId::new("binding-turn").unwrap();
    let pin = ClaimFixture
        .pin(header.agent_preset_id(), None)
        .await
        .unwrap();
    let mut session = SessionRuntime::new(
        header.clone(),
        pin,
        1,
        kernel
            .inner
            .submission_admission
            .register(header.session_id()),
    );
    let pool = Arc::new(Semaphore::new(1));
    let lane = Arc::new(TreeClaimLane {
        pool: pool.clone(),
        permit: Mutex::new(Some(pool.clone().try_acquire_owned().unwrap())),
    });
    let mut turn = TurnControl::new(1, 1);
    turn.prepared_lane = Some(lane.clone());
    // Inject an impossible admission mismatch at the defensive issuance boundary.
    turn.execution = Some(crate::execution_fixture::lease(
        rsi_execution::ExecutionLocation::Ssh {
            target: rsi_execution::ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        },
        Arc::new(crate::execution_fixture::Gate::default()),
        1,
    ));
    session.turns.insert(turn_id.clone(), turn);
    session.turn_order.push(turn_id.clone());
    {
        let mut state = lock_state(&kernel.inner);
        state.sessions.insert(session_id.clone(), session);
        enqueue(&mut state, session_id.clone(), turn_id.clone());
    }
    let healthy_id = SessionId::new("healthy-session").unwrap();
    let healthy_header = SessionHeader::new_local(
        healthy_id.clone(),
        1,
        "/workspace",
        AgentPresetId::new("test").unwrap(),
        FrozenAgentSettings::new(
            "test",
            "system",
            rsi_ai_protocol::ModelRef::new("test", "test").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap();
    let healthy_pin = ClaimFixture
        .pin(healthy_header.agent_preset_id(), None)
        .await
        .unwrap();
    let mut healthy = SessionRuntime::new(
        healthy_header.clone(),
        healthy_pin,
        1,
        kernel
            .inner
            .submission_admission
            .register(healthy_header.session_id()),
    );
    healthy
        .turns
        .insert(turn_id.clone(), TurnControl::new(1, 1));
    healthy.turn_order.push(turn_id.clone());
    {
        let mut state = lock_state(&kernel.inner);
        state.sessions.insert(healthy_id.clone(), healthy);
        enqueue(&mut state, healthy_id.clone(), turn_id.clone());
    }
    let claim = tokio::time::timeout(
        Duration::from_secs(2),
        kernel.claim("binding-worker", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(claim.session_id(), &healthy_id);
    {
        let mut state = lock_state(&kernel.inner);
        assert!(state.claim_queue.is_empty());
        assert!(
            !state
                .queued
                .contains(&(session_id.clone(), turn_id.clone()))
        );
        assert_eq!(state.next_claim, 1);
        let session = state.sessions.get_mut(&session_id).unwrap();
        assert!(
            session
                .permanent_flush_error
                .as_ref()
                .unwrap()
                .contains("quarantined")
        );
        assert!(session.flush_status.borrow().permanent_error.is_some());
        let turn = session.turns.get(&turn_id).unwrap();
        assert!(turn.claim.is_none());
        assert!(turn.prepared_lane.is_none());
    }
    drop(lane);
    assert_eq!(pool.available_permits(), 1);
}

fn tool_intent(turn_id: &TurnId, suffix: &str, parallel_safe: bool) -> SessionFactBody {
    SessionFactBody::ToolIntent {
        origin: rsi_agent_session_protocol::ToolOrigin::Model {
            effect_id: rsi_agent_session_protocol::EffectId::new("source-model").unwrap(),
        },

        program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
        turn_id: turn_id.clone(),
        effect_id: EffectId::new(format!("effect-{suffix}")).unwrap(),
        identity: rsi_tools_protocol::ToolResultIdentity::new(
            "owner",
            format!("invocation-{suffix}"),
            format!("call-{suffix}"),
            "a".repeat(64),
        )
        .unwrap(),
        name: format!("tool_{suffix}"),
        arguments: serde_json::json!({}).try_into().unwrap(),
        approval: None,
        parallel_safe,
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn automatic_compaction_confirmation_belongs_to_one_naturally_settled_effect() {
    use rsi_agent_session_protocol::{ModelAttemptLog, ModelEventPurpose};
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};
    let turn_id = TurnId::new("turn").unwrap();
    let effect = EffectId::new("summary").unwrap();
    let confirm = |id: &str, settlement_seq| SessionFactBody::ContextCompactionInstalled {
        turn_id: turn_id.clone(),
        effect_id: EffectId::new(id).unwrap(),
        settlement_seq,
    };
    for (purpose, reason, region, installable) in [
        (
            ModelEventPurpose::Conversation,
            FinishReason::Stop,
            false,
            false,
        ),
        (
            ModelEventPurpose::ContextCompaction,
            FinishReason::MaxTokens,
            false,
            false,
        ),
        (
            ModelEventPurpose::ContextCompaction,
            FinishReason::Stop,
            false,
            true,
        ),
        (
            ModelEventPurpose::ContextCompaction,
            FinishReason::Stop,
            true,
            true,
        ),
        (
            ModelEventPurpose::ContextCompaction,
            FinishReason::MaxTokens,
            true,
            false,
        ),
    ] {
        let mut turn = TurnControl::new(1, 1);
        let foreground = EffectId::new("foreground").unwrap();
        if region {
            turn.region = Some(Arc::new(RegionEffect {
                id: effect.clone(),
                stage: RegionStage::Prepared,
            }));
            turn.effects.insert(
                foreground.clone(),
                ActiveEffect::Model {
                    purpose: ModelEventPurpose::Conversation,
                    started: true,
                    started_fence: Some(Arc::new(AtomicBool::new(true))),
                },
            );
            turn.tool_source = Some(Arc::new(tool_origin::tests::source(&[(
                "call-1",
                "tool_first",
            )])));
            let start = SessionFactBody::ModelStarted {
                turn_id: turn_id.clone(),
                effect_id: effect.clone(),
            };
            turn_state::apply_executor_body(&mut turn, &start, 6).unwrap();
            assert!(turn_state::apply_executor_body(&mut turn, &start, 7).is_err());
        } else {
            turn.effects.insert(
                effect.clone(),
                ActiveEffect::Model {
                    purpose,
                    started: true,
                    started_fence: Some(Arc::new(AtomicBool::new(true))),
                },
            );
        }
        let attempt = ModelAttemptLog::from_events(
            [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("summary".into()),
                },
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::Finished {
                    reason,
                    replay: None,
                },
            ]
            .into_iter()
            .map(|event| (0, event)),
            true,
        )
        .unwrap();
        turn_state::apply_executor_body(
            &mut turn,
            &SessionFactBody::ModelAttemptSettled {
                turn_id: turn_id.clone(),
                effect_id: effect.clone(),
                purpose,
                attempt,
            },
            8,
        )
        .unwrap();
        for invalid in [confirm("other", 8), confirm("summary", 7)] {
            assert!(turn_state::apply_executor_body(&mut turn, &invalid, 9).is_err());
        }
        let exact = confirm("summary", 8);
        assert_eq!(
            turn_state::apply_executor_body(&mut turn, &exact, 9).is_ok(),
            installable
        );
        assert!(turn_state::apply_executor_body(&mut turn, &exact, 10).is_err());
        if region {
            assert!(turn.tool_source.is_some());
            assert!(turn.effects.contains_key(&foreground));
        }
    }
}

#[test]
fn turn_keeps_the_prepared_application_registration_until_the_next_selection() {
    use rsi_agent_session_protocol::{ApplicationToolBinding, ApplicationToolView, StepId};
    let step = StepId::new("step").unwrap();
    let mut turn = TurnControl::new(1, 1);
    turn.current_step = Some(step.clone());
    let tools: Arc<[_]> = [ApplicationToolBinding {
        name: "read".into(),
        owner: "app".into(),
        registration: "first".into(),
    }]
    .into();
    let prepared = |application| SessionFactBody::StepPrepared {
        turn_id: TurnId::new("turn").unwrap(),
        step_id: step.clone(),
        names: [StepToolName::new("read").unwrap()].into(),
        application,
        prompt: None,
    };
    let view = ApplicationToolView::Ready {
        generation: "worker".into(),
        tools: tools.clone(),
    };
    apply_executor_body(&mut turn, &prepared(Some(view)), 2).unwrap();
    assert!(std::ptr::eq(
        turn.application_binding("read").unwrap(),
        tools.as_ptr()
    ));
    apply_executor_body(&mut turn, &prepared(None), 3).unwrap();
    assert!(turn.application_binding("read").is_none());
}

#[test]
fn producing_step_selection_fences_model_and_nested_program_intents() {
    let turn_id = TurnId::new("selected-step").unwrap();
    let mut turn = TurnControl::new(1, 1);
    turn.tool_source = Some(Arc::new(tool_origin::tests::selected_source(
        &[("call-first", "tool_first"), ("call-hidden", "tool_hidden")],
        &["tool_first"],
    )));
    let hidden = tool_intent(&turn_id, "hidden", true);
    assert!(apply_tool_body(&mut turn, 1, &hidden).is_err());
    assert!(turn.effects.is_empty());
    let mut first = tool_intent(&turn_id, "first", true);
    let SessionFactBody::ToolIntent {
        effect_id,
        identity,
        program_role,
        ..
    } = &mut first
    else {
        unreachable!()
    };
    *program_role = rsi_tools_protocol::ToolProgramRole::Coordinator;
    let parent = effect_id.clone();
    let identity = identity.clone();
    apply_tool_body(&mut turn, 1, &first).unwrap();
    apply_tool_body(
        &mut turn,
        1,
        &SessionFactBody::ToolStarted {
            turn_id: turn_id.clone(),
            effect_id: parent.clone(),
            identity,
        },
    )
    .unwrap();
    // Changing the live Step selection cannot enlarge the coordinator's captured set.
    turn.selected_tools = Some([StepToolName::new("tool_hidden").unwrap()].into());
    let mut nested = hidden;
    let SessionFactBody::ToolIntent {
        origin,
        program_role,
        ..
    } = &mut nested
    else {
        unreachable!()
    };
    *origin = rsi_agent_session_protocol::ToolOrigin::Program {
        parent_effect_id: parent,
        ordinal: 1,
    };
    *program_role = rsi_tools_protocol::ToolProgramRole::Callable;
    assert!(apply_tool_body(&mut turn, 1, &nested).is_err());
    assert_eq!(turn.effects.len(), 1);
}

#[test]
fn overlapping_tool_intents_require_every_definition_to_be_parallel_safe() {
    let turn_id = TurnId::new("turn-parallel-tool-intents").unwrap();
    let first = tool_intent(&turn_id, "first", true);
    let second = tool_intent(&turn_id, "second", true);
    let exclusive = tool_intent(&turn_id, "exclusive", false);
    let mut turn = TurnControl::new(1, 1);
    turn.tool_source = Some(Arc::new(tool_origin::tests::source(&[
        ("call-first", "tool_first"),
        ("call-second", "tool_second"),
    ])));

    apply_tool_body(&mut turn, 1, &first).unwrap();
    apply_tool_body(&mut turn, 1, &second).unwrap();
    assert_eq!(turn.effects.len(), 2);
    let SessionFactBody::ToolIntent {
        effect_id,
        identity,
        ..
    } = &first
    else {
        unreachable!();
    };
    let start = |effect_id, identity| SessionFactBody::ToolStarted {
        turn_id: turn_id.clone(),
        effect_id,
        identity,
    };
    assert!(
        apply_tool_body(
            &mut turn,
            1,
            &start(EffectId::new("missing-effect").unwrap(), identity.clone(),)
        )
        .is_err()
    );
    let SessionFactBody::ToolIntent {
        identity: other, ..
    } = &second
    else {
        unreachable!();
    };
    assert!(apply_tool_body(&mut turn, 1, &start(effect_id.clone(), other.clone())).is_err());
    assert!(
        turn_state::apply_model_body(
            &mut turn,
            &SessionFactBody::ModelStarted {
                turn_id: turn_id.clone(),
                effect_id: effect_id.clone(),
            },
            1,
        )
        .is_err()
    );
    let valid = start(effect_id.clone(), identity.clone());
    apply_tool_body(&mut turn, 1, &valid).unwrap();
    assert!(apply_tool_body(&mut turn, 1, &valid).is_err());
    assert!(matches!(
        apply_tool_body(&mut turn, 1, &exclusive),
        Err(TurnError::Invalid(message))
            if message.contains("parallel-safe definitions")
    ));

    let mut turn = TurnControl::new(1, 1);
    turn.tool_source = Some(Arc::new(tool_origin::tests::source(&[(
        "call-exclusive",
        "tool_exclusive",
    )])));
    apply_tool_body(&mut turn, 1, &exclusive).unwrap();
    assert!(matches!(
        apply_tool_body(&mut turn, 1, &first),
        Err(TurnError::Invalid(message))
            if message.contains("parallel-safe definitions")
    ));
}

#[test]
fn tool_refusal_consumes_only_its_proven_call_while_a_sibling_effect_remains_active() {
    let turn_id = TurnId::new("refusal-with-active-sibling").unwrap();
    let mut turn = TurnControl::new(1, 1);
    turn.tool_source = Some(Arc::new(tool_origin::tests::source(&[
        ("call-first", "tool_first"),
        ("call-second", "tool_second"),
    ])));
    let first = tool_intent(&turn_id, "first", false);
    apply_tool_body(&mut turn, 1, &first).unwrap();
    let SessionFactBody::ToolIntent {
        effect_id,
        identity,
        ..
    } = &first
    else {
        unreachable!()
    };
    apply_tool_body(
        &mut turn,
        1,
        &SessionFactBody::ToolStarted {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
            identity: identity.clone(),
        },
    )
    .unwrap();
    let refusal = |suffix| {
        let SessionFactBody::ToolIntent {
            origin,
            program_role,
            turn_id,
            effect_id,
            identity,
            name,
            arguments,
            ..
        } = tool_intent(&turn_id, suffix, false)
        else {
            unreachable!()
        };
        SessionFactBody::ToolRejected {
            additional_contexts: Vec::new(),
            origin,
            program_role,
            turn_id,
            effect_id,
            identity,
            name,
            arguments,
            rejection: rsi_agent_session_protocol::ToolRejection::PolicyDenied {
                contribution_id: rsi_agent_session_protocol::ContributionId::new("test.policy")
                    .unwrap(),
                reason: "refused".into(),
            },
        }
    };
    let second = refusal("second");
    let mut wrong = second.clone();
    if let SessionFactBody::ToolRejected { arguments, .. } = &mut wrong {
        *arguments = serde_json::json!({"changed":true}).try_into().unwrap();
    }
    assert!(apply_tool_body(&mut turn, 1, &wrong).is_err());
    assert!(
        apply_tool_body(&mut turn, 1, &refusal("first")).is_err(),
        "refusal cannot settle an admitted body"
    );
    apply_tool_body(&mut turn, 1, &second).unwrap();
    assert!(
        apply_tool_body(&mut turn, 1, &second).is_err(),
        "source identity is consumed once"
    );
    assert_eq!(turn.effects.len(), 1);
    assert!(turn.effects.contains_key(effect_id));
    assert!(
        crate::turn_state::ensure_no_active_effect(&turn).is_err(),
        "the sibling still fences the next model request"
    );
}

#[tokio::test]
async fn a_durable_prefix_does_not_request_another_worker_scan() {
    let (kernel, claim, _) = claimed_model_effect().await;
    let requested = kernel.inner.flush_requested.notified();
    assert_eq!(kernel.flush(&claim, 1).await.unwrap(), 1);
    for target in [0, 2] {
        assert!(matches!(
            kernel.flush(&claim, target).await,
            Err(TurnError::Invalid(_))
        ));
    }
    kernel
        .flush_resident_admitted(claim.session_id())
        .await
        .unwrap();
    kernel.flush_every_session().await.unwrap();
    assert_eq!(kernel.flush_claim_tail(&claim).await.unwrap(), 1);
    assert!(futures_util::poll!(std::pin::pin!(requested)).is_pending());
}

#[tokio::test]
async fn idle_wait_follows_live_progress_without_forcing_a_flush() {
    let (kernel, header, pin) = session_fixture("live-idle").await;
    let id = header.session_id();
    let submissions = &kernel.inner.submission_admission;
    let mut activation = submissions.acquire(id).await.unwrap();
    let mut queued = std::pin::pin!(kernel.wait_idle(id));
    assert!(futures_util::poll!(&mut queued).is_pending());
    let turn_id = TurnId::new("waiting").unwrap();
    let mut session = fresh_session(&kernel, header.clone(), pin);
    let fact = accepted_fact(1, &turn_id);
    session
        .turns
        .insert(turn_id.clone(), TurnControl::accepted(&header, &fact));
    session.turn_order.push(turn_id);
    push_pending(&kernel.inner, &mut session, fact).unwrap();
    publish_live_watermarks(&session);
    lock_state(&kernel.inner)
        .sessions
        .insert(id.clone(), session);

    let requested = kernel.inner.flush_requested.notified();
    *activation.steps_drained(id) = true;
    drop(activation);
    assert!(futures_util::poll!(&mut queued).is_pending());
    assert!(
        futures_util::poll!(std::pin::pin!(kernel.inner.flush_requested.notified())).is_pending()
    );
    let mut step = submissions.acquire_without_input(id).await.unwrap();
    assert!(*step.steps_drained(id));
    drop(step);
    let mut idle = std::pin::pin!(kernel.wait_idle(id));
    let wake = sample_at_wake(idle.as_mut(), || 1);
    assert!(futures_util::poll!(std::pin::pin!(requested)).is_pending());

    kernel.complete_flush(id, Ok(AppendCommit { durable_seq: 1 }));
    assert_eq!(
        wake.seen.load(Ordering::Relaxed),
        0,
        "a running Turn flushed only its acceptance"
    );

    kernel.complete_flush(id, Err(StoreError::Corrupt("lost writer".into())));
    assert_eq!(wake.seen.load(Ordering::Relaxed), 1);
    assert!(matches!(idle.await, Err(TurnError::Flush(_))));
    assert!(matches!(queued.await, Err(TurnError::Flush(_))));
}

#[tokio::test]
async fn a_later_error_does_not_erase_a_durable_receipt_or_allow_more_work() {
    let (kernel, claim, _) = claimed_model_effect().await;
    {
        let mut state = lock_state(&kernel.inner);
        let session = state.sessions.get_mut(claim.session_id()).unwrap();
        session.durable_seq = 2;
        session.permanent_flush_error = Some("write failed".into());
        session.notify_flush_failure();
    }

    assert_eq!(kernel.flush(&claim, 1).await.unwrap(), 2);
    assert!(matches!(
        kernel.flush_claim_tail(&claim).await,
        Err(TurnError::Flush(_))
    ));
    assert!(matches!(
        kernel.flush_every_session().await,
        Err(KernelError::Shutdown(_))
    ));
}

#[tokio::test]
async fn fresh_and_cold_admission_count_the_same_mixed_capacity() {
    let (kernel, header, pin) = session_fixture("candidate").await;
    let (_, resident, active_pin) = session_fixture("installed").await;
    {
        let mut state = lock_state(&kernel.inner);
        state.sessions.insert(
            resident.session_id().clone(),
            fresh_session(&kernel, resident, active_pin),
        );
        state.loading_sessions.insert(
            SessionId::new("load").unwrap(),
            Arc::new(SessionLoad::pending()),
        );
        for i in 2..MAXIMUM_ACTIVE_SESSIONS {
            state
                .fresh_reservations
                .insert(SessionId::new(format!("fresh-{i}")).unwrap());
        }
    }
    #[cfg(feature = "parity-counters")]
    let budgets = || rsi_counters::snapshot(false)[rsi_counters::Category::Budgets as usize];
    #[cfg(feature = "parity-counters")]
    let before = budgets();
    assert!(matches!(
        kernel.reserve_fresh_session(header.session_id()),
        Err(TurnError::Capacity)
    ));
    #[cfg(feature = "parity-counters")]
    assert!(budgets() > before);

    let admission = kernel
        .inner
        .submission_admission
        .acquire(header.session_id())
        .await
        .unwrap();
    let prepared = kernel
        .inner
        .resume_issuer
        .issue(header.clone(), pin, None)
        .unwrap();
    #[cfg(feature = "parity-counters")]
    let before = budgets();
    assert!(matches!(
        kernel
            .reserve_resume_submission(&prepared, admission, None)
            .await,
        Err(TurnError::Capacity)
    ));
    #[cfg(feature = "parity-counters")]
    assert!(budgets() > before);

    lock_state(&kernel.inner).fresh_reservations.pop_first();
    let _reservation = kernel.reserve_fresh_session(header.session_id()).unwrap();
}

use std::task::{Context, Wake, Waker};
struct Reader<F> {
    sample: F,
    seen: AtomicU64,
}
impl<F: Fn() -> u64 + Send + Sync> Wake for Reader<F> {
    fn wake(self: Arc<Self>) {
        self.seen.store((self.sample)(), Ordering::Relaxed);
    }
}
fn sample_at_wake<F: Fn() -> u64 + Send + Sync + 'static>(
    changed: std::pin::Pin<&mut impl Future>,
    sample: F,
) -> Arc<Reader<F>> {
    let reader = Arc::new(Reader {
        sample,
        seen: AtomicU64::new(0),
    });
    let waker = Waker::from(reader.clone());
    assert!(changed.poll(&mut Context::from_waker(&waker)).is_pending());
    reader
}

#[tokio::test]
async fn disabling_auto_skips_cold_ordinary_sessions_without_an_executable_generation() {
    let (kernel, header, _) = session_fixture("ordinary").await;
    let id = header.session_id().clone();
    kernel
        .inner
        .store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![accepted_fact(1, &TurnId::new("t").unwrap())],
        })
        .await
        .unwrap();
    kernel.narrow_session(&id).await.unwrap();
    assert!(lock_state(&kernel.inner).sessions.is_empty());
}

#[tokio::test]
async fn a_resident_stop_does_not_reauthorize_withdrawn_auto_execution() {
    let (kernel, header, pin) = session_fixture("resident-stop").await;
    let id = header.session_id().clone();
    let mut resident = fresh_session(&kernel, header, pin);
    resident.review = Some(Arc::new(auto_review::Authority::new(
        rsi_agent_session_protocol::ApprovalPromptPolicy::Never,
        watch::channel(true).1,
        watch::channel(false).1,
    )));
    lock_state(&kernel.inner)
        .sessions
        .insert(id.clone(), resident);
    let lease = kernel
        .inner
        .submission_admission
        .acquire(&id)
        .await
        .unwrap();
    assert!(
        matches!(kernel.prepare_session(&id, None, true).await, Err(TurnError::Invalid(code))
        if code == rsi_agent_session_protocol::auto_review::UNAVAILABLE)
    );
    let _stop = kernel.load_for_cancellation(&id, lease).await.unwrap();
    assert!(kernel.prepare_session(&id, None, true).await.is_err());
}

#[tokio::test]
async fn resuming_a_completed_session_does_not_schedule_the_mailbox() {
    let (kernel, header, pin) = session_fixture("cold-resume").await;
    let id = header.session_id().clone();
    let workers = kernel.start_workers();
    let _executor = TurnExecution::register(&kernel, "cold".into()).unwrap();
    kernel
        .submit(SubmitTurn {
            session: SubmitSession::Fresh(PreparedFreshSession::new(header, pin).unwrap()),
            turn_id: TurnId::new("first").unwrap(),
            text: "work".into(),
            model: None,
            sandbox: None,
            reasoning_effort: None,
        })
        .await
        .unwrap();
    let claim = kernel
        .claim("cold", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert!(!lock_state(&kernel.inner).sessions.contains_key(&id));

    let idle = kernel.inner.claim_changed.notified();
    let prepared = kernel.prepare_session(&id, None, true).await.unwrap();
    let admission = kernel
        .inner
        .submission_admission
        .acquire(&id)
        .await
        .unwrap();
    // Join at the first Store read, then sample the registry synchronously
    // when the completed hydration wakes followers.
    let reads = &kernel.inner.store_read_admission;
    let held = reads
        .acquire_many(u32::try_from(reads.available_permits()).unwrap())
        .await
        .unwrap();
    let mut resume = std::pin::pin!(kernel.reserve_resume_submission(&prepared, admission, None));
    assert!(resume.as_mut().now_or_never().is_none());
    let load = Arc::clone(&lock_state(&kernel.inner).loading_sessions[&id]);
    let mut joined = std::pin::pin!(load.wait());
    let slots = sample_at_wake(joined.as_mut(), {
        let inner = Arc::clone(&kernel.inner);
        move || {
            let state = inner.state.try_lock().unwrap();
            (state.loading_sessions.len() + state.sessions.len()) as u64
        }
    });
    drop(held);
    let reservation = resume.await.unwrap();
    joined.await.unwrap();
    {
        let state = lock_state(&kernel.inner);
        assert!(state.sessions[&id].turns.is_empty());
        assert!(state.loading_sessions.is_empty());
    }
    assert_eq!(
        (
            slots.seen.load(Ordering::Relaxed),
            idle.now_or_never().is_some()
        ),
        (1, false),
        "idle hydration must occupy one slot without waking a claim waiter"
    );
    drop(reservation);
    assert!(!lock_state(&kernel.inner).sessions.contains_key(&id));
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn captured_durability_survives_resident_sender_eviction() {
    let (status, receiver) = watch::channel(FlushStatus {
        durable_seq: 0,
        permanent_error: None,
    });
    // A fast executor may finish and evict the resident Session before the
    // submitting caller first polls its durability barrier.
    status.send_replace(FlushStatus {
        durable_seq: 2,
        permanent_error: None,
    });
    drop(status);
    assert_eq!(
        lifecycle::wait_on_flush_status(receiver, 1, &CancellationToken::new())
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn closed_flush_owner_without_commit_still_fails() {
    let (status, receiver) = watch::channel(FlushStatus {
        durable_seq: 0,
        permanent_error: None,
    });
    drop(status);
    assert!(matches!(
        lifecycle::wait_on_flush_status(receiver, 1, &CancellationToken::new()).await,
        Err(KernelError::Shutdown(_))
    ));
}

#[test]
fn ready_submission_uses_no_timer_driver() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let admission = SubmissionAdmission::new();
        let a = SessionId::new("a").unwrap();
        let b = SessionId::new("b").unwrap();
        let lease = admission.acquire_pair(&b, Some(&a)).await.unwrap();
        assert_eq!(lease.guards.len(), 2);
        drop(lease);
        assert!(admission.sessions.lock().unwrap().is_empty());
    });
}

#[tokio::test(start_paused = true)]
async fn waiting_past_idle_compaction_keeps_the_same_queue_position() {
    let admission = SubmissionAdmission::new();
    let id = SessionId::new("compacting").unwrap();
    let key = admission.register(&id);
    let held = key.mutex.clone().lock_owned().await;
    *key.maintenance.lock().unwrap() = Some(MaintenanceOwner::Compaction(CancellationToken::new()));

    let first = admission.acquire(&id);
    let next = admission.acquire(&id);
    tokio::pin!(first, next);
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut next).is_pending());
    tokio::time::advance(DURABILITY_WAIT_TIMEOUT).await;
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut next).is_pending());
    key.maintenance.lock().unwrap().take();
    drop(held);

    assert!(futures_util::poll!(&mut next).is_pending());
    let first_lease = first.await.unwrap();
    assert_eq!(
        admission.slots.available_permits(),
        MAXIMUM_ACTIVE_SESSIONS - 1
    );
    drop(first_lease);
    drop(next.await.unwrap());
    assert_eq!(admission.slots.available_permits(), MAXIMUM_ACTIVE_SESSIONS);
}

#[tokio::test(start_paused = true)]
async fn submission_admission_wait_is_bounded() {
    let admission = Arc::new(SubmissionAdmission::new());
    let mut leases = Vec::with_capacity(MAXIMUM_ACTIVE_SESSIONS);
    for index in 0..MAXIMUM_ACTIVE_SESSIONS {
        leases.push(
            admission
                .acquire(&SessionId::new(format!("session-{index}")).unwrap())
                .await
                .unwrap(),
        );
    }
    let waiter = tokio::spawn({
        let admission = Arc::clone(&admission);
        async move {
            admission
                .acquire(&SessionId::new("session-over-capacity").unwrap())
                .await
        }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(DURABILITY_WAIT_TIMEOUT).await;
    assert!(matches!(waiter.await.unwrap(), Err(TurnError::Capacity)));
    drop(leases);
}

#[tokio::test]
async fn resident_turn_reuses_its_admission_key_without_holding_a_slot() {
    let (kernel, header, pin) = session_fixture("key-reuse").await;
    let admission = &kernel.inner.submission_admission;
    let id = header.session_id().clone();
    let lease = admission.acquire(&id).await.unwrap();
    let key = Arc::downgrade(&admission.register(&id));
    lock_state(&kernel.inner)
        .sessions
        .insert(id.clone(), fresh_session(&kernel, header, pin));
    let resident = Arc::clone(&lock_state(&kernel.inner).sessions[&id].submission_key);
    let waiting = admission.acquire_resident(resident);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    drop(lease);
    assert_eq!(admission.slots.available_permits(), MAXIMUM_ACTIVE_SESSIONS);
    let next = waiting.await.unwrap();
    assert!(key.ptr_eq(&Arc::downgrade(&admission.register(&id))));
    lock_state(&kernel.inner).sessions.remove(&id);
    assert!(key.upgrade().is_some());
    drop(next);
    assert!(admission.sessions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn drained_step_does_not_queue_behind_unrelated_submissions() {
    let (kernel, claim, _) = claimed_model_effect().await;
    let id = claim.session_id();
    lock_state(&kernel.inner)
        .sessions
        .get_mut(id)
        .unwrap()
        .turns
        .get_mut(claim.turn_id())
        .unwrap()
        .activation_id = Some(rsi_agent_session_protocol::ActivationId::message(1));

    let submissions = &kernel.inner.submission_admission;
    let mut owner = submissions.acquire(id).await.unwrap();
    *owner.steps_drained(id) = true;
    drop(owner);

    let _full = submissions
        .slots
        .try_acquire_many(u32::try_from(MAXIMUM_ACTIVE_SESSIONS).unwrap())
        .unwrap();
    assert!(matches!(
        futures_util::poll!(kernel.claim_pending_step_messages(&claim)),
        std::task::Poll::Ready(Ok(0))
    ));
    submissions.close();
    assert!(matches!(
        kernel.claim_pending_step_messages(&claim).await,
        Err(TurnError::ShuttingDown)
    ));
}

#[tokio::test]
async fn queued_step_check_waits_for_input_to_either_session_in_a_pair() {
    let admission = SubmissionAdmission::new();
    let child = SessionId::new("child").unwrap();
    let parent = SessionId::new("parent").unwrap();
    let key = admission.register(&parent);
    let mut first = admission.acquire_resident(Arc::clone(&key)).await.unwrap();
    *first.steps_drained(&parent) = true;
    let input = admission.acquire_pair(&child, Some(&parent));
    tokio::pin!(input);
    assert!(futures_util::poll!(&mut input).is_pending());
    let next = admission.acquire_resident(key);
    tokio::pin!(next);
    assert!(futures_util::poll!(&mut next).is_pending());
    drop(first);
    let writer = input.await.unwrap();
    assert!(futures_util::poll!(&mut next).is_pending());
    drop(writer);
    assert!(!*next.await.unwrap().steps_drained(&parent));
}

#[tokio::test(start_paused = true)]
async fn close_releases_a_multi_key_waiter_before_granting_a_newly_free_slot() {
    let admission = SubmissionAdmission::new();
    let occupied = admission
        .slots
        .clone()
        .acquire_many_owned(u32::try_from(MAXIMUM_ACTIVE_SESSIONS).unwrap())
        .await
        .unwrap();
    let child = SessionId::new("child").unwrap();
    let parent = SessionId::new("parent").unwrap();
    {
        let waiting = admission.acquire_pair(&child, Some(&parent));
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert_eq!(admission.sessions.lock().unwrap().len(), 2);
        admission.close();
        drop(occupied);
        assert!(matches!(waiting.await, Err(TurnError::ShuttingDown)));
    }
    assert!(admission.sessions.lock().unwrap().is_empty());
    assert_eq!(
        admission.pending.available_permits(),
        MAXIMUM_PENDING_SUBMISSIONS
    );
    assert_eq!(admission.slots.available_permits(), MAXIMUM_ACTIVE_SESSIONS);
}

#[tokio::test]
async fn closing_submission_admission_releases_same_session_waiters() {
    let admission = Arc::new(SubmissionAdmission::new());
    let session = SessionId::new("session-serialized").unwrap();
    let lease = admission.acquire(&session).await.unwrap();
    let waiter = tokio::spawn({
        let admission = Arc::clone(&admission);
        async move { admission.acquire(&session).await }
    });
    tokio::task::yield_now().await;
    admission.close();
    assert!(matches!(
        waiter.await.unwrap(),
        Err(TurnError::ShuttingDown)
    ));
    assert!(matches!(
        admission
            .acquire(&SessionId::new("new-after-close").unwrap())
            .await,
        Err(TurnError::ShuttingDown)
    ));
    drop(lease);
}

#[tokio::test]
async fn same_session_waiters_do_not_consume_unrelated_active_slots() {
    let admission = Arc::new(SubmissionAdmission::new());
    let session = SessionId::new("session-contended").unwrap();
    let lease = admission.acquire(&session).await.unwrap();
    let mut waiters = Vec::with_capacity(MAXIMUM_ACTIVE_SESSIONS - 1);
    for _ in 1..MAXIMUM_ACTIVE_SESSIONS {
        waiters.push(tokio::spawn({
            let admission = Arc::clone(&admission);
            let session = session.clone();
            async move { admission.acquire(&session).await }
        }));
    }
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let queued = admission
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&session)
                .map_or(0, Weak::strong_count);
            if queued == MAXIMUM_ACTIVE_SESSIONS {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("same-Session waiters did not all reach keyed admission");

    let unrelated = tokio::time::timeout(
        Duration::from_millis(100),
        admission.acquire(&SessionId::new("session-unrelated").unwrap()),
    )
    .await
    .expect("same-Session waiters consumed every unrelated active slot")
    .expect("unrelated Session admission");
    drop(unrelated);

    admission.close();
    drop(lease);
    for waiter in waiters {
        assert!(matches!(
            waiter.await.unwrap(),
            Err(TurnError::ShuttingDown)
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn write_behind_sleeps_until_the_first_reservation_and_keeps_its_deadline() {
    let (kernel, _, _) = claimed_model_effect().await;
    let inner = &kernel.inner;
    let mut tick = Instant::now() + WRITE_BEHIND_INTERVAL;
    let mut wait = std::pin::pin!(kernel.wait_write_behind_tick(&mut tick));
    assert!(futures_util::poll!(&mut wait).is_pending());
    tokio::time::advance(WRITE_BEHIND_INTERVAL * 4).await;
    assert!(futures_util::poll!(&mut wait).is_pending());

    let first = inner.process_pending_changed.notified();
    assert!(reserve_pending(inner, 1));
    assert!(futures_util::poll!(std::pin::pin!(first)).is_ready());
    assert!(futures_util::poll!(&mut wait).is_pending());
    tokio::time::advance(WRITE_BEHIND_INTERVAL / 2).await;
    let later = inner.process_pending_changed.notified();
    assert!(reserve_pending(inner, 1));
    assert!(futures_util::poll!(std::pin::pin!(later)).is_pending());
    assert!(futures_util::poll!(&mut wait).is_pending());
    tokio::time::advance(WRITE_BEHIND_INTERVAL / 2).await;
    assert!(futures_util::poll!(&mut wait).is_ready());
}

#[test]
fn write_behind_deadline_rebases_after_a_slow_or_early_scan() {
    let origin = Instant::now();
    let scheduled = origin + WRITE_BEHIND_INTERVAL;
    let slow_completion = origin + WRITE_BEHIND_INTERVAL * 3;
    assert_eq!(
        rebase_write_behind_tick(scheduled, slow_completion),
        slow_completion + WRITE_BEHIND_INTERVAL
    );

    let early_notification = origin + WRITE_BEHIND_INTERVAL / 2;
    assert_eq!(
        rebase_write_behind_tick(scheduled, early_notification),
        early_notification + WRITE_BEHIND_INTERVAL
    );
}

#[tokio::test(start_paused = true)]
async fn pair_admission_makes_progress_without_timeout_at_full_capacity() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    let admission = SubmissionAdmission::new();
    let occupied = admission
        .slots
        .clone()
        .acquire_many_owned(u32::try_from(MAXIMUM_ACTIVE_SESSIONS).unwrap())
        .await
        .unwrap();
    let pairs: Vec<_> = (0..MAXIMUM_ACTIVE_SESSIONS)
        .map(|i| {
            (
                SessionId::new(format!("a-{i}")).unwrap(),
                SessionId::new(format!("z-{i}")).unwrap(),
            )
        })
        .collect();
    let mut waiting: Vec<_> = pairs
        .iter()
        .map(|(a, b)| {
            Box::pin(tokio::task::unconstrained(
                admission.acquire_pair(a, Some(b)),
            ))
        })
        .collect();
    let mut context = Context::from_waker(Waker::noop());
    for waiter in &mut waiting {
        assert!(waiter.as_mut().poll(&mut context).is_pending());
    }
    drop(occupied);
    for waiter in &mut waiting {
        assert!(
            matches!(waiter.as_mut().poll(&mut context), Poll::Ready(Ok(_))),
            "a whole operation must progress without its admission timeout"
        );
    }
    drop(waiting);
    assert_eq!(admission.slots.available_permits(), MAXIMUM_ACTIVE_SESSIONS);
}

#[tokio::test(start_paused = true)]
async fn pending_admission_is_bounded_and_dropped_waiters_remove_keys() {
    use std::future::Future;
    use std::task::{Context, Waker};
    let admission = SubmissionAdmission::new();
    let occupied = admission
        .slots
        .clone()
        .acquire_many_owned(u32::try_from(MAXIMUM_ACTIVE_SESSIONS).unwrap())
        .await
        .unwrap();
    let ids: Vec<_> = (0..MAXIMUM_PENDING_SUBMISSIONS)
        .map(|i| SessionId::new(format!("pending-{i}")).unwrap())
        .collect();
    let mut waiting: Vec<_> = ids
        .iter()
        .map(|id| Box::pin(tokio::task::unconstrained(admission.acquire(id))))
        .collect();
    let mut context = Context::from_waker(Waker::noop());
    for waiter in &mut waiting {
        assert!(waiter.as_mut().poll(&mut context).is_pending());
    }
    let excess = SessionId::new("excess").unwrap();
    assert!(matches!(
        admission.acquire(&excess).await,
        Err(TurnError::Capacity)
    ));
    assert!(!admission.sessions.lock().unwrap().contains_key(&excess));
    assert_eq!(
        admission.sessions.lock().unwrap().len(),
        MAXIMUM_PENDING_SUBMISSIONS
    );
    drop(waiting.pop());
    assert_eq!(admission.pending.available_permits(), 1);
    assert_eq!(
        admission.sessions.lock().unwrap().len(),
        MAXIMUM_PENDING_SUBMISSIONS - 1
    );
    drop(waiting);
    assert!(admission.sessions.lock().unwrap().is_empty());
    assert_eq!(
        admission.pending.available_permits(),
        MAXIMUM_PENDING_SUBMISSIONS
    );
    drop(occupied);
}

#[tokio::test(start_paused = true)]
async fn pair_admission_shares_one_deadline_and_deduplicates_keys() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    let admission = SubmissionAdmission::new();
    let a = SessionId::new("a").unwrap();
    let z = SessionId::new("z").unwrap();
    let held = admission.acquire(&z).await.unwrap();
    let occupied = admission
        .slots
        .clone()
        .acquire_many_owned(u32::try_from(MAXIMUM_ACTIVE_SESSIONS - 1).unwrap())
        .await
        .unwrap();
    let mut pair = Box::pin(tokio::task::unconstrained(
        admission.acquire_pair(&z, Some(&a)),
    ));
    let mut context = Context::from_waker(Waker::noop());
    assert!(pair.as_mut().poll(&mut context).is_pending());
    tokio::time::advance(
        DURABILITY_WAIT_TIMEOUT
            .checked_sub(Duration::from_secs(1))
            .unwrap(),
    )
    .await;
    // Keep capacity full while allowing the second keyed lock to advance.
    drop(held);
    let last = admission.slots.clone().try_acquire_owned().unwrap();
    assert!(pair.as_mut().poll(&mut context).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(matches!(
        pair.as_mut().poll(&mut context),
        Poll::Ready(Err(TurnError::Capacity))
    ));
    drop(pair);
    assert!(admission.sessions.lock().unwrap().is_empty());
    drop((last, occupied));
    let duplicate = admission.acquire_pair(&a, Some(&a)).await.unwrap();
    assert_eq!(
        admission.slots.available_permits(),
        MAXIMUM_ACTIVE_SESSIONS - 1
    );
    assert_eq!(admission.sessions.lock().unwrap().len(), 1);
    drop(duplicate);
    assert!(admission.sessions.lock().unwrap().is_empty());
}

#[test]
fn retired_submission_key_cannot_remove_its_replacement() {
    let admission = SubmissionAdmission::new();
    let id = SessionId::new("reused").unwrap();
    let old = admission.register(&id);
    let weak = Arc::downgrade(&old);
    let mut sessions = admission.sessions.lock().unwrap();
    let retired = std::thread::spawn(move || drop(old));
    // Last-owner Drop must now wait for our registry guard.
    while weak.strong_count() != 0 {
        std::thread::yield_now();
    }
    let replacement = Arc::new(SubmissionKey {
        id: id.clone(),
        mutex: Arc::new(AsyncMutex::new(false)),
        registry: Arc::downgrade(&admission.sessions),
        maintenance: Mutex::default(),
    });
    sessions.insert(id.clone(), Arc::downgrade(&replacement));
    drop(sessions);
    retired.join().unwrap();
    assert!(
        admission
            .sessions
            .lock()
            .unwrap()
            .get(&id)
            .unwrap()
            .ptr_eq(&Arc::downgrade(&replacement))
    );
    drop(replacement);
    assert!(admission.sessions.lock().unwrap().is_empty());
}

#[test]
fn store_admission_refusals_are_capacity_and_retryable_human_waits() {
    assert_eq!(
        turn_store_error(StoreError::ReadCapacity),
        TurnError::Capacity
    );
    assert_eq!(
        turn_store_error(StoreError::ValidationBusy),
        TurnError::Capacity
    );
    assert!(matches!(
        human_wait::WaitControlError::from(StoreError::ValidationBusy),
        human_wait::WaitControlError::StoreBusy
    ));
    assert!(matches!(
        human_wait::WaitControlError::from(StoreError::ReadCapacity),
        human_wait::WaitControlError::StoreBusy
    ));
}

#[tokio::test(start_paused = true)]
async fn store_capacity_flush_preserves_pending_bytes_and_io_failure_count() {
    let (kernel, header, pin) = session_fixture("busy-flush").await;
    let id = header.session_id().clone();
    let mut session = fresh_session(&kernel, header, pin);
    let first = accepted_fact(1, &TurnId::new("busy-turn").unwrap());
    push_pending(&kernel.inner, &mut session, first).unwrap();
    session.retry_failures = MAXIMUM_CONSECUTIVE_FLUSH_FAILURES - 1;
    session.flush_inflight = true;
    let bytes = session.pending_bytes;
    lock_state(&kernel.inner)
        .sessions
        .insert(id.clone(), session);
    let busy = |error| assert!(kernel.complete_flush(&id, Err(error)).is_none());
    for _ in 0..=MAXIMUM_CONSECUTIVE_FLUSH_FAILURES {
        busy(StoreError::ReadCapacity);
    }
    assert!(
        lock_state(&kernel.inner).sessions[&id]
            .permanent_flush_error
            .is_none()
    );
    assert_eq!(lock_state(&kernel.inner).sessions[&id].pending_bytes, bytes);
    tokio::time::advance(
        DURABILITY_WAIT_TIMEOUT
            .checked_sub(Duration::from_secs(1))
            .unwrap(),
    )
    .await;
    let (fact, bytes) = {
        let mut state = lock_state(&kernel.inner);
        let session = state.sessions.get_mut(&id).unwrap();
        assert!(session.creation.is_some());
        apply_committed_flush(
            session,
            AppendCommit { durable_seq: 1 },
            &kernel.inner.process_pending_bytes,
        );

        assert!(session.creation.is_none());
        assert_eq!(session.retry_failures, 0);
        assert_eq!(
            kernel.inner.process_pending_bytes.load(Ordering::Acquire),
            0
        );
        let fact = accepted_fact(2, &TurnId::new("busy-turn-2").unwrap());
        push_pending(&kernel.inner, session, fact.clone()).unwrap();
        session.retry_failures = MAXIMUM_CONSECUTIVE_FLUSH_FAILURES - 1;
        (fact, session.pending_bytes)
    };
    busy(StoreError::ValidationBusy);
    tokio::time::advance(Duration::from_secs(1)).await;
    busy(StoreError::ReadCapacity);
    assert!(
        lock_state(&kernel.inner).sessions[&id]
            .permanent_flush_error
            .is_none()
    );
    tokio::time::advance(
        DURABILITY_WAIT_TIMEOUT
            .checked_sub(Duration::from_secs(1))
            .unwrap(),
    )
    .await;
    busy(StoreError::ReadCapacity);
    {
        let mut state = lock_state(&kernel.inner);
        let session = state.sessions.remove(&id).unwrap();
        assert_eq!(session.pending.len(), 1);
        assert!(Arc::ptr_eq(&session.pending[0], &fact));
        assert_eq!(session.pending_bytes, bytes);
        assert_eq!(
            session.retry_failures,
            MAXIMUM_CONSECUTIVE_FLUSH_FAILURES - 1
        );
        assert!(
            session.permanent_flush_error.is_none(),
            "shared validation pressure must remain retryable after a minute"
        );
        assert_eq!(
            session.flush_status.borrow().permanent_error,
            session.permanent_flush_error
        );
        assert!(!session.flush_inflight);
        assert!(session.retry_not_before.is_some());
        kernel
            .inner
            .process_pending_bytes
            .fetch_sub(bytes, Ordering::AcqRel);
    }
    assert!(kernel.shutdown(kernel.start_workers()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn flush_io_retries_are_capped_then_stop_with_the_suffix_intact() {
    let (kernel, header, pin) = session_fixture("retry-io").await;
    let id = header.session_id().clone();
    let mut session = fresh_session(&kernel, header, pin);
    let fact = accepted_fact(1, &TurnId::new("first").unwrap());
    push_pending(&kernel.inner, &mut session, fact.clone()).unwrap();
    lock_state(&kernel.inner)
        .sessions
        .insert(id.clone(), session);
    let select = || {
        let mut state = lock_state(&kernel.inner);
        AgentKernel::prepare_flush_batch(&id, state.sessions.get_mut(&id).unwrap())
    };
    let fail = || {
        assert!(select().is_some());
        assert!(
            kernel
                .complete_flush(&id, Err(StoreError::Io("offline".into())))
                .is_none()
        );
        assert!(select().is_none());
    };
    for delay in [100, 200, 400, 800, 1600, 3200, 5000].map(Duration::from_millis) {
        fail();
        let deadline = Instant::now() + delay;
        assert_eq!(
            lock_state(&kernel.inner).sessions[&id].retry_not_before,
            Some(deadline)
        );
        tokio::time::advance(delay).await;
    }
    fail();
    tokio::time::advance(Duration::from_secs(10)).await;
    assert!(select().is_none());
    let state = lock_state(&kernel.inner);
    assert!(state.sessions[&id].permanent_flush_error.is_some());
    assert!(Arc::ptr_eq(&state.sessions[&id].pending[0], &fact));
}

async fn claimed_model_effect() -> (AgentKernel, TurnClaim, EffectId) {
    claimed_model_with_output(None).await
}

#[tokio::test]
async fn only_clones_of_the_live_issuance_can_act_for_its_owner() {
    let (kernel, claim, _) = claimed_model_effect().await;
    let (other, _, _) = claimed_model_effect().await;
    let caller = kernel.inner.claim_issuer.agent_caller(&claim).unwrap();
    let lease = kernel
        .admit_agent_mutation(&caller, &CancellationToken::new())
        .unwrap();
    lease.validate(&kernel, &caller).unwrap();
    let mut step = claim.clone();
    kernel
        .inner
        .claim_issuer
        .set_working_directory(
            &mut step,
            Some(Arc::new(claim.header().coordinates().clone())),
        )
        .unwrap();
    assert!(step.directory_override().is_some());
    assert!(claim.directory_override().is_none());
    assert!(lock_state(&kernel.inner).validate_claim(&step).is_ok());
    for issuer in [&kernel.inner.claim_issuer, &other.inner.claim_issuer] {
        let reissued = issuer.issue(
            claim.executor_id().into(),
            claim.claim_id(),
            claim.session_id().clone(),
            claim.turn_id().clone(),
            claim.shared_header(),
            claim.accepted_at_ms(),
            claim.accepted_seq(),
            claim.live_seq(),
        );
        let substitute = issuer.agent_caller(&reissued).unwrap();
        assert!(matches!(
            lock_state(&kernel.inner).validate_claim(&reissued),
            Err(TurnError::StaleClaim)
        ));
        assert!(matches!(
            lease.validate(&kernel, &substitute),
            Err(TurnError::StaleClaim)
        ));
    }
    assert!(matches!(
        other.validate_issued_claim(&claim),
        Err(TurnError::StaleClaim)
    ));
    assert!(matches!(
        other
            .inner
            .claim_issuer
            .bind_execution(step, None, None, false),
        Err(TurnError::StaleClaim)
    ));
}

#[tokio::test]
async fn live_issuance_still_requires_current_registration_acceptance_and_header() {
    let (kernel, claim, _) = claimed_model_effect().await;
    let mut state = lock_state(&kernel.inner);
    let assert_rejected = |state: &KernelState| {
        assert!(matches!(
            state.validate_claim(&claim),
            Err(TurnError::StaleClaim)
        ));
    };
    let registered = state.executors[claim.executor_id()];
    *state.executors.get_mut(claim.executor_id()).unwrap() = registered + 1;
    assert_rejected(&state);
    *state.executors.get_mut(claim.executor_id()).unwrap() = registered;
    claimed_turn_mut(&mut state, &claim).accepted_seq += 1;
    assert_rejected(&state);
    claimed_turn_mut(&mut state, &claim).accepted_seq = claim.accepted_seq();
    state.sessions.get_mut(claim.session_id()).unwrap().header = Arc::new(claim.header().clone());
    assert_rejected(&state);
    state.sessions.get_mut(claim.session_id()).unwrap().header = claim.shared_header();
    assert!(state.validate_claim(&claim).is_ok());
}

async fn claimed_model_with_output(
    output: Option<rsi_agent_session_protocol::InitialOutputContract>,
) -> (AgentKernel, TurnClaim, EffectId) {
    use rsi_agent_session_protocol::{ModelEventPurpose, StepId};
    let (kernel, header, pin) = session_fixture("live-fence-session").await;
    let header = header.with_spawn_bindings(None, None, output).unwrap();
    let session_id = header.session_id().clone();
    let turn_id = TurnId::new("turn-live").unwrap();
    let effect_id = EffectId::new("effect-live").unwrap();
    let step_id = StepId::new("step-1").unwrap();
    let executor_id = "exec-live";
    let registration_id = 1_u64;
    let claim_id = 7_u64;
    let header = Arc::new(header);
    let claim = kernel.inner.claim_issuer.issue(
        executor_id.into(),
        claim_id,
        session_id.clone(),
        turn_id.clone(),
        header.clone(),
        1,
        1,
        1,
    );
    let effect_fence = Arc::new(AtomicBool::new(true));
    let mut turn = TurnControl::new(1, 1);
    turn.output_contract = header
        .initial_output()
        .map(|output| output.contract.clone());
    turn.current_step = Some(step_id);
    turn.claim = Some(ClaimOwner {
        background: std::sync::OnceLock::default(),
        jobs: None,
        identity: claim.identity().clone(),
        registration: registration_id,
        mutations: Arc::default(),
        tree_lane: Arc::new(TreeClaimLane {
            pool: Arc::new(Semaphore::new(1)),
            permit: Mutex::new(None),
        }),
    });
    turn.effects.insert(
        effect_id.clone(),
        ActiveEffect::Model {
            purpose: ModelEventPurpose::Conversation,
            started: true,
            started_fence: Some(effect_fence),
        },
    );
    {
        let mut state = lock_state(&kernel.inner);
        state.executors.insert(executor_id.into(), registration_id);
        let mut session = SessionRuntime::new(
            Arc::clone(&header),
            pin,
            1,
            kernel.inner.submission_admission.register(&session_id),
        );
        session.turns.insert(turn_id, turn);
        state.sessions.insert(session_id, session);
    }

    (kernel, claim, effect_id)
}

#[tokio::test]
async fn write_behind_stops_at_the_first_terminal_and_before_the_next_overflow() {
    let (kernel, header, pin) = session_fixture("write-behind").await;
    let id = header.session_id().clone();
    let mut session = fresh_session(&kernel, header, pin);
    let turn_id = TurnId::new("first").unwrap();
    let first = accepted_fact(1, &turn_id);
    let terminal = SessionFact::new(
        2,
        2,
        SessionFactBody::TurnTerminal {
            turn_id,
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    for fact in [
        first,
        Arc::new(terminal),
        accepted_fact(3, &TurnId::new("next").unwrap()),
    ] {
        push_pending(&kernel.inner, &mut session, fact).unwrap();
    }
    let first = AgentKernel::prepare_flush_batch(&id, &mut session).unwrap();
    assert_eq!(first.batch.facts.len(), 2);
    assert!(is_terminal_fact(&first.batch.facts[1]));
    assert!(first.batch.header.is_some());
    assert_eq!(first.baseline.len(), 1);
    for seq in 4..=MAXIMUM_STORE_BATCH_FACTS as u64 + 3 {
        let fact = accepted_fact(seq, &TurnId::new(format!("turn-{seq}")).unwrap());
        push_pending(&kernel.inner, &mut session, fact).unwrap();
    }
    assert!(AgentKernel::prepare_flush_batch(&id, &mut session).is_none());
    lock_state(&kernel.inner)
        .sessions
        .insert(id.clone(), session);
    #[cfg(feature = "parity-counters")]
    let start = rsi_counters::snapshot(false);
    let full = kernel
        .complete_flush(&id, Ok(AppendCommit { durable_seq: 2 }))
        .unwrap();
    assert_eq!(full.batch.expected_seq, 2);
    assert!(full.batch.header.is_none() && full.baseline.is_empty());
    assert_eq!(full.batch.facts.len(), MAXIMUM_STORE_BATCH_FACTS);
    #[cfg(feature = "parity-counters")]
    {
        let budget = rsi_counters::Category::Budgets as usize;
        // A concurrent test can add observations. The refused Fact still counts.
        assert!(
            rsi_counters::snapshot(false)[budget] - start[budget]
                > MAXIMUM_STORE_BATCH_FACTS as u64
        );
    }
    let durable_seq = full.batch.facts.last().unwrap().seq();
    let tail = kernel
        .complete_flush(&id, Ok(AppendCommit { durable_seq }))
        .unwrap();
    assert_eq!(tail.batch.expected_seq, durable_seq);
    assert_eq!(tail.batch.facts.len(), 1);
    let durable_seq = tail.batch.facts[0].seq();
    assert!(
        kernel
            .complete_flush(&id, Ok(AppendCommit { durable_seq }))
            .is_none()
    );
}

#[tokio::test]
async fn fact_only_flush_publishes_the_resident_receipt_before_history_wakes() {
    let (kernel, header, pin) = session_fixture("history").await;
    let id = header.session_id().clone();
    let workers = kernel.start_workers();
    let _executor = TurnExecution::register(&kernel, "history-executor".into()).unwrap();
    let turn = TurnId::new("running").unwrap();
    kernel
        .submit(SubmitTurn {
            session: SubmitSession::Fresh(PreparedFreshSession::new(header, pin).unwrap()),
            turn_id: turn.clone(),
            text: "work".into(),
            model: None,
            sandbox: None,
            reasoning_effort: None,
        })
        .await
        .unwrap();
    let claim = kernel
        .claim("history-executor", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let cancellation = kernel.cancellation(&claim).unwrap();
    let idle = kernel.inner.claim_changed.notified();
    let status = lock_state(&kernel.inner).sessions[&id]
        .flush_status
        .subscribe();
    let revision = kernel.inner.session_changes.revision().unwrap().number;
    let mut waiter = status.clone();
    let mut receipt = std::pin::pin!(waiter.changed());
    let activity = sample_at_wake(receipt.as_mut(), {
        let kernel = kernel.clone();
        move || kernel.inner.session_changes.revision().unwrap().number
    });
    let mut history = kernel.inner.session_changes.session(&id);
    let mut changed = std::pin::pin!(history.changed());
    let reader = sample_at_wake(changed.as_mut(), move || status.borrow().durable_seq);
    assert!(kernel.cancel(&id, &turn, None).await.unwrap().accepted);
    receipt.await.unwrap();
    changed.await;
    assert_eq!(activity.seen.load(Ordering::Relaxed), revision + 1);
    assert_eq!(reader.seen.load(Ordering::Relaxed), 2);
    assert!(cancellation.is_cancelled());
    assert!(idle.now_or_never().is_none(), "woke an idle claim waiter");
    assert!(lock_state(&kernel.inner).claim_queue.is_empty());
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn flush_releases_and_cancels_only_the_committed_prefix() {
    let (kernel, claim, _) = claimed_model_effect().await;
    let mut state = lock_state(&kernel.inner);
    let session = state.sessions.get_mut(claim.session_id()).unwrap();
    let next = TurnId::new("second").unwrap();
    let bodies = [
        SessionFactBody::CancelRequested {
            turn_id: claim.turn_id().clone(),
            reason: None,
        },
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: next.clone(),
            text: "next".into(),
            model: None,
            sandbox: rsi_sandbox::SandboxMode::ReadOnly,
            require_approval: false,
        },
        SessionFactBody::CancelRequested {
            turn_id: next.clone(),
            reason: None,
        },
    ];
    session.turns.insert(next.clone(), TurnControl::new(3, 3));
    let pending = &kernel.inner.process_pending_bytes;
    let unrelated = 11;
    assert!(reserve_pending(&kernel.inner, unrelated));
    for body in bodies {
        let fact = next_fact(&kernel.inner, session, body).unwrap();
        push_pending(&kernel.inner, session, fact).unwrap();
    }
    let retained = session.pending.back().unwrap().encoded_len();
    apply_committed_flush(session, AppendCommit { durable_seq: 3 }, pending);
    assert!(session.turns[claim.turn_id()].cancellation().is_cancelled());
    assert!(!session.turns[&next].cancellation().is_cancelled());
    assert_eq!(session.pending.len(), 1);
    assert_eq!(session.pending_bytes, retained);
    assert_eq!(pending.load(Ordering::Acquire), unrelated + retained);
    apply_committed_flush(session, AppendCommit { durable_seq: 4 }, pending);
    assert!(session.turns[&next].cancellation().is_cancelled());
    assert_eq!(session.pending_bytes, 0);
    assert_eq!(pending.load(Ordering::Acquire), unrelated);
}

fn claimed_turn_mut<'a>(state: &'a mut KernelState, claim: &TurnClaim) -> &'a mut TurnControl {
    state
        .sessions
        .get_mut(claim.session_id())
        .unwrap()
        .turns
        .get_mut(claim.turn_id())
        .unwrap()
}

#[tokio::test]
async fn staged_facts_keep_claim_resources_selected_after_the_snapshot() {
    use rsi_agent_session_protocol::{InitialOutputContract, OutputContract};

    let output = InitialOutputContract {
        message_id: MessageId::new("report").unwrap(),
        contract: OutputContract::new(serde_json::json!({"type":"object"})).unwrap(),
    };
    let (kernel, claim, _) = claimed_model_with_output(Some(output)).await;
    let staged = {
        let state = lock_state(&kernel.inner);
        clone_turn_control(&state.sessions[claim.session_id()].turns[claim.turn_id()])
    };
    let first = kernel.composition(&claim).unwrap();
    assert!(first.output_contract().is_some());
    let background = Arc::new(kernel.background_jobs(&claim).unwrap());
    let cancellation = kernel.cancellation(&claim).unwrap();
    cancellation.cancel();
    {
        let mut state = lock_state(&kernel.inner);
        let turn = claimed_turn_mut(&mut state, &claim);
        turn.claim
            .as_ref()
            .unwrap()
            .background
            .set(Ok(background.clone()))
            .unwrap();
        install_staged_turn(turn, staged);
        assert_eq!(turn.cancellation(), &cancellation);
        assert!(turn.cancellation().is_cancelled());
        let retained = turn.claim.as_ref().unwrap().background.get().unwrap();
        assert!(Arc::ptr_eq(&background, retained.as_ref().unwrap()));
    }
    let next = kernel.composition(&claim).unwrap();
    assert!(Arc::ptr_eq(&first.tools(), &next.tools()));
}

#[tokio::test]
async fn live_model_publish_is_lock_free_survives_speculative_drop_and_stops_on_settlement_or_retire()
 {
    use rsi_agent_session_protocol::{ModelAttemptLog, ModelAttemptPrefix, ModelEventPurpose};
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};

    let (kernel, claim, effect_id) = claimed_model_effect().await;
    let session_id = claim.session_id();
    let turn_id = claim.turn_id();
    let open_lease = || {
        let mut lease = model_live::open(
            &kernel,
            &claim,
            effect_id.clone(),
            ModelEventPurpose::Conversation,
        )
        .unwrap();
        lease.started().unwrap();
        lease
    };
    let mut lease = open_lease();

    // Holding the global KernelState lock while calling publish() proves publish() is lock-free.
    let prefix = ModelAttemptPrefix::default();
    {
        let _state = lock_state(&kernel.inner);
        lease.publish(prefix.clone()).unwrap();
    }

    // Speculative TurnControl clone settling the model and being dropped must NOT trip fences.
    let settled = SessionFactBody::ModelAttemptSettled {
        turn_id: turn_id.clone(),
        effect_id: effect_id.clone(),
        purpose: ModelEventPurpose::Conversation,
        attempt: ModelAttemptLog::from_events(
            [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("hi".into()),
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
        .unwrap(),
    };
    let mut speculative = {
        let state = lock_state(&kernel.inner);
        clone_turn_control(&state.sessions[session_id].turns[turn_id])
    };
    turn_state::apply_executor_body(&mut speculative, &settled, 2).unwrap();
    drop(speculative);
    lease.publish(prefix.clone()).unwrap();

    // Authoritative installation of the settled turn immediately invalidates the started effect fence.
    {
        let mut state = lock_state(&kernel.inner);
        let turn = claimed_turn_mut(&mut state, &claim);
        let mut staged = clone_turn_control(turn);
        turn_state::apply_executor_body(&mut staged, &settled, 2).unwrap();
        install_staged_turn(turn, staged);
    }
    assert!(matches!(
        lease.publish(prefix.clone()),
        Err(TurnError::Invalid(_))
    ));

    // Retiring the claim also flips the claim fence immediately.
    {
        let mut state = lock_state(&kernel.inner);
        let turn = claimed_turn_mut(&mut state, &claim);
        turn.effects.insert(
            effect_id.clone(),
            ActiveEffect::Model {
                purpose: ModelEventPurpose::Conversation,
                started: true,
                started_fence: Some(Arc::new(AtomicBool::new(true))),
            },
        );
    }
    drop(lease);
    let mut lease2 = open_lease();
    // An abandoned drain replaces mutation admission while preserving
    // the same claim, including already-started live publishers.
    drop(kernel.drain_agent_mutations(&claim).await.unwrap());
    lease2.publish(prefix.clone()).unwrap();
    {
        let mut state = lock_state(&kernel.inner);
        let turn = claimed_turn_mut(&mut state, &claim);
        turn_state::retire_claim(turn);
    }
    assert!(matches!(lease2.publish(prefix), Err(TurnError::StaleClaim)));
    assert!(kernel.shutdown(kernel.start_workers()).await.is_ok());
}

#[path = "maintenance_tests.rs"]
mod maintenance;
