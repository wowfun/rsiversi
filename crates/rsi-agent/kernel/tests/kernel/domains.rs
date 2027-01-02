use super::*;
use rsi_agent_composition_protocol::{DomainCatalog, DomainDefinition, DomainHandle};
use rsi_agent_session_protocol::{DomainIdentity, DomainRevision, MessageDelivery};
use rsi_agent_turn_protocol::SessionProjections;

#[derive(Debug)]
struct DomainComposition {
    pin: AgentCompositionPin,
}

#[async_trait]
impl AgentComposition for DomainComposition {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        Ok(self.pin.preset_id().clone())
    }
    async fn pin(
        &self,
        preset: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        assert_eq!(preset, self.pin.preset_id());
        Ok(self.pin.clone())
    }
}

fn domain_composition() -> (Arc<DomainComposition>, DomainHandle<bool>) {
    let definition = DomainDefinition::new(
        DomainIdentity::new("fixture.plan", 1).unwrap(),
        &false,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let catalog = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = catalog.bind(&definition).unwrap();
    (composition_with_domains(catalog), handle)
}

fn composition_with_domains(catalog: DomainCatalog) -> Arc<DomainComposition> {
    let pin = AgentCompositionPin::new(
        AgentPresetId::new("test-agent").unwrap(),
        "a".repeat(64),
        Arc::new(SourceOnlyTools),
        Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
        catalog,
        rsi_agent_composition_protocol::ContributionCatalog::default(),
        Arc::new(()),
    )
    .unwrap();
    Arc::new(DomainComposition { pin })
}

#[tokio::test]
async fn cold_wake_uses_its_admitted_permission_selection_for_the_turn_sandbox() {
    use rsi_agent_session_protocol::SessionPermission;

    let definition = DomainDefinition::new(
        DomainIdentity::new(SessionPermission::DOMAIN, SessionPermission::VERSION).unwrap(),
        &serde_json::json!({"selection": SessionPermission::standard("read-only").unwrap()}),
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let composition =
        composition_with_domains(DomainCatalog::new([definition.registration()]).unwrap());
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition.clone(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    let prepared = AgentSessionDraft::new(header("permission-wake"), composition)
        .await
        .unwrap()
        .into_fresh();
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(prepared),
            message: mailbox_message("permission-wake"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _lease = kernel.register("permission-executor".into()).unwrap();
    store.selected_domain_reads.store(0, Ordering::SeqCst);
    let claim = kernel
        .claim("permission-executor", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        claim.header().settings().sandbox(),
        SandboxMode::WorkspaceWrite
    );
    assert!(matches!(
        kernel.read_facts(&claim, 0, 1).await.unwrap().facts[0].body(),
        SessionFactBody::MessageTurnAccepted {
            sandbox: SandboxMode::ReadOnly,
            ..
        }
    ));
    assert_eq!(store.selected_domain_reads.load(Ordering::SeqCst), 0);
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(workers).await.unwrap();
}

struct DomainRun {
    kernel: AgentKernel,
    workers: rsi_agent_kernel::KernelWorkers,
    lease: rsi_agent_turn_protocol::ExecutorLease,
    claim: rsi_agent_turn_protocol::TurnClaim,
    handle: DomainHandle<bool>,
}

#[tokio::test]
async fn domain_mutation_cannot_forge_executor_owned_model_settlement() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    tool_origin::prepare_claimed_inputs(&run.kernel, &run.claim).await;
    let mut bodies = super::model_attempts::source_bodies(run.claim.turn_id());
    let recovery = bodies.pop().unwrap();
    for body in bodies {
        super::tool_origin::flush_bodies(&run.kernel, &run.claim, vec![body]).await;
    }
    let before = store.read_watermarks(run.claim.session_id()).await.unwrap();
    let result = run
        .kernel
        .commit_domains(
            &run.claim,
            run.mutation("stolen-recovery", 1, true, vec![recovery.clone()]),
        )
        .await;
    assert!(matches!(result, Err(TurnError::Invalid(_))), "{result:?}");
    assert_eq!(
        store.read_watermarks(run.claim.session_id()).await.unwrap(),
        before
    );
    assert_eq!(
        run.kernel
            .domain_states(run.claim.session_id())
            .await
            .unwrap()[0]
            .revision,
        DomainRevision::new(1)
    );
    super::tool_origin::flush_bodies(&run.kernel, &run.claim, vec![recovery]).await;
    run.stop().await;
}

#[tokio::test]
async fn domain_mutation_cannot_forge_kernel_owned_supersession() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    super::tool_origin::publish_model_source(&run.kernel, &run.claim, "call", "read", &snapshot())
        .await;
    let before = store.read_watermarks(run.claim.session_id()).await.unwrap();
    let result = run
        .kernel
        .commit_domains(
            &run.claim,
            run.mutation(
                "forged-supersession",
                1,
                true,
                vec![SessionFactBody::ToolCallsSuperseded {
                    turn_id: run.claim.turn_id().clone(),
                    source_model_effect_id: EffectId::new("source-model").unwrap(),
                }],
            ),
        )
        .await;
    assert!(matches!(result, Err(TurnError::Invalid(_))), "{result:?}");
    assert_eq!(
        store.read_watermarks(run.claim.session_id()).await.unwrap(),
        before
    );
    run.kernel.shutdown(run.workers).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One settlement identity spans injected failures and cancellation.
async fn tool_result_and_domain_settle_together_across_faults_and_cancellation() {
    for mode in ["before", "after", "unknown", "cancelled"] {
        let memory = Arc::new(MemoryStore::new());
        let store = Arc::new(FactReadRaceStore::new(memory.clone()));
        let run = DomainRun::start(store.clone()).await;
        let caller = control_tool_caller(&run.kernel, &run.claim).await;
        let result = SessionFactBody::ToolResult {
            turn_id: run.claim.turn_id().clone(),
            effect_id: caller.tool_effect_id().unwrap().clone(),
            identity: ToolResultIdentity::new(
                "fixture",
                "fixture-control-tool",
                "fixture-call",
                "a".repeat(64),
            )
            .unwrap(),
            result: rsi_tools_protocol::ToolResult::new(
                serde_json::json!({"settled":true}),
                vec![],
                false,
            )
            .unwrap()
            .into(),
            conclusion: None,
        };
        if mode == "cancelled" {
            run.kernel
                .cancel(run.claim.session_id(), run.claim.turn_id(), None)
                .await
                .unwrap();
            let mut guarded = run.mutation("cancelled-review", 1, true, vec![result.clone()]);
            guarded.require_uncancelled_turn = true;
            assert!(matches!(
                run.kernel.commit_domains(&run.claim, guarded).await,
                Err(TurnError::Cancelled)
            ));
            assert!(
                run.kernel
                    .domain_request(
                        run.claim.session_id(),
                        &rsi_agent_session_protocol::DomainRequestId::new("cancelled-review")
                            .unwrap()
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                run.kernel
                    .tool_settlement_domains(&run.claim, caller.tool_invocation().unwrap())
                    .await
                    .is_ok()
            );
            assert!(
                run.kernel
                    .commit_domains(&run.claim, run.mutation("unrelated", 1, true, vec![]))
                    .await
                    .is_err()
            );
            let mut forged = result.clone();
            let SessionFactBody::ToolResult { effect_id, .. } = &mut forged else {
                unreachable!()
            };
            *effect_id = EffectId::new("not-an-authenticated-started-tool").unwrap();
            assert!(
                run.kernel
                    .commit_domains(
                        &run.claim,
                        run.mutation("forged-settlement", 1, true, vec![forged])
                    )
                    .await
                    .is_err()
            );
            assert!(
                run.kernel
                    .domain_request(
                        run.claim.session_id(),
                        &rsi_agent_session_protocol::DomainRequestId::new("forged-settlement")
                            .unwrap()
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        if mode == "before" {
            memory.fail_next_appends(1);
            assert!(matches!(
                run.kernel
                    .commit_domains(
                        &run.claim,
                        run.mutation("tool-result", 1, true, vec![result.clone()])
                    )
                    .await,
                Err(TurnError::Store(_))
            ));
            let state = run
                .kernel
                .domain_states(run.claim.session_id())
                .await
                .unwrap();
            assert!(!run.handle.decode(&state[0].snapshot).unwrap());
            assert!(
                !memory
                    .read_facts(
                        run.claim.session_id(),
                        0,
                        32,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap()
                    .facts
                    .iter()
                    .any(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
            );
        }
        if mode == "after" || mode == "unknown" {
            store.fail_domain_after_apply.store(true, Ordering::Release);
        }
        if mode == "unknown" {
            store
                .fail_domain_lookup_after_apply
                .store(true, Ordering::Release);
        }
        let settled = run
            .kernel
            .commit_domains(
                &run.claim,
                run.mutation("tool-result", 1, true, vec![result.clone()]),
            )
            .await;
        if mode == "unknown" {
            assert!(matches!(
                settled,
                Err(TurnError::DomainOutcomeUnknown { .. })
            ));
            store.domain_lookup_fails.store(false, Ordering::Release);
        } else {
            let receipt = settled.unwrap();
            assert_eq!(
                run.kernel
                    .commit_domains(
                        &run.claim,
                        run.mutation("tool-result", 1, true, vec![result])
                    )
                    .await
                    .unwrap(),
                receipt
            );
            assert!(
                run.kernel
                    .tool_caller(&run.claim, caller.tool_invocation().unwrap())
                    .is_err()
            );
        }
        let receipt = run
            .kernel
            .domain_request(
                run.claim.session_id(),
                &rsi_agent_session_protocol::DomainRequestId::new("tool-result").unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        let span = receipt.commit().fact_span().unwrap();
        assert_eq!(span.count(), 1);
        let facts = memory
            .read_facts(
                run.claim.session_id(),
                0,
                32,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap()
            .facts;
        assert_eq!(
            facts
                .iter()
                .filter(|fact| matches!(fact.body(), SessionFactBody::ToolResult { .. }))
                .count(),
            1
        );
        assert!(facts.iter().any(|fact| fact.seq() == span.first_seq()
            && matches!(fact.body(), SessionFactBody::ToolResult { .. })));
        let state = memory
            .read_domain_states(run.claim.session_id(), None, None)
            .await
            .unwrap();
        assert_eq!(state.states[0].head.revision, DomainRevision::new(2));
        assert!(run.handle.decode(&state.states[0].snapshot).unwrap());
        if mode == "unknown" {
            drop(run.lease);
            assert!(run.kernel.shutdown(run.workers).await.is_err());
        } else {
            run.stop().await;
        }
    }
}

#[tokio::test]
async fn request_step_flushes_one_step_and_only_reads_the_requested_domain() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let run = DomainRun::start(store.clone()).await;
    let reads = store.projection_reads.load(Ordering::SeqCst);
    let selected = store.selected_domain_reads.load(Ordering::SeqCst);
    let (step, state) = run
        .kernel
        .request_step(&run.claim, None, Vec::new(), CancellationToken::new())
        .await
        .unwrap();
    assert!(state.is_none());
    assert_eq!(store.projection_reads.load(Ordering::SeqCst), reads);
    let facts = store
        .inner
        .read_facts(
            run.claim.session_id(),
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(
        matches!(facts.facts.last().unwrap().body(), SessionFactBody::StepStarted { step_id, .. } if step_id == &step)
    );

    let (same, state) = run
        .kernel
        .request_step(
            &run.claim,
            Some("fixture.plan"),
            Vec::new(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(same, step);
    assert_eq!(state.unwrap().snapshot.identity().id(), "fixture.plan");
    let (_, absent) = run
        .kernel
        .request_step(
            &run.claim,
            Some("fixture.absent"),
            Vec::new(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(absent.is_none());
    assert_eq!(store.projection_reads.load(Ordering::SeqCst), reads + 2);
    assert_eq!(
        store.selected_domain_reads.load(Ordering::SeqCst),
        selected + 2
    );

    let message = rsi_tools_protocol::ToolContextMessage {
        id: "post-tool".into(),
        source: serde_json::json!({"kind":"tool-hook"}),
        text: vec!["first block".into(), "second block".into()],
    };
    let settled = rsi_agent_session_protocol::SettledToolContext {
        session: run.claim.session_id().clone(),
        effect: EffectId::new("settled-effect").unwrap(),
        ordinal: 0,
        message,
    };
    let context = run
        .kernel
        .contribution_context(&run.claim, vec![settled], CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(context.step_id, step);
    let page = context
        .facts
        .read(facts.facts.last().unwrap().seq(), 2)
        .await
        .unwrap();
    assert_eq!(page.through_seq, context.horizon.fact_seq);
    let [claim] = page.facts.as_slice() else {
        panic!("expected one newly claimed input")
    };
    assert!(
        matches!(claim.body(), SessionFactBody::ToolContextsClaimed { step_id, messages, .. }
        if step_id == &step && matches!(messages.as_slice(), [input]
            if input.message.id == "post-tool" && input.message.text.len() == 2))
    );
    assert_eq!(context.domains.len(), 1);
    assert_eq!(store.projection_reads.load(Ordering::SeqCst), reads + 3);
    assert_eq!(
        store.selected_domain_reads.load(Ordering::SeqCst),
        selected + 2
    );
    run.stop().await;
}

#[tokio::test]
async fn contribution_snapshot_freezes_both_watermarks_and_revokes_its_reader() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store).await;
    let scope = CancellationToken::new();
    let context = run
        .kernel
        .contribution_context(&run.claim, Vec::new(), scope.clone())
        .await
        .unwrap();
    assert_eq!(context.horizon.control_seq, 1);
    assert_eq!(context.domains.len(), 1);
    assert_eq!(context.domains[0].revision, DomainRevision::new(1));
    assert_eq!(
        context.domains[0].snapshot.state().value(),
        &serde_json::json!(false)
    );
    let before = context.facts.read(0, 16).await.unwrap();
    assert_eq!(before.through_seq, context.horizon.fact_seq);
    assert!(matches!(
        before.facts.last().unwrap().body(),
        SessionFactBody::StepStarted { .. }
    ));
    let mutation = rsi_agent_turn_protocol::DomainMutation {
        guards: vec![],
        require_uncancelled_turn: false,
        request_id: rsi_agent_session_protocol::DomainRequestId::new("after-snapshot").unwrap(),
        proposals: vec![run.handle.propose(DomainRevision::new(1), &true).unwrap()],
        facts: vec![SessionFactBody::InputMessageClaimed {
            turn_id: run.claim.turn_id().clone(),
            step_id: context.step_id.clone(),
            source: rsi_agent_session_protocol::InputMessageSource::PluginContext {
                tool: None,
                contribution_id: rsi_agent_session_protocol::ContributionId::new("fixture.context")
                    .unwrap(),
            },
            content: vec![AgentMessageContent::Text {
                text: "later input".into(),
            }],
        }],
    };
    run.kernel
        .commit_domains(&run.claim, mutation)
        .await
        .unwrap();
    assert_eq!(context.facts.read(0, 16).await.unwrap().facts, before.facts);
    assert!(
        context
            .facts
            .read(context.horizon.fact_seq + 1, 1)
            .await
            .is_err()
    );
    assert!(context.facts.read(0, 0).await.is_err());
    scope.cancel();
    assert!(context.facts.read(0, 1).await.is_err());
    run.kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(run.lease);
    run.kernel.shutdown(run.workers).await.unwrap();
}

impl DomainRun {
    async fn start(store: Arc<dyn SessionStore>) -> Self {
        Self::start_with_clock(store, Arc::new(FixedClock)).await
    }
    async fn start_with_clock(store: Arc<dyn SessionStore>, clock: Arc<dyn Clock>) -> Self {
        let (composition, handle) = domain_composition();
        let header = SessionHeader::new_local(
            SessionId::new("domain-exec").unwrap(),
            42,
            "/workspace",
            AgentPresetId::new("test-agent").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "system",
                ModelRef::new("deployment", "model").unwrap(),
                SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let initial = PreparedFreshSession::new(header, composition.pin.clone()).unwrap();
        let kernel = AgentKernel::recover_with_clock(store, composition, clock)
            .await
            .unwrap();
        let workers = kernel.start_workers();
        kernel
            .submit(SubmitTurn {
                reasoning_effort: None,
                session: SubmitSession::Fresh(initial),
                turn_id: TurnId::new("domain-turn").unwrap(),
                text: "work".into(),
                model: None,
                sandbox: None,
            })
            .await
            .unwrap();
        let lease = kernel.register("domain-worker".into()).unwrap();
        let claim = kernel
            .claim("domain-worker", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        Self {
            kernel,
            workers,
            lease,
            claim,
            handle,
        }
    }
    fn mutation(
        &self,
        request: &str,
        revision: u64,
        state: bool,
        facts: Vec<SessionFactBody>,
    ) -> rsi_agent_turn_protocol::DomainMutation {
        rsi_agent_turn_protocol::DomainMutation {
            guards: vec![],
            require_uncancelled_turn: false,
            request_id: rsi_agent_session_protocol::DomainRequestId::new(request).unwrap(),
            proposals: vec![
                self.handle
                    .propose(DomainRevision::new(revision), &state)
                    .unwrap(),
            ],
            facts,
        }
    }
    fn step(&self, id: &str) -> SessionFactBody {
        SessionFactBody::StepStarted {
            turn_id: self.claim.turn_id().clone(),
            step_id: StepId::new(id).unwrap(),
        }
    }
    async fn stop(self) {
        drop(self.lease);
        self.kernel.shutdown(self.workers).await.unwrap();
    }
}

#[tokio::test]
async fn mixed_domain_mutations_bind_facts_revisions_generation_and_precommit_failure() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    let revision = run.kernel.activity_revision().unwrap().number;
    let first = run
        .kernel
        .commit_domains(
            &run.claim,
            run.mutation("first", 1, true, vec![run.step("initial")]),
        )
        .await
        .unwrap();
    assert_eq!(run.kernel.activity_revision().unwrap().number, revision + 1);
    assert_eq!(first.receipt.control_seq(), 2);
    assert_eq!(first.receipt.commit().fact_span().unwrap().first_seq(), 2);
    assert_eq!(first.facts.len(), 1);
    assert_eq!(first.facts[0].seq(), 2);
    assert_eq!(first.facts[0].body(), &run.step("initial"));
    assert_eq!(
        first.receipt.commit().source(),
        &rsi_agent_session_protocol::DomainMutationSource::Turn {
            turn_id: run.claim.turn_id().clone()
        }
    );
    assert_eq!(
        run.kernel
            .commit_domains(
                &run.claim,
                run.mutation("first", 1, true, vec![run.step("initial")])
            )
            .await
            .unwrap(),
        first
    );
    assert!(matches!(
        run.kernel
            .commit_domains(
                &run.claim,
                run.mutation("first", 1, true, vec![run.step("changed")])
            )
            .await,
        Err(TurnError::DomainRequestConflict { .. })
    ));
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, run.mutation("stale", 1, false, vec![]))
            .await,
        Err(TurnError::DomainRevisionConflict { .. })
    ));
    let (_, foreign) = domain_composition();
    let mut wrong_generation = run.mutation("foreign", 2, false, vec![]);
    wrong_generation.proposals = vec![foreign.propose(DomainRevision::new(2), &false).unwrap()];
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, wrong_generation)
            .await,
        Err(TurnError::Composition(_))
    ));
    store.fail_next_appends(1);
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, run.mutation("second", 2, false, vec![]))
            .await,
        Err(TurnError::Store(_))
    ));
    let state = run
        .kernel
        .domain_states(run.claim.session_id())
        .await
        .unwrap();
    assert_eq!(state[0].revision, DomainRevision::new(2));
    assert!(run.handle.decode(&state[0].snapshot).unwrap());
    assert!(
        run.kernel
            .domain_request(
                run.claim.session_id(),
                &rsi_agent_session_protocol::DomainRequestId::new("second").unwrap()
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(run.kernel.activity_revision().unwrap().number, revision + 1);
    let second = run
        .kernel
        .commit_domains(&run.claim, run.mutation("second", 2, false, vec![]))
        .await
        .unwrap();
    assert_eq!(run.kernel.activity_revision().unwrap().number, revision + 2);
    assert_eq!(second.receipt.control_seq(), 3);
    assert!(second.facts.is_empty());
    let usage = store
        .read_turn_domain_usage(run.claim.session_id(), run.claim.turn_id())
        .await
        .unwrap();
    assert_eq!(
        (
            usage.records,
            usage.durable_fact_seq,
            usage.durable_control_seq
        ),
        (2, 2, 3)
    );
    run.stop().await;
}

#[tokio::test]
async fn lost_domain_acknowledgements_reconcile_exact_receipts_without_reapplying() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory.clone()));
    let run = DomainRun::start(store.clone()).await;
    let mut observed = observe_current(&run.kernel, store.as_ref(), run.claim.session_id()).await;
    let payload_reads = store.projection_reads.load(Ordering::SeqCst);
    let metadata_reads = store.domain_admission_reads.load(Ordering::SeqCst);
    store.fail_domain_after_apply.store(true, Ordering::Release);
    let revision = run.kernel.activity_revision().unwrap().number;
    let first = run
        .kernel
        .commit_domains(
            &run.claim,
            run.mutation("lost", 1, true, vec![run.step("initial")]),
        )
        .await
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), observed.next()).await,
        Ok(Some(Ok(SessionObservation::Control { record, .. })))
            if record.seq() == first.receipt.control_seq()
    ));
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), observed.next()).await,
        Ok(Some(Ok(SessionObservation::Fact { fact, .. }))) if fact.seq() == first.facts[0].seq()
    ));
    assert_eq!(
        run.kernel
            .commit_domains(
                &run.claim,
                run.mutation("lost", 1, true, vec![run.step("initial")])
            )
            .await
            .unwrap(),
        first
    );

    assert_eq!(run.kernel.activity_revision().unwrap().number, revision + 1);
    assert_eq!(store.projection_reads.load(Ordering::SeqCst), payload_reads);
    assert_eq!(
        store.domain_admission_reads.load(Ordering::SeqCst),
        metadata_reads + 1,
        "receipt retries must skip state admission reads"
    );
    run.kernel
        .commit_domains(&run.claim, run.mutation("next", 2, false, vec![]))
        .await
        .unwrap();
    assert_eq!(run.kernel.activity_revision().unwrap().number, revision + 2);
    assert_eq!(
        memory
            .read_turn_domain_usage(run.claim.session_id(), run.claim.turn_id())
            .await
            .unwrap()
            .records,
        2
    );
    run.stop().await;
}

