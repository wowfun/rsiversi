use super::*;

fn application_crash_facts(turn: &TurnId, started: bool) -> Vec<Arc<SessionFact>> {
    use rsi_agent_session_protocol::{ApplicationToolBinding, ApplicationToolView, StepId};
    let step = StepId::new("step").unwrap();
    let effect = EffectId::new("effect").unwrap();
    let identity = ToolResultIdentity::new("tool-owner", "effect", "call", "a".repeat(64)).unwrap();
    let mut bodies = vec![
        accepted_fact(1, turn).body().clone(),
        SessionFactBody::StepStarted {
            turn_id: turn.clone(),
            step_id: step.clone(),
        },
        SessionFactBody::StepPrepared {
            turn_id: turn.clone(),
            step_id: step,
            names: [rsi_agent_session_protocol::StepToolName::new("read").unwrap()].into(),
            prompt: Some(rsi_agent_session_protocol::StepPrompt::AppendToHeader {
                sections: vec![],
            }),
            application: Some(ApplicationToolView::Ready {
                generation: "old-worker".into(),

                tools: [ApplicationToolBinding {
                    name: "read".into(),
                    owner: "tool-owner".into(),
                    registration: "exact-registration".into(),
                }]
                .into(),
            }),
        },
    ];
    let model = rejection_recovery_facts(turn, true);
    for fact in model.iter().filter(|fact| {
        matches!(
            fact.body(),
            SessionFactBody::ModelIntent { .. }
                | SessionFactBody::ModelStarted { .. }
                | SessionFactBody::ModelAttemptSettled { .. }
        )
    }) {
        let mut body = fact.body().clone();
        if let SessionFactBody::ModelIntent {
            snapshot: prepared, ..
        } = &mut body
        {
            prepared.language_settings = snapshot().language_settings;
        }
        bodies.push(body);
    }
    bodies.push(SessionFactBody::ToolIntent {
        turn_id: turn.clone(),
        effect_id: effect.clone(),
        origin: rsi_agent_session_protocol::ToolOrigin::Model {
            effect_id: EffectId::new("model").unwrap(),
        },
        program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
        identity: identity.clone(),
        name: "read".into(),
        arguments: serde_json::json!({}).try_into().unwrap(),
        approval: None,
        parallel_safe: false,
    });
    if started {
        bodies.push(SessionFactBody::ToolStarted {
            turn_id: turn.clone(),
            effect_id: effect,
            identity,
        });
    }
    prepared_history(
        bodies
            .into_iter()
            .enumerate()
            .map(|(i, body)| SessionFact::new(i as u64 + 1, 1, body).unwrap())
            .collect(),
    )
    .into_iter()
    .map(Arc::new)
    .collect()
}

#[tokio::test]
async fn receipt_cleanup_waits_for_a_successful_repair_commit() {
    use rsi_agent_kernel::{PluginToolReceipt, PluginToolReceiptReader};
    #[derive(Debug, Default)]
    struct Reader {
        releases: AtomicUsize,
    }

    impl PluginToolReceiptReader for Reader {
        fn read_receipt(
            &self,
            session: &SessionId,
            effect: &EffectId,
            identity: &ToolResultIdentity,
            registration: Option<&str>,
        ) -> rsi_agent_kernel::Result<Option<PluginToolReceipt<'_>>> {
            assert_eq!(session.as_str(), "interrupted");
            assert_eq!(effect.as_str(), "effect");
            assert_eq!(identity.owner_id(), "tool-owner");
            assert_eq!(registration, Some("exact-registration"));
            Ok(Some(PluginToolReceipt {
                result: rsi_tools_protocol::ToolResult::new(
                    serde_json::json!("done"),
                    vec![],
                    false,
                )
                .unwrap(),
                release: Box::new(|| {
                    self.releases.fetch_add(1, Ordering::SeqCst);
                }),
            }))
        }
    }

    let store = Arc::new(MemoryStore::new());
    let session = SessionId::new("interrupted").unwrap();
    let turn = TurnId::new("turn").unwrap();
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: application_crash_facts(&turn, true),
        })
        .await
        .unwrap();
    let reader = Reader::default();
    let recover = || {
        AgentKernel::recover_with_plugin_tool_receipts(
            store.clone(),
            composition(),
            Arc::new(FixedClock),
            KernelLimits::default(),
            Some(&reader),
        )
    };
    store.fail_next_appends(1);
    let error = recover().await.unwrap_err();
    assert!(
        error.to_string().contains("injected append failure"),
        "{error}"
    );
    assert_eq!(reader.releases.load(Ordering::SeqCst), 0);

    let kernel = recover().await.unwrap();
    assert_eq!(reader.releases.load(Ordering::SeqCst), 1);
    assert!(matches!(
        kernel.outcome(&session, &turn).await.unwrap(),
        Some(TurnOutcome::Interrupted { effect: None, .. })
    ));
}