#[tokio::test]
async fn unresolvable_domain_commit_closes_execution_but_preserves_queryable_history() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory.clone()));
    let run = DomainRun::start(store.clone()).await;
    let caller = run.kernel.agent_caller(&run.claim).unwrap();
    store.fail_domain_after_apply.store(true, Ordering::Release);
    store
        .fail_domain_lookup_after_apply
        .store(true, Ordering::Release);
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, run.mutation("unknown", 1, true, vec![]))
            .await,
        Err(TurnError::DomainOutcomeUnknown { .. })
    ));
    store.domain_lookup_fails.store(false, Ordering::Release);
    let stored = run
        .kernel
        .domain_request(
            run.claim.session_id(),
            &rsi_agent_session_protocol::DomainRequestId::new("unknown").unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.control_seq(), 2);
    let rejected_child = SessionId::new("failed-domain-child").unwrap();
    assert!(matches!(
        run.kernel
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                caller,
                cancellation: CancellationToken::new(),
                child_session_id: rejected_child.clone(),
                task_name: "must-stay-closed".into(),
                message_id: MessageId::new("failed-domain-child").unwrap(),
                message: "must not be admitted".into(),
                fork_turns: ForkTurnSelection::None,
            })
            .await,
        Err(TurnError::Flush(_))
    ));
    assert!(matches!(
        memory.header(&rejected_child).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, run.mutation("next", 2, false, vec![]))
            .await,
        Err(TurnError::Flush(_))
    ));
    drop(run.lease);
    assert!(run.kernel.shutdown(run.workers).await.is_err());
    let (composition, _) = domain_composition();
    let reopened =
        AgentKernel::recover_with_clock(memory.clone(), composition, Arc::new(FixedClock))
            .await
            .unwrap();
    assert_eq!(
        reopened
            .domain_states(run.claim.session_id())
            .await
            .unwrap()[0]
            .revision,
        DomainRevision::new(2)
    );
    assert_eq!(
        memory
            .read_turn_domain_usage(run.claim.session_id(), run.claim.turn_id())
            .await
            .unwrap()
            .records,
        1
    );
}

#[tokio::test]
async fn dropped_domain_waiter_installs_committed_revision_before_claim_handoff() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory));
    let run = DomainRun::start(store.clone()).await;
    store
        .pause_agent_commit_after_apply
        .store(true, Ordering::Release);
    let kernel = run.kernel.clone();
    let claim = run.claim.clone();
    let request = run.mutation("retained", 1, true, vec![]);
    let waiting = tokio::spawn(async move { kernel.commit_domains(&claim, request).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        store.agent_commit_applied.notified(),
    )
    .await
    .unwrap();
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    run.kernel.release(&run.claim).unwrap();
    store.release_agent_commit.notify_one();
    let next = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run.kernel.claim("domain-worker", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_ne!(next.claim_id(), run.claim.claim_id());

    run.kernel
        .commit_domains(&next, run.mutation("next", 2, false, vec![]))
        .await
        .unwrap();
    run.stop().await;
}

#[tokio::test]
async fn domain_work_and_mixed_fact_batches_have_no_cumulative_record_limit() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    for revision in 1..=70 {
        run.kernel
            .commit_domains(
                &run.claim,
                run.mutation(
                    &format!("mutation-{revision}"),
                    revision,
                    revision % 2 == 0,
                    vec![],
                ),
            )
            .await
            .unwrap();
    }
    run.kernel
        .commit_domains(
            &run.claim,
            run.mutation("mixed", 71, true, vec![run.step("open")]),
        )
        .await
        .unwrap();
    assert_eq!(
        run.kernel
            .domain_states(run.claim.session_id())
            .await
            .unwrap()[0]
            .revision,
        DomainRevision::new(72)
    );
    run.kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let controls = store
        .read_controls(
            run.claim.session_id(),
            0,
            256,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(matches!(
        controls.records.last().unwrap().body(),
        AgentControlRecordBody::TurnBoundaryRecorded { .. }
    ));
    run.stop().await;
}

async fn prepared_session(
    id: &str,
    composition: Arc<DomainComposition>,
    handle: &DomainHandle<bool>,
) -> PreparedFreshSession {
    let mut draft = AgentSessionDraft::new(header(id), composition)
        .await
        .unwrap();
    draft
        .apply_domain_initial(&handle.propose(DomainRevision::new(0), &true).unwrap())
        .unwrap();
    draft.into_fresh()
}

#[tokio::test]
async fn an_open_step_closes_atomically_with_max_tokens() {
    let run = DomainRun::start(Arc::new(MemoryStore::new())).await;
    run.kernel
        .commit_domains(
            &run.claim,
            run.mutation("full", 1, true, vec![run.step("open")]),
        )
        .await
        .unwrap();
    run.kernel
        .finish_turn(&run.claim, &TurnOutcome::MaxTokens)
        .await
        .unwrap();
    run.stop().await;
}

#[derive(Debug)]
struct DomainClock(std::sync::atomic::AtomicU64);
impl Clock for DomainClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

#[tokio::test]
async fn domain_retry_replays_the_original_facts_across_store_pages() {
    let clock = Arc::new(DomainClock(std::sync::atomic::AtomicU64::new(42)));
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory.clone()));
    let run = DomainRun::start_with_clock(store.clone(), clock.clone()).await;
    let request = || {
        run.mutation(
            "two-facts",
            1,
            true,
            vec![
                run.step("initial"),
                SessionFactBody::StepPrepared {
                    turn_id: run.claim.turn_id().clone(),
                    step_id: StepId::new("initial").unwrap(),
                    names: std::sync::Arc::default(),
                    prompt: None,
                    application: None,
                },
            ],
        )
    };
    let reads = store.read_attempts.load(Ordering::SeqCst);
    let first = run
        .kernel
        .commit_domains(&run.claim, request())
        .await
        .unwrap();
    assert_eq!(store.read_attempts.load(Ordering::SeqCst), reads);
    assert_eq!(first.facts.len(), 2);
    assert_eq!(first.facts[0].timestamp_ms(), 42);
    let page = memory
        .read_facts(
            run.claim.session_id(),
            first.facts[0].seq() - 1,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    *store.fact_page_override.lock().unwrap() = Some(page);
    clock.0.store(101, Ordering::Release);
    let replay = run
        .kernel
        .commit_domains(&run.claim, request())
        .await
        .unwrap();
    assert_eq!(replay, first);
    assert_eq!(store.read_attempts.load(Ordering::SeqCst), reads + 2);
    run.stop().await;
}