#[tokio::test]
async fn cold_application_recovery_uses_the_committed_result_and_never_reexecutes() {
    let store = Arc::new(MemoryStore::new());
    let turn = TurnId::new("turn").unwrap();
    for session in ["settled", "orphan", "never-started"] {
        let mut facts = application_crash_facts(&turn, session != "never-started");
        if session == "settled" {
            let SessionFactBody::ToolStarted {
                effect_id,
                identity,
                ..
            } = facts.last().unwrap().body()
            else {
                unreachable!()
            };
            let mut result = rsi_tools_protocol::ToolResult::new(
                serde_json::json!("original result"),
                vec![],
                false,
            )
            .unwrap()
            .into_fields();
            result.concludes_turn = true;
            let result = rsi_tools_protocol::ToolResult::try_from(result).unwrap();
            facts.push(Arc::new(
                SessionFact::new(
                    facts.last().unwrap().seq() + 1,
                    1,
                    SessionFactBody::ToolResult {
                        turn_id: turn.clone(),
                        effect_id: effect_id.clone(),
                        identity: identity.clone(),
                        result: result.into(),
                        conclusion: None,
                    },
                )
                .unwrap(),
            ));
        }
        store
            .append(AppendBatch {
                session_id: SessionId::new(session).unwrap(),
                expected_seq: 0,
                header: Some(header(session)),
                facts,
            })
            .await
            .unwrap();
    }
    let runtime = Runtime::default();
    let root = runtime.root();
    let _store = root
        .apply(
            ResolvedFactory::linked(
                "fixture.store",
                "store",
                UpdateMode::Replayable,
                Arc::new(MemoryStoreFactory::new(store.clone())),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let _composition = root
        .apply(
            ResolvedFactory::linked(
                "fixture.composition",
                "composition",
                UpdateMode::Replayable,
                Arc::new(TestCompositionFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let kernel = root
        .apply(
            ResolvedFactory::linked(
                "fixture.kernel",
                "kernel",
                UpdateMode::Replayable,
                Arc::new(KernelFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let status = kernel.wait_settled().await;
    assert!(
        root.lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
            .is_some(),
        "{status:?}"
    );
    for session in ["settled", "orphan", "never-started"] {
        let page = store
            .read_facts(
                &SessionId::new(session).unwrap(),
                0,
                32,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        let results = page
            .facts
            .iter()
            .filter_map(|f| match f.body() {
                SessionFactBody::ToolResult { result, .. } => Some(result),
                _ => None,
            })
            .collect::<Vec<_>>();
        if session == "settled" {
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].value, "original result");
            assert!(results[0].concludes_turn);
        } else {
            assert!(results.is_empty());
        }
        let SessionFactBody::TurnTerminal {
            outcome: TurnOutcome::Interrupted { effect, .. },
            ..
        } = page.facts.last().unwrap().body()
        else {
            panic!("expected interrupted terminal")
        };
        assert_eq!(*effect, (session == "orphan").then_some(EffectKind::Tool));
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn recovery_requires_rejection_source_but_not_execution_settings() {
    for with_source in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let session = SessionId::new("rejection-recovery").unwrap();
        let turn = TurnId::new("turn").unwrap();
        let facts = rejection_recovery_facts(&turn, with_source);
        store
            .append(AppendBatch {
                session_id: session.clone(),
                expected_seq: 0,
                header: Some(header(session.as_str())),
                facts: facts.into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
        let recovered =
            AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
                .await;
        if with_source {
            let kernel = recovered.unwrap();
            assert!(matches!(
                kernel.outcome(&session, &turn).await.unwrap(),
                Some(TurnOutcome::Interrupted { .. })
            ));
        } else {
            assert!(matches!(
                recovered,
                Err(rsi_agent_kernel::KernelError::Invariant(_))
            ));
            assert_eq!(
                store
                    .read_facts(
                        &session,
                        0,
                        256,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap()
                    .facts
                    .len(),
                2
            );
        }
    }
}

fn rejection_recovery_facts(turn: &TurnId, with_source: bool) -> Vec<SessionFact> {
    let effect = EffectId::new("model").unwrap();
    let mut facts = vec![accepted_fact(1, turn)];
    if with_source {
        let mut prepared = snapshot();
        prepared.language_settings = None;
        facts.push(
            SessionFact::new(
                2,
                2,
                SessionFactBody::ModelIntent {
                    evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                        reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                    },
                    price_quote: None,
                    purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                    turn_id: turn.clone(),
                    effect_id: effect.clone(),
                    snapshot: prepared,
                },
            )
            .unwrap(),
        );
        facts.push(model_started_fact(3, turn, &effect));
        facts.push(
            SessionFact::new(
                4,
                4,
                SessionFactBody::ModelAttemptSettled {
                    turn_id: turn.clone(),
                    effect_id: effect.clone(),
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
                                reason: rsi_ai_protocol::FinishReason::ToolCalls,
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
        );
    }
    let seq = facts.len() as u64 + 1;
    facts.push(
        SessionFact::new(
            seq,
            seq,
            SessionFactBody::ToolRejected {
                additional_contexts: Vec::new(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: effect.clone(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                turn_id: turn.clone(),
                effect_id: EffectId::new("denied").unwrap(),
                identity: ToolResultIdentity::new("owner", "request", "call", "a".repeat(64))
                    .unwrap(),
                name: "read".into(),
                arguments: serde_json::json!({}).try_into().unwrap(),
                rejection: rsi_agent_session_protocol::ToolRejection::PolicyDenied {
                    contribution_id: rsi_agent_session_protocol::ContributionId::new("deny")
                        .unwrap(),
                    reason: "denied".into(),
                },
            },
        )
        .unwrap(),
    );
    if with_source {
        prepared_history(facts)
    } else {
        facts
    }
}

#[derive(Debug)]
struct NamedFailure(&'static str);

#[async_trait]
impl TurnFinalizer for NamedFailure {
    async fn finalize(
        &self,
        _: &TurnFinalizationContext,
    ) -> rsi_agent_turn_protocol::FinalizationResult<TurnFinalizationReport> {
        Err(TurnFinalizationError::Failed {
            code: self.0.into(),
            message: self.0.into(),
        })
    }
}

#[tokio::test]
async fn finalizer_reorder_changes_adjudication_without_restarting_contributors() {
    let runtime = Runtime::default();
    let root = runtime.root();
    let first_position = root.child_position().unwrap();
    let second_position = root.child_position().unwrap();
    let (first, first_context) = rsi_agent_testkit::activate_contribution_owner(
        &root.with_child_position(&first_position).unwrap(),
    )
    .await
    .unwrap();
    let (second, second_context) = rsi_agent_testkit::activate_contribution_owner(
        &root.with_child_position(&second_position).unwrap(),
    )
    .await
    .unwrap();
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let _second_lease = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &second_context.registration_context().unwrap(),
        "second".into(),
        Arc::new(NamedFailure("second")),
    )
    .unwrap();
    let first_lease = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &first_context.registration_context().unwrap(),
        "first".into(),
        Arc::new(NamedFailure("first")),
    )
    .unwrap();
    let context = TurnFinalizationContext {
        session_id: SessionId::new("session-order").unwrap(),
        turn_id: TurnId::new("turn-order").unwrap(),
        job_scope: None,
    };
    let check = async |name: &str| {
        assert_eq!(
            rsi_agent_turn_protocol::TurnFinalization::finalize(&kernel, &context).await,
            Err(TurnFinalizationError::Failed {
                code: name.into(),
                message: name.into()
            }),
        );
    };
    check("first").await;
    let original = second.snapshot().generation;
    root.reorder_children(&[second_position.clone(), first_position.clone()])
        .unwrap();
    check("second").await;
    assert!(first.dispose().await.is_clean());
    let (_, replacement) = rsi_agent_testkit::activate_contribution_owner(
        &root.with_child_position(&first_position).unwrap(),
    )
    .await
    .unwrap();
    let _replacement_lease = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &replacement.registration_context().unwrap(),
        "first".into(),
        Arc::new(NamedFailure("replacement")),
    )
    .unwrap();
    drop(first_lease);
    root.reorder_children(&[first_position, second_position])
        .unwrap();
    check("replacement").await;
    assert_eq!(second.snapshot().generation, original);
    assert!(first_context.registration_context().is_err());
    assert!(second.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn finalizer_registry_rejects_foreign_runtime_capacity_and_shutdown() {
    let runtime = Runtime::default();
    let other = Runtime::default();
    let (_, owner) = rsi_agent_testkit::activate_contribution_owner(&runtime.root())
        .await
        .unwrap();
    let (_, foreign) = rsi_agent_testkit::activate_contribution_owner(&other.root())
        .await
        .unwrap();
    let credential = owner.registration_context().unwrap();
    let foreign = foreign.registration_context().unwrap();
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let register = |credential: &rsi_meta::RegistrationContext, name: String| {
        rsi_agent_turn_protocol::TurnFinalization::register(
            &kernel,
            credential,
            name,
            Arc::new(NamedFailure("failure")),
        )
    };
    let mut leases = vec![register(&credential, "first".into()).unwrap()];
    assert!(register(&foreign, "foreign".into()).is_err());
    // Both Runtimes issued their first ID. Neither failed undo may withdraw the live hook.
    assert!(register(&credential, "first".into()).is_err());
    for i in 1..rsi_agent_turn_protocol::MAXIMUM_TURN_FINALIZERS {
        leases.push(register(&credential, format!("hook-{i}")).unwrap());
    }
    assert!(register(&credential, "overflow".into()).is_err());
    drop(leases.pop());
    leases.push(register(&credential, "replacement".into()).unwrap());
    drop(leases);
    // Emptying a live registry does not transfer it to another Runtime.
    assert!(register(&foreign, "foreign".into()).is_err());
    let worker = kernel.start_workers();
    kernel.shutdown(worker).await.unwrap();
    assert!(register(&credential, "after-shutdown".into()).is_err());
    assert!(runtime.shutdown().await.is_clean());
    assert!(other.shutdown().await.is_clean());
}

#[tokio::test]
async fn recovery_appends_interrupted_for_a_started_external_effect_and_never_requeues_it() {
    assert_started_effect_repair(Arc::new(MemoryStore::new())).await;
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn sqlite_recovery_keeps_one_interruption_and_its_control_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let store = rsi_agent_store_sqlite::SqliteStore::open(dir.path().join("store")).unwrap();
    assert_started_effect_repair(Arc::new(store)).await;
}

async fn assert_started_effect_repair(store: Arc<dyn SessionStore>) {
    let session = SessionId::new("session-recovery").unwrap();
    let turn = TurnId::new("turn-recovery").unwrap();
    let effect = EffectId::new("effect-recovery").unwrap();
    let facts = vec![
        SessionFact::new(
            1,
            1,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: turn.clone(),
                text: "hello".into(),
                model: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap(),
        SessionFact::new(
            2,
            2,
            SessionFactBody::ModelIntent {
                evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                    reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                },
                price_quote: None,
                purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                turn_id: turn.clone(),
                effect_id: effect.clone(),
                snapshot: snapshot(),
            },
        )
        .unwrap(),
        SessionFact::new(
            3,
            3,
            SessionFactBody::ModelStarted {
                turn_id: turn.clone(),
                effect_id: effect,
            },
        )
        .unwrap(),
    ];
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header("session-recovery")),
            facts: prepared_history(facts)
                .into_iter()
                .map(Into::into)
                .collect(),
        })
        .await
        .unwrap();
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let page = store.list_open_turns(&session, 0, 1).await.unwrap();
    assert!(page.turns.is_empty());
    assert_eq!(page.durable_control_seq, 1);
    assert_eq!(
        kernel.outcome(&session, &turn).await.unwrap(),
        Some(TurnOutcome::Interrupted {
            effect: Some(EffectKind::Model),
            reason: "Kernel recovery found a turn without a durable terminal Fact".into(),
        })
    );
    let repaired = store
        .read_facts(
            &session,
            6,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(repaired.facts.len(), 1);
    assert!(matches!(
        repaired.facts[0].body(),
        SessionFactBody::TurnTerminal {
            outcome: TurnOutcome::Interrupted {
                effect: Some(EffectKind::Model),
                ..
            },
            ..
        }
    ));
    let _lease = kernel.register("executor".into()).unwrap();
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert!(
        kernel
            .claim("executor", cancellation)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn startup_recovery_repairs_open_turns_without_resolving_the_preset() {
    let store = Arc::new(MemoryStore::new());
    let session = SessionId::new("session-recovery-unavailable-preset").unwrap();
    let turn = TurnId::new("turn-recovery-unavailable-preset").unwrap();
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: (vec![accepted_fact(1, &turn)])
                .into_iter()
                .map(Into::into)
                .collect(),
        })
        .await
        .unwrap();
    let composition = Arc::new(MutableComposition::new('a'));
    composition.set_unavailable();
    let composition_contract: Arc<dyn AgentComposition> = composition.clone();

    let observed = Arc::new(FactReadRaceStore::new(store.clone()));
    *observed.count_control_reads_for.lock().unwrap() = Some(session.clone());
    let kernel = AgentKernel::recover_with_clock(
        observed.clone(),
        composition_contract,
        Arc::new(FixedClock),
    )
    .await
    .expect("startup repair must not require an executable Agent preset");
    assert_eq!(observed.control_read_attempts.load(Ordering::Acquire), 0);
    assert_eq!(store.open_turn_read_count(), 1);
    assert_eq!(store.history_read_counts().0, 0);

    assert!(matches!(
        kernel.outcome(&session, &turn).await.unwrap(),
        Some(TurnOutcome::Interrupted { effect: None, .. })
    ));
    assert_eq!(composition.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn recovery_preserves_a_durable_cancellation_classification() {
    let store = Arc::new(MemoryStore::new());
    let session = SessionId::new("session-recovery-cancelled").unwrap();
    let turn = TurnId::new("turn-recovery-cancelled").unwrap();
    store
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header("session-recovery-cancelled")),
            facts: (vec![
                SessionFact::new(
                    1,
                    1,
                    SessionFactBody::TurnAccepted {
                        reasoning_effort: None,
                        turn_id: turn.clone(),
                        text: "hello".into(),
                        model: None,
                        sandbox: SandboxMode::WorkspaceWrite,
                        require_approval: false,
                    },
                )
                .unwrap(),
                SessionFact::new(
                    2,
                    2,
                    SessionFactBody::CancelRequested {
                        turn_id: turn.clone(),
                        reason: Some("stop".into()),
                    },
                )
                .unwrap(),
            ])
            .into_iter()
            .map(Into::into)
            .collect(),
        })
        .await
        .unwrap();

    let kernel = kernel(store.clone()).await;
    assert_eq!(
        kernel.outcome(&session, &turn).await.unwrap(),
        Some(TurnOutcome::Cancelled)
    );
    let repaired = store
        .read_facts(
            &session,
            2,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(matches!(
        repaired.facts.as_slice(),
        [fact]
            if matches!(
                fact.body(),
                SessionFactBody::TurnTerminal {
                    outcome: TurnOutcome::Cancelled,
                    ..
                }
            )
    ));
}

#[tokio::test]
async fn recovery_preserves_a_durable_max_tokens_terminal() {
    let store = Arc::new(MemoryStore::new());
    let initial = kernel(store.clone()).await;
    let workers = initial.start_workers();
    submit(&initial, "recovery-max-tokens", "work").await;
    let lease = initial.register("worker".into()).unwrap();
    let claim = initial
        .claim("worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    tool_origin::prepare_claimed_inputs(&initial, &claim).await;
    let session = claim.session_id().clone();
    let turn = claim.turn_id().clone();
    for body in super::model_attempts::source_bodies(&turn) {
        tool_origin::flush_bodies(&initial, &claim, vec![body]).await;
    }
    initial
        .finish_turn(&claim, &TurnOutcome::MaxTokens)
        .await
        .unwrap();
    drop(lease);
    initial.shutdown(workers).await.unwrap();
    drop(initial);
    let restored = kernel(store.clone()).await;
    assert_eq!(
        restored.outcome(&session, &turn).await.unwrap(),
        Some(TurnOutcome::MaxTokens)
    );
    assert_eq!(
        store
            .read_facts(
                &session,
                0,
                16,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .facts
            .len(),
        8
    );
}

#[tokio::test]
async fn rejected_kernel_shutdown_registration_releases_the_store() {
    let store = Arc::new(MemoryStore::new());
    let retained = Arc::downgrade(&store);
    let mut limits = rsi_meta::RuntimeLimits::default();
    // Admit the eight Local supplies but reject the final shutdown callback.
    limits.topology.maximum_effects_per_fiber = 8;
    let runtime = Runtime::new(limits).unwrap();
    let root = runtime.root();
    for factory in [
        ResolvedFactory::linked(
            "fixture.store",
            "store",
            UpdateMode::Replayable,
            Arc::new(MemoryStoreFactory::new(store)),
        ),
        ResolvedFactory::linked(
            "fixture.composition",
            "composition",
            UpdateMode::Replayable,
            Arc::new(TestCompositionFactory),
        ),
    ] {
        root.apply(factory, Value::Null).await.unwrap();
    }
    let kernel = root
        .apply(
            ResolvedFactory::linked(
                "fixture.kernel",
                "kernel",
                UpdateMode::Replayable,
                Arc::new(KernelFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let status = kernel.wait_settled().await;
    assert!(
        matches!(status.state, rsi_meta::FiberState::Failed(_)),
        "{status:?}"
    );
    assert!(
        root.lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
            .is_none()
    );
    assert!(runtime.shutdown().await.is_clean());
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while retained.upgrade().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("a failed Kernel activation must not leave workers holding the Store");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The plugin lifecycle regression keeps its complete dependency activation and withdrawal visible.
async fn ordinary_factory_waits_for_store_and_withdraws_all_turn_contracts() {
    let runtime = Runtime::default();
    let kernel_fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.agent.kernel",
                "kernel",
                UpdateMode::Replayable,
                Arc::new(KernelFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
            .is_none()
    );
    let store = Arc::new(MemoryStore::new());
    let store_fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.agent.store.memory",
                "store",
                UpdateMode::Replayable,
                Arc::new(MemoryStoreFactory::new(store)),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
            .is_none()
    );
    let composition_fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "test.agent.composition",
                "composition",
                UpdateMode::Replayable,
                Arc::new(TestCompositionFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();

    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
            .is_some()
    );
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnExecutionContract>()
            .is_some()
    );
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnFinalizationContract>()
            .is_some()
    );
    assert!(kernel_fiber.dispose().await.is_clean());
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
            .is_none()
    );
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnExecutionContract>()
            .is_none()
    );
    assert!(
        runtime
            .root()
            .lookup_local::<rsi_agent_turn_protocol::TurnFinalizationContract>()
            .is_none()
    );
    assert!(store_fiber.dispose().await.is_clean());
    assert!(composition_fiber.dispose().await.is_clean());
}

#[tokio::test]
async fn finalizers_are_effect_owned_concurrent_and_resolve_failures_by_registration_order() {
    let runtime = Runtime::default();
    let (_owner, owner_context) = rsi_agent_testkit::activate_contribution_owner(&runtime.root())
        .await
        .unwrap();
    let credential = owner_context.registration_context().unwrap();
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let make = |name, fail| {
        Arc::new(RecordingFinalizer {
            name,
            calls: calls.clone(),
            fail,
        }) as Arc<dyn TurnFinalizer>
    };
    let first = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "first".into(),
        make("first", false),
    )
    .unwrap();
    let failing = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "failing".into(),
        make("failing", true),
    )
    .unwrap();
    let _never = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "never".into(),
        make("never", false),
    )
    .unwrap();
    assert!(matches!(
        rsi_agent_turn_protocol::TurnFinalization::register(
            &kernel,
            &credential,
            "first".into(),
            make("duplicate", false)
        ),
        Err(TurnFinalizationError::Invalid(_))
    ));

    let session = SessionId::new("session-finalizers").unwrap();
    let turn = TurnId::new("turn-finalizers").unwrap();
    let context = TurnFinalizationContext {
        session_id: session,
        turn_id: turn,
        job_scope: None,
    };
    assert_eq!(
        rsi_agent_turn_protocol::TurnFinalization::finalize(&kernel, &context).await,
        Err(TurnFinalizationError::Failed {
            code: "test.failed".into(),
            message: "test finalizer failed".into(),
        })
    );
    let mut observed = calls.lock().unwrap().clone();
    observed.sort_unstable();
    assert_eq!(observed, vec!["failing", "first", "never"]);

    calls.lock().unwrap().clear();
    drop(failing);
    let _replacement = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "failing".into(),
        make("replacement", false),
    )
    .unwrap();
    rsi_agent_turn_protocol::TurnFinalization::finalize(&kernel, &context)
        .await
        .unwrap();
    let mut observed = calls.lock().unwrap().clone();
    observed.sort_unstable();
    assert_eq!(observed, vec!["first", "never", "replacement"]);

    calls.lock().unwrap().clear();
    drop(first);
    rsi_agent_turn_protocol::TurnFinalization::finalize(&kernel, &context)
        .await
        .unwrap();
    let mut observed = calls.lock().unwrap().clone();
    observed.sort_unstable();
    assert_eq!(observed, vec!["never", "replacement"]);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn finalizer_snapshot_starts_every_hook_before_waiting_and_contains_panics() {
    let runtime = Runtime::default();
    let (_owner, owner_context) = rsi_agent_testkit::activate_contribution_owner(&runtime.root())
        .await
        .unwrap();
    let credential = owner_context.registration_context().unwrap();
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let entered = Arc::new(AtomicUsize::new(0));
    let entered_changed = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let make = |fail| {
        Arc::new(CoordinatedFinalizer {
            entered: Arc::clone(&entered),
            entered_changed: Arc::clone(&entered_changed),
            release: Arc::clone(&release),
            fail,
        }) as Arc<dyn TurnFinalizer>
    };
    let one = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "one".into(),
        make(false),
    )
    .unwrap();
    let two = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "two".into(),
        make(true),
    )
    .unwrap();
    let three = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "three".into(),
        make(false),
    )
    .unwrap();
    let context = TurnFinalizationContext {
        session_id: SessionId::new("session-concurrent-finalizers").unwrap(),
        turn_id: TurnId::new("turn-concurrent-finalizers").unwrap(),
        job_scope: None,
    };
    let concurrent_kernel = kernel.clone();
    let concurrent_context = context.clone();
    let finalization = tokio::spawn(async move {
        rsi_agent_turn_protocol::TurnFinalization::finalize(&concurrent_kernel, &concurrent_context)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let notified = entered_changed.notified();
            if entered.load(Ordering::Acquire) == 3 {
                break;
            }
            notified.await;
        }
    })
    .await
    .expect("all finalizers must start concurrently");
    drop((one, two, three));
    assert!(
        rsi_agent_turn_protocol::TurnFinalization::finalize(&kernel, &context)
            .await
            .unwrap()
            .completion_blocker()
            .is_none()
    );
    release.notify_waiters();
    assert!(matches!(
        finalization.await.unwrap(),
        Err(TurnFinalizationError::Failed { code, .. }) if code == "test.concurrent_failure"
    ));

    let calls = Arc::new(Mutex::new(Vec::new()));
    let _panic = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "panic".into(),
        Arc::new(PanickingFinalizer),
    )
    .unwrap();
    let _after = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &credential,
        "after-panic".into(),
        Arc::new(RecordingFinalizer {
            name: "after-panic",
            calls: Arc::clone(&calls),
            fail: false,
        }),
    )
    .unwrap();
    assert!(matches!(
        rsi_agent_turn_protocol::TurnFinalization::finalize(&kernel, &context).await,
        Err(TurnFinalizationError::Failed { code, .. }) if code == "turn.finalizer_panic"
    ));
    assert_eq!(*calls.lock().unwrap(), vec!["after-panic"]);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Both startup attempts and the failure barrier prove one durable history.
async fn partial_recovery_restarts_after_the_last_correlated_terminal_without_rewriting_it() {
    let memory = Arc::new(MemoryStore::new());
    let session = SessionId::new("partial-terminal-recovery").unwrap();
    let first = TurnId::new("first-recovery-turn").unwrap();
    let second = TurnId::new("second-recovery-turn").unwrap();
    let accepted = |seq, turn_id| {
        Arc::new(
            SessionFact::new(
                seq,
                1,
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id,
                    text: "unfinished".into(),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap(),
        )
    };
    memory
        .append(AppendBatch {
            session_id: session.clone(),
            expected_seq: 0,
            header: Some(header(session.as_str())),
            facts: vec![
                accepted(1, first.clone()),
                accepted(2, second.clone()),
                Arc::new(
                    SessionFact::new(
                        3,
                        1,
                        SessionFactBody::CancelRequested {
                            turn_id: second.clone(),
                            reason: None,
                        },
                    )
                    .unwrap(),
                ),
            ],
        })
        .await
        .unwrap();
    let observed = Arc::new(FactReadRaceStore::new(memory.clone()));
    observed.pause_next_agent_commit_after_apply();
    let recovering = tokio::spawn({
        let observed = observed.clone();
        async move {
            AgentKernel::recover_with_clock(observed, composition(), Arc::new(FixedClock)).await
        }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        observed.wait_until_agent_commit_is_applied(),
    )
    .await
    .unwrap();
    let first_boundary = memory.read_turn_boundary(&session, &first).await.unwrap();
    assert!(matches!(
        first_boundary.terminal().unwrap().body(),
        SessionFactBody::TurnTerminal {
            outcome: TurnOutcome::Interrupted { .. },
            ..
        }
    ));
    let first_marker = memory
        .read_controls(
            &session,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .records;
    assert_eq!(first_marker.len(), 1);
    assert_eq!(
        memory
            .list_open_turns(&session, 0, 8)
            .await
            .unwrap()
            .turns
            .len(),
        1
    );
    memory.fail_next_appends(1);
    observed.release_applied_agent_commit();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), recovering)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    let recovered =
        AgentKernel::recover_with_clock(memory.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let controls = memory
        .read_controls(
            &session,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(controls.records.len(), 2);
    assert_eq!(controls.records[0], first_marker[0]);
    assert!(
        matches!(controls.records[1].body(), AgentControlRecordBody::TurnBoundaryRecorded { turn_id, terminal_fact_seq: 5 } if turn_id == &second)
    );
    assert_eq!(
        recovered.outcome(&session, &second).await.unwrap(),
        Some(TurnOutcome::Cancelled)
    );
    assert_eq!(
        memory
            .read_turn_boundary(&session, &first)
            .await
            .unwrap()
            .terminal(),
        first_boundary.terminal()
    );
    assert!(
        memory
            .list_open_turns(&session, 0, 8)
            .await
            .unwrap()
            .turns
            .is_empty()
    );
    let worker = recovered.start_workers();
    recovered.shutdown(worker).await.unwrap();
}

#[derive(Debug)]
struct UnknownFinalizer;
#[async_trait]
impl TurnFinalizer for UnknownFinalizer {
    async fn finalize(
        &self,
        _: &TurnFinalizationContext,
    ) -> rsi_agent_turn_protocol::FinalizationResult<TurnFinalizationReport> {
        Err(TurnFinalizationError::OutcomeUnknown)
    }
}
#[tokio::test]
async fn uncertain_effect_wins_over_earlier_finalizer_failure_after_all_hooks_settle() {
    let runtime = Runtime::default();
    let (owner, context) = rsi_agent_testkit::activate_contribution_owner(&runtime.root())
        .await
        .unwrap();
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let registration = context.registration_context().unwrap();
    let failed = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &registration,
        "first".into(),
        Arc::new(NamedFailure("ordinary")),
    )
    .unwrap();
    let unknown = rsi_agent_turn_protocol::TurnFinalization::register(
        &kernel,
        &registration,
        "second".into(),
        Arc::new(UnknownFinalizer),
    )
    .unwrap();
    assert_eq!(
        rsi_agent_turn_protocol::TurnFinalization::finalize(
            &kernel,
            &TurnFinalizationContext {
                session_id: SessionId::new("uncertain").unwrap(),
                turn_id: TurnId::new("turn").unwrap(),
                job_scope: None,
            }
        )
        .await,
        Err(TurnFinalizationError::OutcomeUnknown)
    );
    drop((failed, unknown));
    assert!(owner.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct PanickingActivityObserver;

impl rsi_meta::ContainedEmitEventHandler<rsi_agent_turn_protocol::SessionActivityEvent>
    for PanickingActivityObserver
{
    fn handle(&self, _event: &rsi_agent_turn_protocol::SessionActivityEvent) {
        panic!("post-commit activity observer panic");
    }
}

#[derive(Debug)]
struct CountingActivityObserver(std::sync::atomic::AtomicUsize);

impl rsi_meta::ContainedEmitEventHandler<rsi_agent_turn_protocol::SessionActivityEvent>
    for CountingActivityObserver
{
    fn handle(&self, _event: &rsi_agent_turn_protocol::SessionActivityEvent) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

#[tokio::test]
async fn panicking_activity_observer_neither_starves_later_observers_nor_fails_durable_commit() {
    let store = Arc::new(MemoryStore::new());
    let runtime = Runtime::default();
    let root = runtime.root();
    let _store = root
        .apply(
            ResolvedFactory::linked(
                "fixture.store",
                "store",
                UpdateMode::Replayable,
                Arc::new(MemoryStoreFactory::new(store.clone())),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let _composition = root
        .apply(
            ResolvedFactory::linked(
                "fixture.composition",
                "composition",
                UpdateMode::Replayable,
                Arc::new(TestCompositionFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let (observer_owner, observer_ctx) = rsi_agent_testkit::activate_contribution_owner(&root)
        .await
        .unwrap();
    let _panicking = observer_ctx
        .on_contained_emit::<rsi_agent_turn_protocol::SessionActivityEvent, _>(
            Arc::new(PanickingActivityObserver),
            rsi_meta::LocalEventOptions::default(),
        )
        .unwrap();
    let delivered = Arc::new(CountingActivityObserver(
        std::sync::atomic::AtomicUsize::new(0),
    ));
    let _healthy = observer_ctx
        .on_contained_emit::<rsi_agent_turn_protocol::SessionActivityEvent, _>(
            Arc::clone(&delivered),
            rsi_meta::LocalEventOptions::default(),
        )
        .unwrap();
    let kernel_fiber = root
        .apply(
            ResolvedFactory::linked(
                "fixture.kernel",
                "kernel",
                UpdateMode::Replayable,
                Arc::new(KernelFactory),
            ),
            Value::Null,
        )
        .await
        .unwrap();
    let _ = kernel_fiber.wait_settled().await;
    let turn_service = root
        .lookup_local::<rsi_agent_turn_protocol::TurnServiceContract>()
        .expect("Kernel published TurnService");

    let session_id = SessionId::new("contained-activity-commit").unwrap();
    let submitted = turn_service
        .submit(SubmitTurn {
            session: fresh(header("contained-activity-commit")),
            turn_id: TurnId::new("turn-1").unwrap(),
            text: "verify post-commit observer isolation".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .expect("post-commit observer panic must not fail durable Turn submission");
    assert_eq!(submitted.session_id, session_id);
    assert_eq!(delivered.0.load(std::sync::atomic::Ordering::Acquire), 1);
    assert_eq!(
        turn_service.activity_observer_health(),
        rsi_agent_turn_protocol::ActivityObserverHealth {
            failures: 1,
            payload_drop_panics: 0,
        }
    );

    let page = store
        .read_facts(
            &session_id,
            0,
            16,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let accepted_count = page
        .facts
        .iter()
        .filter(|fact| matches!(fact.body(), SessionFactBody::TurnAccepted { .. }))
        .count();
    assert_eq!(accepted_count, 1, "Turn must be committed exactly once");

    drop(observer_ctx);
    assert!(observer_owner.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}