#[tokio::test]
async fn domain_work_has_no_elapsed_limit_and_ending_closes_the_open_step() {
    let clock = Arc::new(DomainClock(std::sync::atomic::AtomicU64::new(42)));
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start_with_clock(store.clone(), clock.clone()).await;
    run.kernel
        .commit_domains(
            &run.claim,
            run.mutation("before", 1, true, vec![run.step("open")]),
        )
        .await
        .unwrap();
    clock.0.store(86_400_042, Ordering::Release);
    run.kernel
        .contribution_context(&run.claim, Vec::new(), CancellationToken::new())
        .await
        .unwrap();
    run.kernel
        .commit_domains(&run.claim, run.mutation("late", 2, false, vec![]))
        .await
        .unwrap();
    let committed = run
        .kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let ending = store
        .read_facts(
            run.claim.session_id(),
            2,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(ending.facts.len(), 2);
    assert_eq!(ending.durable_seq, committed.terminal().seq());
    assert!(committed.facts().iter().map(Arc::as_ref).eq(&ending.facts));
    assert!(matches!(
        ending.facts[0].body(),
        SessionFactBody::StepEnded { .. }
    ));
    assert!(matches!(
        ending.facts[1].body(),
        SessionFactBody::TurnTerminal { .. }
    ));
    run.stop().await;
}

#[tokio::test]
async fn failed_direct_ending_keeps_business_closed_and_allows_retry_without_partial_closure() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    run.kernel
        .commit_domains(
            &run.claim,
            run.mutation("before", 1, true, vec![run.step("open")]),
        )
        .await
        .unwrap();
    store.fail_next_appends(1);
    assert!(matches!(
        run.kernel
            .finish_turn(&run.claim, &TurnOutcome::Completed)
            .await,
        Err(TurnError::Store(_))
    ));
    assert_eq!(
        store
            .read_facts(
                run.claim.session_id(),
                0,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .facts
            .len(),
        2
    );
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, run.mutation("after", 2, false, vec![]))
            .await,
        Err(TurnError::StaleClaim)
    ));
    let committed = run
        .kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert_eq!(committed.terminal().seq(), 4);
    run.stop().await;
}

#[tokio::test]
async fn ending_store_refusals_skip_reconciliation_and_preserve_retry() {
    for mailbox in [false, true] {
        for refusal in [StoreError::ValidationBusy, StoreError::ReadCapacity] {
            let memory = Arc::new(MemoryStore::new());
            let store = Arc::new(FactReadRaceStore::new(memory.clone()));
            let mut run = DomainRun::start(store.clone()).await;
            if mailbox {
                run.kernel
                    .finish_turn(&run.claim, &TurnOutcome::Completed)
                    .await
                    .unwrap();
                run.kernel
                    .submit_message(SubmitMessage {
                        session: resume(&run.kernel, run.claim.session_id().clone()).await,
                        message: mailbox_message("refused-ending"),
                        delivery: MessageDelivery::NextTurn,
                    })
                    .await
                    .unwrap();
                run.claim = run
                    .kernel
                    .claim("domain-worker", CancellationToken::new())
                    .await
                    .unwrap()
                    .unwrap();
            }
            let before = memory
                .read_watermarks(run.claim.session_id())
                .await
                .unwrap();
            let reads = store.turn_boundary_read_attempts.load(Ordering::Acquire);
            *store.commit_admission_refusal.lock().unwrap() = Some(refusal.clone());
            *store.boundary_read_refusal.lock().unwrap() =
                Some((run.claim.session_id().clone(), refusal));
            let result = run
                .kernel
                .finish_turn(&run.claim, &TurnOutcome::Completed)
                .await;
            assert!(matches!(result, Err(TurnError::Capacity)), "{result:?}");
            assert_eq!(
                store.turn_boundary_read_attempts.load(Ordering::Acquire),
                reads,
                "known pre-write refusal must not reconcile an uncertain outcome"
            );
            assert_eq!(
                memory
                    .read_watermarks(run.claim.session_id())
                    .await
                    .unwrap(),
                before
            );
            *store.commit_admission_refusal.lock().unwrap() = None;
            *store.boundary_read_refusal.lock().unwrap() = None;
            store.domain_lookup_fails.store(false, Ordering::Release);
            assert!(matches!(
                run.kernel
                    .commit_domains(&run.claim, run.mutation("after-ending", 1, true, vec![]))
                    .await,
                Err(TurnError::StaleClaim)
            ));
            run.kernel
                .finish_turn(&run.claim, &TurnOutcome::Completed)
                .await
                .unwrap();
            run.stop().await;
        }
    }
}

#[tokio::test]
async fn lost_terminal_acknowledgements_resolve_direct_and_mailbox_endings() {
    for mailbox in [false, true] {
        let memory = Arc::new(MemoryStore::new());
        let store = Arc::new(FactReadRaceStore::new(memory.clone()));
        let mut run = DomainRun::start(store.clone()).await;
        if mailbox {
            run.kernel
                .finish_turn(&run.claim, &TurnOutcome::Completed)
                .await
                .unwrap();
            run.kernel
                .submit_message(SubmitMessage {
                    session: resume(&run.kernel, run.claim.session_id().clone()).await,
                    message: mailbox_message("terminal-mailbox"),
                    delivery: MessageDelivery::NextTurn,
                })
                .await
                .unwrap();
            run.claim = run
                .kernel
                .claim("domain-worker", CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
        }
        store
            .fail_terminal_after_apply
            .store(true, Ordering::Release);
        let committed = run
            .kernel
            .finish_turn(&run.claim, &TurnOutcome::Completed)
            .await
            .unwrap();
        assert_eq!(
            memory
                .read_turn_boundary(run.claim.session_id(), run.claim.turn_id())
                .await
                .unwrap()
                .terminal(),
            Some(committed.terminal())
        );
        assert_eq!(
            run.kernel
                .outcome(run.claim.session_id(), run.claim.turn_id())
                .await
                .unwrap(),
            Some(TurnOutcome::Completed)
        );
        assert!(
            memory
                .active_activation(run.claim.session_id())
                .await
                .unwrap()
                .is_none()
        );
        run.stop().await;
    }
}

#[tokio::test]
async fn unknown_terminal_result_keeps_release_and_canonical_outcome_query_available() {
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory));
    let run = DomainRun::start(store.clone()).await;
    store
        .fail_terminal_after_apply
        .store(true, Ordering::Release);
    store
        .fail_terminal_lookup_after_apply
        .store(true, Ordering::Release);
    assert!(matches!(
        run.kernel
            .finish_turn(&run.claim, &TurnOutcome::Completed)
            .await,
        Err(TurnError::Store(_))
    ));
    assert!(matches!(
        run.kernel
            .commit_domains(&run.claim, run.mutation("forbidden", 1, true, vec![]))
            .await,
        Err(TurnError::Flush(_))
    ));
    store.terminal_lookup_fails.store(false, Ordering::Release);
    assert_eq!(
        run.kernel
            .outcome(run.claim.session_id(), run.claim.turn_id())
            .await
            .unwrap(),
        Some(TurnOutcome::Completed)
    );
    run.kernel.release(&run.claim).unwrap();
    drop(run.lease);
    assert!(run.kernel.shutdown(run.workers).await.is_err());
}

#[tokio::test]
async fn sqlite_domain_execution_reopens_with_a_new_codec_generation_and_exact_receipts() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let run = DomainRun::start(store.clone()).await;
    let receipt = run
        .kernel
        .commit_domains(
            &run.claim,
            run.mutation("sqlite-mixed", 1, true, vec![run.step("sql-step")]),
        )
        .await
        .unwrap();
    run.kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let session = run.claim.session_id().clone();
    run.stop().await;
    drop(store);
    rsi_agent_store_sqlite::SqliteStore::verify(root.path()).unwrap();

    let reopened_store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let (composition, handle) = domain_composition();
    let kernel = AgentKernel::recover_with_clock(reopened_store, composition, Arc::new(FixedClock))
        .await
        .unwrap();
    let states = kernel.domain_states(&session).await.unwrap();
    assert_eq!(states[0].revision, DomainRevision::new(2));
    assert!(handle.decode(&states[0].snapshot).unwrap());
    assert_eq!(
        kernel
            .domain_request(&session, receipt.receipt.commit().request_id().unwrap())
            .await
            .unwrap(),
        Some(receipt.receipt)
    );
    let workers = kernel.start_workers();
    kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: resume(&kernel, session.clone()).await,
            turn_id: TurnId::new("sql-cold-turn").unwrap(),
            text: "continue".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let lease = kernel.register("sql-cold-worker".into()).unwrap();
    let claim = kernel
        .claim("sql-cold-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .commit_domains(
            &claim,
            rsi_agent_turn_protocol::DomainMutation {
                guards: vec![],
                require_uncancelled_turn: false,
                request_id: rsi_agent_session_protocol::DomainRequestId::new("sql-cold-update")
                    .unwrap(),
                proposals: vec![handle.propose(DomainRevision::new(2), &false).unwrap()],
                facts: vec![],
            },
        )
        .await
        .unwrap();
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    assert_eq!(
        kernel.domain_states(&session).await.unwrap()[0].revision,
        DomainRevision::new(3)
    );
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    drop(kernel);
    rsi_agent_store_sqlite::SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn domain_usage_measures_complete_canonical_envelopes() {
    use rsi_agent_session_protocol::{
        AgentControlRecord, DomainMutationSource, DomainRequestId, DomainStateCommit,
        DomainStateUpdate,
    };
    let (_, handle) = domain_composition();
    let proposal = handle.propose(DomainRevision::new(1), &true).unwrap();
    let commit = DomainStateCommit::new(
        Some(DomainRequestId::new("a").unwrap()),
        DomainMutationSource::Turn {
            turn_id: TurnId::new("domain-turn").unwrap(),
        },
        vec![
            DomainStateUpdate::new(proposal.expected_revision(), proposal.snapshot().clone())
                .unwrap(),
        ],
    )
    .unwrap();
    let expected_bytes = AgentControlRecord::new(
        2,
        42,
        AgentControlRecordBody::DomainStateCommitted { commit },
    )
    .unwrap()
    .encoded_len() as u64;
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    run.kernel
        .commit_domains(&run.claim, run.mutation("a", 1, true, vec![]))
        .await
        .unwrap();
    assert_eq!(
        store
            .read_turn_domain_usage(run.claim.session_id(), run.claim.turn_id())
            .await
            .unwrap()
            .bytes,
        expected_bytes
    );
    run.kernel
        .commit_domains(&run.claim, run.mutation("b", 2, false, vec![]))
        .await
        .unwrap();
    run.stop().await;
}

#[tokio::test]
async fn cold_recovery_accepts_domain_history_from_turns_and_commands_without_cumulative_caps() {
    use rsi_agent_session_protocol::{
        AgentControlRecord, DomainMutationSource, DomainRequestId, DomainStateCommit,
        DomainStateUpdate,
    };
    for turn_source in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let run = DomainRun::start(store.clone()).await;
        run.kernel
            .commit_domains(&run.claim, run.mutation("first", 1, true, vec![]))
            .await
            .unwrap();
        let claim = run.claim.clone();
        let proposal = run.handle.propose(DomainRevision::new(2), &false).unwrap();
        run.stop().await;
        let source = if turn_source {
            DomainMutationSource::Turn {
                turn_id: claim.turn_id().clone(),
            }
        } else {
            DomainMutationSource::Command {
                invocation: rsi_agent_session_protocol::SessionCommandInvocation {
                    command: rsi_agent_session_protocol::ContributionId::new("fixture.toggle")
                        .unwrap(),
                    request_id: DomainRequestId::new("raw-second").unwrap(),
                    expected_revision: rsi_agent_session_protocol::CommandRevision::Durable {
                        control_seq: 2,
                    },
                    arguments: rsi_agent_session_protocol::CommandArguments::new(false.into())
                        .unwrap(),
                },
            }
        };
        let commit = DomainStateCommit::new(
            Some(DomainRequestId::new("raw-second").unwrap()),
            source,
            vec![
                DomainStateUpdate::new(proposal.expected_revision(), proposal.snapshot().clone())
                    .unwrap(),
            ],
        )
        .unwrap();
        store
            .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
                sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                    session_id: claim.session_id().clone(),
                    expected_fact_seq: 1,
                    expected_control_seq: 2,
                    header: None,
                    facts: vec![],
                    controls: vec![
                        AgentControlRecord::new(
                            3,
                            42,
                            AgentControlRecordBody::DomainStateCommitted { commit },
                        )
                        .unwrap(),
                    ],
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
        let (composition, _) = domain_composition();
        let recovered =
            AgentKernel::recover_with_clock(store, composition, Arc::new(FixedClock)).await;
        recovered.unwrap();
    }
}

#[tokio::test]
async fn first_turn_and_message_atomically_commit_the_actual_draft_baseline() {
    for mailbox in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let (composition, handle) = domain_composition();
        let initial = prepared_session("domain-fresh", composition.clone(), &handle).await;
        let expected_updates = initial.baseline().commit().unwrap().updates().to_vec();
        let expected_recipe = initial.composition().selection().clone();
        let kernel =
            AgentKernel::recover_with_clock(store.clone(), composition, Arc::new(FixedClock))
                .await
                .unwrap();
        let worker = kernel.start_workers();
        if mailbox {
            let receipt = kernel
                .submit_message(SubmitMessage {
                    session: SubmitSession::Fresh(initial),
                    message: mailbox_message("initial"),
                    delivery: MessageDelivery::NextTurn,
                })
                .await
                .unwrap();
            assert_eq!(receipt.accepted_control_seq, 2);
        } else {
            kernel
                .submit(SubmitTurn {
                    reasoning_effort: None,
                    turn_id: client_turn_id(),
                    session: SubmitSession::Fresh(initial),
                    text: "hello".into(),
                    model: None,
                    sandbox: None,
                })
                .await
                .unwrap();
        }
        let session = SessionId::new("domain-fresh").unwrap();
        let states = store
            .read_domain_states(&session, None, None)
            .await
            .unwrap();
        assert_eq!(states.states.len(), 1);
        assert_eq!(states.states[0].head.revision, DomainRevision::new(1));
        assert_eq!(
            states.states[0].snapshot.state().value(),
            &serde_json::Value::Bool(true)
        );
        let controls = store
            .read_controls(
                &session,
                0,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        let AgentControlRecordBody::DomainStateCommitted { commit } = controls.records[0].body()
        else {
            panic!("first control lost its actual domain baseline");
        };
        assert_eq!(commit.updates(), expected_updates);
        assert_eq!(
            commit.source(),
            &rsi_agent_session_protocol::DomainMutationSource::Generation {
                selection: expected_recipe.clone(),
                turn_id: None,
            }
        );
        assert_eq!(
            states.generation.as_ref().map(|entry| entry.control_seq),
            Some(1)
        );
        assert!(
            rsi_agent_store_protocol::control_references(&controls.records[0])
                .unwrap()
                .iter()
                .next()
                .is_none()
        );
        assert_eq!(
            store.header(&session).await.unwrap(),
            header("domain-fresh")
        );
        kernel.shutdown(worker).await.unwrap();
    }
}

#[tokio::test]
async fn first_publication_retains_baseline_resources_after_the_submit_waiter_is_cancelled() {
    for mailbox in [false, true] {
        let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
        let (composition, handle) = domain_composition();
        let mut draft = AgentSessionDraft::new(header("retained-fresh"), composition.clone())
            .await
            .unwrap();
        let resource = Arc::new(String::from("unpublished object"));
        let weak = Arc::downgrade(&resource);
        draft
            .apply_domain_initial(
                &handle
                    .propose(DomainRevision::default(), &true)
                    .unwrap()
                    .with_retained(resource),
            )
            .unwrap();
        let initial = draft.into_fresh();
        let kernel =
            AgentKernel::recover_with_clock(store.clone(), composition, Arc::new(FixedClock))
                .await
                .unwrap();
        let workers = kernel.start_workers();
        store.pause_next_agent_commit_before_apply();
        store.pause_next_agent_commit_after_apply();
        let submitted = {
            let kernel = kernel.clone();
            tokio::spawn(async move {
                if mailbox {
                    kernel
                        .submit_message(SubmitMessage {
                            session: SubmitSession::Fresh(initial),
                            message: mailbox_message("initial"),
                            delivery: MessageDelivery::NextTurn,
                        })
                        .await
                        .unwrap();
                } else {
                    kernel
                        .submit(SubmitTurn {
                            session: SubmitSession::Fresh(initial),
                            turn_id: client_turn_id(),
                            text: "hello".into(),
                            model: None,
                            reasoning_effort: None,
                            sandbox: None,
                        })
                        .await
                        .unwrap();
                }
            })
        };
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            store.wait_until_agent_commit_is_before_apply(),
        )
        .await
        .unwrap();
        submitted.abort();
        assert!(submitted.await.unwrap_err().is_cancelled());
        assert!(weak.upgrade().is_some(), "publication outlives its caller");
        store.release_agent_commit_before_apply();
        store.wait_until_agent_commit_is_applied().await;
        assert!(
            weak.upgrade().is_some(),
            "Store still owns the publication outcome"
        );
        store.release_applied_agent_commit();
        kernel.shutdown(workers).await.unwrap();
        assert!(
            weak.upgrade().is_none(),
            "durable receipt releases temporary resource ownership"
        );
    }
}

#[tokio::test]
async fn cold_preparation_allows_removed_domain_owners_and_keeps_history() {
    let store = Arc::new(MemoryStore::new());
    let (domains, handle) = domain_composition();
    let initial = prepared_session("domain-cold", domains.clone(), &handle).await;
    let kernel = AgentKernel::recover_with_clock(store.clone(), domains, Arc::new(FixedClock))
        .await
        .unwrap();
    let worker = kernel.start_workers();
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(initial),
            message: mailbox_message("initial"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    kernel.shutdown(worker).await.unwrap();
    let reopened =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let session = SessionId::new("domain-cold").unwrap();
    assert!(reopened.prepare_resume(&session).await.is_ok());
    assert_eq!(
        store
            .read_domain_states(&session, None, None)
            .await
            .unwrap()
            .states
            .len(),
        1
    );
    assert_eq!(
        reopened.session_header(&session).await.unwrap(),
        header("domain-cold")
    );
}

#[tokio::test]
async fn first_submission_retries_compare_actual_baselines_on_resident_and_cold_paths() {
    for mailbox in [false, true] {
        let turn_id = client_turn_id();
        let store = Arc::new(MemoryStore::new());
        let (composition, handle) = domain_composition();
        let kernel = AgentKernel::recover_with_clock(
            store.clone(),
            composition.clone(),
            Arc::new(FixedClock),
        )
        .await
        .unwrap();
        let worker = kernel.start_workers();
        let submit = |kernel: AgentKernel, initial: PreparedFreshSession| {
            let turn_id = turn_id.clone();
            async move {
                if mailbox {
                    kernel
                        .submit_message(SubmitMessage {
                            session: SubmitSession::Fresh(initial),
                            message: mailbox_message("same-id"),
                            delivery: MessageDelivery::NextTurn,
                        })
                        .await
                        .map(|_| ())
                } else {
                    kernel
                        .submit(SubmitTurn {
                            reasoning_effort: None,
                            turn_id,
                            session: SubmitSession::Fresh(initial),
                            text: "same request".into(),
                            model: None,
                            sandbox: None,
                        })
                        .await
                        .map(|_| ())
                }
            }
        };
        submit(
            kernel.clone(),
            prepared_session("domain-retry", composition.clone(), &handle).await,
        )
        .await
        .unwrap();
        let mut current = kernel;
        let mut worker = worker;
        for cold in [false, true] {
            if cold {
                current.shutdown(worker).await.unwrap();
                current = AgentKernel::recover_with_clock(
                    store.clone(),
                    composition.clone(),
                    Arc::new(FixedClock),
                )
                .await
                .unwrap();
                worker = current.start_workers();
            }
            let wrong =
                PreparedFreshSession::new(header("domain-retry"), composition.pin.clone()).unwrap();
            assert!(
                submit(current.clone(), wrong).await.is_err(),
                "same Header/request identity cannot hide a changed initial state"
            );
            submit(
                current.clone(),
                prepared_session("domain-retry", composition.clone(), &handle).await,
            )
            .await
            .unwrap();
        }
        current.shutdown(worker).await.unwrap();
    }
}

#[tokio::test]
async fn subagents_reset_mutable_domains_with_and_without_inherited_history() {
    let store = Arc::new(MemoryStore::new());
    let (composition, handle) = domain_composition();
    let parent = SessionId::new("domain-parent").unwrap();
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition.clone(), Arc::new(FixedClock))
            .await
            .unwrap();
    let worker = kernel.start_workers();
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(
                prepared_session(parent.as_str(), composition.clone(), &handle).await,
            ),
            message: mailbox_message("first"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let lease = kernel.register("domain-executor".into()).unwrap();
    let first = kernel
        .claim("domain-executor", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .finish_turn(&first, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(worker).await.unwrap();

    let page = store.read_domain_states(&parent, None, None).await.unwrap();
    assert_eq!(
        page.states[0].snapshot.state().value(),
        &serde_json::Value::Bool(true)
    );
    let reopened =
        AgentKernel::recover_with_clock(store.clone(), composition, Arc::new(FixedClock))
            .await
            .unwrap();
    let worker = reopened.start_workers();
    reopened
        .submit_message(SubmitMessage {
            session: resume(&reopened, parent).await,
            message: mailbox_message("invoking"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let lease = reopened.register("domain-forker".into()).unwrap();
    let invoking = reopened
        .claim("domain-forker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    for (name, selection) in [
        ("all", ForkTurnSelection::All),
        ("none", ForkTurnSelection::None),
    ] {
        let child = SessionId::new(format!("domain-child-{name}")).unwrap();
        let caller = control_tool_caller(&reopened, &invoking).await;
        let request = || SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: child.clone(),
            task_name: name.into(),
            message_id: MessageId::new(format!("child-{name}")).unwrap(),
            message: "inherit once".into(),
            fork_turns: selection,
        };
        let first = reopened.spawn_agent(request()).await.unwrap();
        let retry = reopened.spawn_agent(request()).await.unwrap();
        assert_eq!(
            first, retry,
            "retry must reuse the immutable child baseline"
        );
        let inherited = store.read_domain_states(&child, None, None).await.unwrap();
        assert_eq!(inherited.states.len(), 1);
        assert_eq!(inherited.states[0].head.revision, DomainRevision::new(1));
        assert_eq!(
            inherited.states[0].snapshot.state().value(),
            &serde_json::Value::Bool(false),
            "{name} inherited a mutable parent domain"
        );
    }
    let child_claim = reopened
        .claim("domain-forker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(child_claim.session_id().as_str(), "domain-child-all");
    for (name, selection) in [
        ("nested-all", ForkTurnSelection::All),
        (
            "nested-last",
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
        ),
        ("nested-none", ForkTurnSelection::None),
    ] {
        let child = SessionId::new(name).unwrap();
        reopened
            .spawn_agent(SpawnAgentRequest {
                output_contract: None,
                role: None,
                model: None,
                reasoning_effort: None,
                cancellation: CancellationToken::new(),
                caller: control_tool_caller(&reopened, &child_claim).await,
                child_session_id: child.clone(),
                task_name: name.into(),
                message_id: MessageId::new(name).unwrap(),
                message: "fork before a local terminal".into(),
                fork_turns: selection,
            })
            .await
            .unwrap();
        let inherited = store.read_domain_states(&child, None, None).await.unwrap();
        assert_eq!(
            inherited.states[0].snapshot.state().value(),
            &serde_json::Value::Bool(false)
        );
    }
    reopened
        .finish_turn(&child_claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    reopened
        .finish_turn(&invoking, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    reopened.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn request_evidence_capacity_is_independent_for_fact_and_domain_batches() {
    use rsi_agent_session_protocol::{EvidencePart, EvidenceUnavailable, RequestEvidence};
    for mixed in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let mut intent = SessionFactBody::ModelIntent {
            turn_id: TurnId::new("domain-turn").unwrap(),
            effect_id: EffectId::new("budget-model").unwrap(),
            snapshot: snapshot(),
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            price_quote: None,
            evidence: RequestEvidence::Available {
                configuration: EvidencePart::inline("{}".into()),
                system: EvidencePart::inline(
                    "x".repeat(rsi_agent_session_protocol::MAXIMUM_REQUEST_EVIDENCE_BYTES),
                ),
                tools: EvidencePart::inline("[]".into()),
                manifest: vec![],
            },
        };
        let run = DomainRun::start(store.clone()).await;
        tool_origin::prepare_claimed_inputs(&run.kernel, &run.claim).await;
        let before = run
            .kernel
            .read_facts(&run.claim, 0, 128)
            .await
            .unwrap()
            .through_seq;
        let facts = vec![run.step("budget-step"), intent.clone()];
        let result = if mixed {
            run.kernel
                .commit_domains(&run.claim, run.mutation("evidence", 1, true, facts))
                .await
                .map(|_| ())
        } else {
            run.kernel.publish(&run.claim, facts).await.map(|_| ())
        };
        assert!(
            matches!(result, Err(TurnError::Invalid(_))),
            "mixed={mixed}: {result:?}"
        );
        assert_eq!(
            run.kernel
                .read_facts(&run.claim, 0, 128)
                .await
                .unwrap()
                .through_seq,
            before
        );
        let SessionFactBody::ModelIntent { evidence, .. } = &mut intent else {
            unreachable!()
        };
        *evidence = RequestEvidence::Unavailable {
            reason: EvidenceUnavailable::Budget,
        };
        let facts = vec![run.step("budget-step"), intent];
        if mixed {
            run.kernel
                .commit_domains(&run.claim, run.mutation("evidence", 1, true, facts))
                .await
                .unwrap();
        } else {
            run.kernel
                .publish(&run.claim, facts)
                .await
                .unwrap()
                .published();
        }
        run.stop().await;
    }
}

#[derive(Debug)]
struct RecordingRestore {
    declared: Option<&'static [&'static str]>,
    pin: AgentCompositionPin,
    seeds: Mutex<Vec<rsi_agent_composition_protocol::AgentGenerationSeed>>,
}
#[async_trait]
impl AgentComposition for RecordingRestore {
    fn seed_domains(&self) -> Option<&[&str]> {
        self.declared
    }
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        Ok(self.pin.preset_id().clone())
    }
    async fn pin(
        &self,
        preset: &AgentPresetId,
        seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        assert_eq!(preset, self.pin.preset_id());
        self.seeds.lock().unwrap().push(
            seed.expect("cold selection must supply current committed state before pin")
                .clone(),
        );
        Ok(self.pin.clone())
    }
}
#[tokio::test]
async fn cold_projection_and_resume_supply_current_committed_state_to_the_selected_code() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    let session = run.claim.session_id().clone();
    let baseline = store
        .read_domain_states(&session, Some(1), None)
        .await
        .unwrap()
        .states[0]
        .snapshot
        .clone();
    let replacement = !baseline.state().value().as_bool().unwrap();
    run.kernel
        .commit_domains(
            &run.claim,
            run.mutation("changed-after-baseline", 1, replacement, vec![]),
        )
        .await
        .unwrap();
    run.kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    run.stop().await;
    let (composition, _) = domain_composition();
    for declared in [None, Some(&["fixture.plan"][..]), Some(&[][..])] {
        let recording = Arc::new(RecordingRestore {
            declared,
            pin: composition.pin.clone(),
            seeds: Mutex::new(vec![]),
        });
        let kernel =
            AgentKernel::recover_with_clock(store.clone(), recording.clone(), Arc::new(FixedClock))
                .await
                .unwrap();
        kernel.projection_snapshot(&session, None).await.unwrap();
        kernel.prepare_resume(&session).await.unwrap();
        assert_eq!(
            kernel.domain_states(&session).await.unwrap()[0]
                .snapshot
                .state()
                .value(),
            &serde_json::json!(replacement)
        );
        let captures = recording.seeds.lock().unwrap();
        assert!(captures.len() >= 2);
        for seed in captures.iter() {
            if declared == Some(&[]) {
                assert!(
                    seed.states().is_empty(),
                    "Session state leaked into activation"
                );
                continue;
            }
            assert_eq!(seed.states().len(), 1);
            assert_eq!(seed.states()[0].identity(), baseline.identity());
            assert_eq!(
                seed.states()[0].state().value(),
                &serde_json::json!(replacement)
            );
        }
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // A barrier holds the accepted conclusion across terminal admission.
async fn ending_waits_for_the_admitted_structured_conclusion() {
    use rsi_agent_session_protocol::{InitialOutputContract, OutputContract, ToolConclusion};
    let memory = Arc::new(MemoryStore::new());
    let store = Arc::new(FactReadRaceStore::new(memory));
    let (composition, domain) = domain_composition();
    let contract = OutputContract::new(serde_json::json!({"type":"object"})).unwrap();
    let message = mailbox_message("structured-race-input");
    let header = header("structured-race")
        .with_spawn_bindings(
            None,
            None,
            Some(InitialOutputContract {
                message_id: message.message_id.clone(),
                contract: contract.clone(),
            }),
        )
        .unwrap();
    let initial = PreparedFreshSession::new(header, composition.pin.clone()).unwrap();
    let kernel = AgentKernel::recover_with_clock(store.clone(), composition, Arc::new(FixedClock))
        .await
        .unwrap();
    let workers = kernel.start_workers();
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(initial),
            message,
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _lease = kernel.register("structured-race-worker".into()).unwrap();
    let claim = kernel
        .claim("structured-race-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    tool_origin::publish_model_source(&kernel, &claim, "report", "report_result", &snapshot())
        .await;
    let effect = EffectId::new("report-effect").unwrap();
    let identity =
        ToolResultIdentity::new("report-owner", "report-effect", "report", "a".repeat(64)).unwrap();
    for body in [
        SessionFactBody::ToolIntent {
            turn_id: claim.turn_id().clone(),
            effect_id: effect.clone(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model {
                effect_id: EffectId::new("source-model").unwrap(),
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            identity: identity.clone(),
            name: "report_result".into(),
            arguments: serde_json::json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: claim.turn_id().clone(),
            effect_id: effect.clone(),
            identity: identity.clone(),
        },
    ] {
        let facts = kernel
            .publish(&claim, vec![body])
            .await
            .unwrap()
            .published();
        kernel
            .flush(&claim, facts.last().unwrap().seq())
            .await
            .unwrap();
    }
    let result = SessionFactBody::ToolResult {
        turn_id: claim.turn_id().clone(),
        effect_id: effect,
        identity,
        result: rsi_tools_protocol::ToolResult::new(serde_json::json!({}), vec![], false)
            .unwrap()
            .into(),
        conclusion: Some(ToolConclusion {
            structured: Some(contract.summarize(&serde_json::json!({})).unwrap()),
        }),
    };
    let mutation = rsi_agent_turn_protocol::DomainMutation {
        guards: vec![],
        require_uncancelled_turn: false,
        request_id: rsi_agent_session_protocol::DomainRequestId::new("conclusion").unwrap(),
        proposals: vec![domain.propose(DomainRevision::new(1), &true).unwrap()],
        facts: vec![result.clone()],
    };
    store.pause_next_agent_commit_before_apply();
    let settlement = {
        let kernel = kernel.clone();
        let claim = claim.clone();
        tokio::spawn(async move { kernel.commit_domains(&claim, mutation).await })
    };
    store.wait_until_agent_commit_is_before_apply().await;
    let ending = kernel.finish_turn(&claim, &TurnOutcome::Completed);
    tokio::pin!(ending);
    assert!(futures_util::poll!(&mut ending).is_pending());
    assert!(matches!(kernel.publish(&claim, vec![result]).await,
        Err(TurnError::Invalid(message)) if message == "Turn is finishing"));
    store.release_agent_commit_before_apply();
    let receipt = settlement.await.unwrap().unwrap();
    let committed = ending.await.unwrap();
    let seq = receipt.receipt.commit().fact_span().unwrap().first_seq();
    assert_eq!(receipt.facts[0].seq(), seq);
    assert!(
        matches!(committed.terminal().body(), SessionFactBody::TurnTerminal {
        outcome: TurnOutcome::Completed, result: Some(reference), ..
    } if reference.fact_seq == seq),
        "{committed:?}"
    );
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn started_tool_domain_mutations_reconcile_receipts_and_reject_retired_authority() {
    for mode in ["before", "after", "unknown", "retired", "cancelled"] {
        let memory = Arc::new(MemoryStore::new());
        let store = Arc::new(FactReadRaceStore::new(memory.clone()));
        let run = DomainRun::start(store.clone()).await;
        let caller = control_tool_caller(&run.kernel, &run.claim).await;
        let mutation = || run.mutation("started-tool-mutation", 1, true, vec![]);
        assert!(
            run.kernel
                .commit_tool_domains(
                    &caller,
                    run.mutation("forged-facts", 1, true, vec![run.step("forged")])
                )
                .await
                .is_err()
        );
        if mode == "before" {
            memory.fail_next_appends(1);
        }
        if matches!(mode, "after" | "unknown") {
            store.fail_domain_after_apply.store(true, Ordering::Release);
        }
        if mode == "unknown" {
            store
                .fail_domain_lookup_after_apply
                .store(true, Ordering::Release);
        }
        if mode == "retired" {
            run.kernel
                .publish(
                    &run.claim,
                    vec![SessionFactBody::ToolResult {
                        turn_id: run.claim.turn_id().clone(),
                        effect_id: caller.tool_effect_id().unwrap().clone(),
                        identity: ToolResultIdentity::new(
                            "fixture",
                            "fixture-control-tool",
                            "fixture-call",
                            "a".repeat(64),
                        )
                        .unwrap(),
                        result: rsi_tools_protocol::ToolResult::new(
                            serde_json::json!({}),
                            vec![],
                            false,
                        )
                        .unwrap()
                        .into(),
                        conclusion: None,
                    }],
                )
                .await
                .unwrap();
        }
        if mode == "cancelled" {
            run.kernel
                .cancel(run.claim.session_id(), run.claim.turn_id(), None)
                .await
                .unwrap();
        }
        let result = run.kernel.commit_tool_domains(&caller, mutation()).await;
        if mode == "after" {
            assert!(result.is_ok(), "{result:?}");
        } else if mode == "unknown" {
            assert!(
                matches!(result, Err(TurnError::DomainOutcomeUnknown { .. })),
                "{result:?}"
            );
        } else {
            assert!(result.is_err(), "{mode}: {result:?}");
        }
        store.domain_lookup_fails.store(false, Ordering::Release);
        let receipt = run
            .kernel
            .domain_request(run.claim.session_id(), &mutation().request_id)
            .await
            .unwrap();
        assert_eq!(receipt.is_some(), matches!(mode, "after" | "unknown"));
        let view = memory
            .read_domain_states(run.claim.session_id(), None, None)
            .await
            .unwrap();
        assert_eq!(
            run.handle.decode(&view.states[0].snapshot).unwrap(),
            receipt.is_some()
        );
        if mode == "unknown" {
            drop(run.lease);
            assert!(run.kernel.shutdown(run.workers).await.is_err());
        } else {
            run.stop().await;
        }
    }
}

#[tokio::test]
async fn domain_read_guards_reject_stale_authority_but_preserve_committed_receipts() {
    use rsi_agent_turn_protocol::DomainReadGuard;
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    let domains = run
        .kernel
        .domain_states(run.claim.session_id())
        .await
        .unwrap();
    let domain = domains[0].snapshot.identity().clone();
    run.kernel
        .commit_domains(&run.claim, run.mutation("advance-policy", 1, true, vec![]))
        .await
        .unwrap();
    let before = store.read_watermarks(run.claim.session_id()).await.unwrap();
    let mutation = |revision| {
        let mut mutation = run.mutation("guarded", 2, false, vec![]);
        mutation.guards = vec![DomainReadGuard {
            domain: domain.clone(),
            revision: DomainRevision::new(revision),
        }];
        mutation
    };
    assert!(matches!(
        run.kernel.commit_domains(&run.claim, mutation(1)).await,
        Err(TurnError::DomainRevisionConflict { .. })
    ));
    assert_eq!(
        store.read_watermarks(run.claim.session_id()).await.unwrap(),
        before
    );
    let receipt = run
        .kernel
        .commit_domains(&run.claim, mutation(2))
        .await
        .unwrap();
    assert_eq!(
        run.kernel
            .commit_domains(&run.claim, mutation(1))
            .await
            .unwrap(),
        receipt
    );
    run.stop().await;
}

#[tokio::test]
async fn store_admission_domain_refusal_preserves_known_prewrite_capacity() {
    for refusal in [StoreError::ValidationBusy, StoreError::ReadCapacity] {
        let memory = Arc::new(MemoryStore::new());
        let store = Arc::new(FactReadRaceStore::new(memory.clone()));
        let run = DomainRun::start(store.clone()).await;
        let before = memory
            .read_watermarks(run.claim.session_id())
            .await
            .unwrap();
        *store.commit_admission_refusal.lock().unwrap() = Some(refusal);
        assert!(matches!(
            run.kernel
                .commit_domains(&run.claim, run.mutation("busy", 1, true, vec![]))
                .await,
            Err(TurnError::Capacity)
        ));
        assert_eq!(
            memory
                .read_watermarks(run.claim.session_id())
                .await
                .unwrap(),
            before
        );
        *store.commit_admission_refusal.lock().unwrap() = None;
        store.domain_lookup_fails.store(false, Ordering::Release);
        run.kernel
            .commit_domains(&run.claim, run.mutation("busy", 1, true, vec![]))
            .await
            .unwrap();
        run.kernel.shutdown(run.workers).await.unwrap();
    }
}

#[tokio::test]
async fn fork_keeps_the_source_header_read_proof() {
    use rsi_agent_session_protocol::ForkPoint;

    let store = Arc::new(MemoryStore::new());
    let source = header("fork-proof-source");
    append_terminal_history(&store, source.session_id().as_str(), 1).await;
    let kernel = kernel(store.clone()).await;
    let before = store.history_read_counts();
    let request = |point| rsi_agent_turn_protocol::PrepareFork {
        session_id: SessionId::new("fork-proof-child").unwrap(),
        agent_preset_id: source.agent_preset_id().clone(),
        source: source.clone(),
        created_at_ms: 43,
        point,
        turns: ForkTurnSelection::None,
        cancellation: CancellationToken::new(),
    };
    let turn_id = TurnId::new("turn-history-0").unwrap();
    assert!(matches!(
        kernel
            .prepare_fork(request(ForkPoint::BeforeStep {
                turn_id: turn_id.clone(),
                model_intent_seq: 2
            }))
            .await,
        Err(TurnError::Invalid(_))
    ));
    assert_eq!(store.history_read_counts(), before);
    let fork = kernel
        .prepare_fork(request(ForkPoint::before(&turn_id)))
        .await
        .unwrap();
    assert!(fork.header().history_origin().is_some());
    assert_eq!(store.history_read_counts().1 - before.1, 1);
}

#[tokio::test]
async fn manual_fork_is_unpublished_and_uses_terminal_domains_with_independent_ownership() {
    let store = Arc::new(MemoryStore::new());
    let run = DomainRun::start(store.clone()).await;
    let source = run.claim.header().clone();
    let request = |name: &str, turns| rsi_agent_turn_protocol::PrepareFork {
        source: source.clone(),
        session_id: SessionId::new(name).unwrap(),
        created_at_ms: 43,
        agent_preset_id: source.agent_preset_id().clone(),
        point: rsi_agent_session_protocol::ForkPoint::through(run.claim.turn_id()),
        turns,
        cancellation: CancellationToken::new(),
    };
    assert!(
        run.kernel
            .prepare_fork(request("still-open", ForkTurnSelection::None))
            .await
            .is_err()
    );
    run.kernel
        .commit_domains(&run.claim, run.mutation("terminal-state", 1, true, vec![]))
        .await
        .unwrap();
    run.kernel
        .finish_turn(&run.claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let source_cut = store.read_watermarks(source.session_id()).await.unwrap();
    for (name, turns, expected) in [
        ("manual-full", ForkTurnSelection::All, true),
        (
            "manual-last",
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
            true,
        ),
        ("manual-none", ForkTurnSelection::None, false),
    ] {
        let prepared = run.kernel.prepare_fork(request(name, turns)).await.unwrap();
        assert!(matches!(
            store.header(prepared.header().session_id()).await,
            Err(StoreError::NotFound(_))
        ));
        assert!(prepared.header().fork_origin().is_none());
        assert!(prepared.header().execution_owner().is_none());
        assert!(prepared.header().history_origin().is_some());
        assert_eq!(
            prepared
                .baseline()
                .initial_states()
                .next()
                .unwrap()
                .state()
                .value(),
            &serde_json::json!(expected)
        );
        run.kernel
            .submit_message(SubmitMessage {
                session: SubmitSession::Fresh(prepared),
                message: mailbox_message(name),
                delivery: MessageDelivery::NextTurn,
            })
            .await
            .unwrap();
        let claim = run
            .kernel
            .claim("domain-worker", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.session_id().as_str(), name);
        assert!(claim.header().execution_owner().is_none());
        assert!(
            run.kernel
                .tree_sessions(source.session_id())
                .await
                .unwrap()
                .iter()
                .all(|id| id.as_str() != name)
        );
        let reader = run.kernel.open_fork_history(&claim).await.unwrap();
        let sources = reader.sources();
        assert_eq!(sources.len(), 1);
        let origin = sources[0].history_origin().unwrap();
        let page = reader
            .read_facts(sources[0].session_id(), origin.resolved_after_seq, 32)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.facts.is_empty(), !expected);
        run.kernel
            .finish_turn(&claim, &TurnOutcome::Completed)
            .await
            .unwrap();
    }
    assert_eq!(
        store.read_watermarks(source.session_id()).await.unwrap(),
        source_cut
    );
    run.stop().await;
}
