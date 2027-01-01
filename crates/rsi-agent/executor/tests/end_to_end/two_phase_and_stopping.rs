use super::*;
use rsi_agent_composition_protocol::{
    ContributionContext, ContributionKind, ContributionRegistration, ContributionResult,
    NamedPromptSection, RequestCallbacks, RequestInputContext, RequestToolCatalog,
    RequestToolSource, ToolAroundContributor, ToolContinuation, ToolPolicy, ToolPolicyDecision,
    ToolPolicyRequest,
};
use rsi_agent_prompt_assembly::{PromptRegistry, PromptSection, PromptText, TextDeclaration};
use rsi_agent_session_protocol::{
    AgentMessage, AgentMessageContent, AgentMessageSource, ContributionId, InputClaimRef,
    MessageAttribution, MessageDelivery, MessageId, MessageOptions, PreparedInput,
    StepInputDecision, StepPrompt, ToolRejection,
};
use rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES as FACT_PAGE_BYTES;
use rsi_agent_turn_protocol::{MessageState, SubmitMessage};
use rsi_tools_protocol::{
    AroundTool, ColdToolReceiptSink, PendingToolApproval, ToolBody, ToolContent, ToolDecision,
    ToolGate, ToolMiddleware, ToolOutputDeclaration, ToolResultIdentity,
};

#[derive(Debug)]
struct StaticToolPolicy {
    decision: ToolPolicyDecision,
}

#[async_trait]
impl ToolPolicy for StaticToolPolicy {
    async fn decide(
        &self,
        _context: &ContributionContext,
        _request: &ToolPolicyRequest<'_>,
        _cancellation: CancellationToken,
    ) -> ContributionResult<ToolPolicyDecision> {
        Ok(self.decision.clone())
    }
}

#[derive(Debug)]
struct OuterAround {
    trace: Arc<Mutex<Vec<&'static str>>>,
    executions: Arc<AtomicUsize>,
}

#[async_trait]
impl ToolAroundContributor for OuterAround {
    async fn execute(&self, next: ToolContinuation<'_>) -> rsi_tools_protocol::Result<ToolResult> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("outer:enter");
        let result = next.run().await?;
        self.trace.lock().unwrap().push("outer:exit");
        Ok(result)
    }
}

#[derive(Debug)]
struct InnerContinuation {
    trace: Arc<Mutex<Vec<&'static str>>>,
    executions: Arc<AtomicUsize>,
}

#[async_trait]
impl AroundTool for InnerContinuation {
    async fn execute(
        self: Box<Self>,
        body: ToolBody<'_>,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("inner:enter");
        let result = body.run().await?;
        self.trace.lock().unwrap().push("inner:exit");
        Ok(result)
    }
}

#[derive(Debug)]
struct TracedTool {
    trace: Arc<Mutex<Vec<&'static str>>>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ToolExecutor for TracedTool {
    async fn execute(
        &self,
        arguments: ToolArguments,
        _execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("body");
        let text = format!("executed:{}", *arguments);
        ToolResult::new(
            arguments.into_value(),
            vec![ToolContent::Text { text }],
            false,
        )
    }
}

#[derive(Debug, Default)]
struct RecordedColdReceipts {
    records: Mutex<Vec<(String, String, ToolResultIdentity, ToolResult)>>,
}

#[async_trait]
impl ColdToolReceiptSink for RecordedColdReceipts {
    async fn record(
        &self,
        session_id: &str,
        effect_id: &str,
        identity: &ToolResultIdentity,
        result: &ToolResult,
    ) -> rsi_tools_protocol::Result<()> {
        self.records.lock().unwrap().push((
            session_id.to_owned(),
            effect_id.to_owned(),
            identity.clone(),
            result.clone(),
        ));
        Ok(())
    }
}

#[derive(Clone, Debug)]
enum MiddlewareBehavior {
    AskThenTamperDigest {
        trace: Arc<Mutex<Vec<&'static str>>>,
        executions: Arc<AtomicUsize>,
    },
    ShortCircuit {
        sink: Arc<RecordedColdReceipts>,
    },
    AskThenVerifiedAround {
        trace: Arc<Mutex<Vec<&'static str>>>,
        executions: Arc<AtomicUsize>,
    },
}

#[derive(Debug)]
struct PendingReview {
    expected_sha256: String,
    tamper_digest: bool,
    trace: Arc<Mutex<Vec<&'static str>>>,
    executions: Arc<AtomicUsize>,
}

#[async_trait]
impl PendingToolApproval for PendingReview {
    async fn withdrawn(&mut self) {
        std::future::pending::<()>().await;
    }

    async fn answer(
        self: Box<Self>,
        allow: bool,
        _stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolDecision> {
        if !allow {
            return Ok(ToolDecision::Denied {
                reason: "denied in review".into(),
                additional_contexts: Vec::new(),
            });
        }
        let request_sha256 = if self.tamper_digest {
            "f".repeat(64)
        } else {
            self.expected_sha256
        };
        Ok(ToolDecision::ReadyWithVerifiedDigest {
            request_sha256,
            continuation: Box::new(InnerContinuation {
                trace: self.trace,
                executions: self.executions,
            }),
        })
    }
}

#[derive(Debug)]
struct TwoPhaseMiddleware {
    behavior: MiddlewareBehavior,
}

#[async_trait]
impl ToolMiddleware for TwoPhaseMiddleware {
    async fn prepare(
        self: Arc<Self>,
        invocation: &rsi_tools_protocol::ToolInvocation,
        _output: Option<&ToolOutputDeclaration>,
        _stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolGate> {
        let digest = invocation.request_sha256().to_owned();
        match &self.behavior {
            MiddlewareBehavior::AskThenTamperDigest { trace, executions } => Ok(ToolGate::Ask {
                reason: "review before tampered continuation".into(),
                pending: Box::new(PendingReview {
                    expected_sha256: digest,
                    tamper_digest: true,
                    trace: trace.clone(),
                    executions: executions.clone(),
                }),
            }),
            MiddlewareBehavior::ShortCircuit { sink } => {
                let result = ToolResult::new(
                    json!({"cached": true}),
                    vec![ToolContent::Text {
                        text: "short-circuited-result".into(),
                    }],
                    false,
                )?;
                Ok(ToolGate::Decided(ToolDecision::ShortCircuit {
                    contribution_id: "ext.short-circuit".into(),
                    result,
                    cold_receipt: Some(sink.clone()),
                }))
            }
            MiddlewareBehavior::AskThenVerifiedAround { trace, executions } => Ok(ToolGate::Ask {
                reason: "review before verified continuation".into(),
                pending: Box::new(PendingReview {
                    expected_sha256: digest,
                    tamper_digest: false,
                    trace: trace.clone(),
                    executions: executions.clone(),
                }),
            }),
        }
    }
}

#[derive(Debug)]
struct MiddlewareSource {
    catalogs: Arc<dyn rsi_tools_protocol::ToolCatalogProvider>,
    middleware: Arc<dyn ToolMiddleware>,
}

#[async_trait]
impl RequestToolSource for MiddlewareSource {
    async fn capture(
        &self,
        _header: &SessionHeader,
        _selection: &rsi_agent_session_protocol::ModelSelection,
        _reserved: &std::collections::BTreeSet<String>,
        _stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<RequestToolCatalog> {
        Ok(RequestToolCatalog {
            generation: "two-phase-gen".into(),
            registrations: std::collections::BTreeMap::new(),
            runtime: self.catalogs.begin_stage().unwrap().seal().unwrap(),
            instructions: String::new(),
            callbacks: None,
            middleware: Some(self.middleware.clone()),
        })
    }
}

fn native_short_circuit() -> ContributionRegistration {
    ContributionRegistration::new(
        ContributionId::new("policy.short").unwrap(),
        0,
        ContributionKind::ToolPolicy(
            ToolPolicyScope::All,
            Arc::new(StaticToolPolicy {
                decision: ToolPolicyDecision::ShortCircuit {
                    result: ToolResult::new(
                        json!({"short": true}),
                        vec![ToolContent::Text {
                            text: "short".into(),
                        }],
                        false,
                    )
                    .unwrap(),
                },
            }),
        ),
    )
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn two_phase_tool_policy_and_continuation() {
    // 1. Deny beats ShortCircuit and emits zero ToolStarted facts.
    {
        let stack = BaseStack::activate().await;
        let body_calls = Arc::new(AtomicUsize::new(0));
        let trace = Arc::new(Mutex::new(Vec::new()));
        let lease = stack
            .tool_registrar
            .register(ToolRegistration {
                definition: ToolDefinition::new("probe", "probe", json!({"type":"object"}))
                    .unwrap(),
                output: None,
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: Arc::new(TracedTool {
                    trace,
                    calls: body_calls.clone(),
                }),
            })
            .unwrap();
        let policy_fiber = contributions::install(
            &stack,
            vec![
                native_short_circuit(),
                ContributionRegistration::new(
                    ContributionId::new("policy.deny").unwrap(),
                    1,
                    ContributionKind::ToolPolicy(
                        ToolPolicyScope::All,
                        Arc::new(StaticToolPolicy {
                            decision: ToolPolicyDecision::Deny {
                                reason: "explicitly denied".into(),
                            },
                        }),
                    ),
                ),
            ],
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(tool_calls_script(&[("call-deny", "probe", r#"{"x":1}"#)])),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.deny", language).await;
        let executor = stack.activate_executor("executor-deny").await;
        let (submitted, outcome) = stack.submit_and_wait("test deny").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(body_calls.load(Ordering::SeqCst), 0);
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        assert!(
            !facts
                .iter()
                .any(|f| matches!(f.body(), SessionFactBody::ToolStarted { .. })),
            "Deny must emit zero ToolStarted facts"
        );
        assert!(facts.iter().any(|f| matches!(
            f.body(),
            SessionFactBody::ToolRejected {
                rejection: ToolRejection::PolicyDenied { contribution_id, reason },
                ..
            } if contribution_id.as_str() == "policy.deny" && reason == "explicitly denied"
        )));
        drop(lease);
        assert!(policy_fiber.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }

    // 2. Approval request_sha256 mismatch is rejected before ToolStarted.
    {
        let stack = BaseStack::activate().await;
        let body_calls = Arc::new(AtomicUsize::new(0));
        let inner_execs = Arc::new(AtomicUsize::new(0));
        let trace = Arc::new(Mutex::new(Vec::new()));
        let lease = stack
            .tool_registrar
            .register(ToolRegistration {
                definition: ToolDefinition::new("probe", "probe", json!({"type":"object"}))
                    .unwrap(),
                output: None,
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: Arc::new(TracedTool {
                    trace: trace.clone(),
                    calls: body_calls.clone(),
                }),
            })
            .unwrap();
        let source = Arc::new(MiddlewareSource {
            catalogs: stack
                .runtime
                .root()
                .lookup_local::<ToolCatalogProviderContract>()
                .unwrap(),
            middleware: Arc::new(TwoPhaseMiddleware {
                behavior: MiddlewareBehavior::AskThenTamperDigest {
                    trace: trace.clone(),
                    executions: inner_execs.clone(),
                },
            }),
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.tamper-middleware",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(tool_calls_script(&[("call-tamper", "probe", r#"{"x":2}"#)])),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.tamper", language).await;
        let executor = stack.activate_executor("executor-tamper").await;
        let (submitted, outcome) = stack.submit_and_wait("test tamper").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(body_calls.load(Ordering::SeqCst), 0);
        assert_eq!(inner_execs.load(Ordering::SeqCst), 0);
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        assert!(
            !facts
                .iter()
                .any(|f| matches!(f.body(), SessionFactBody::ToolStarted { .. })),
            "Tampered request_sha256 must reject before ToolStarted"
        );
        assert!(facts.iter().any(|f| matches!(
            f.body(),
            SessionFactBody::ToolRejected {
                rejection: ToolRejection::PolicyDenied { reason, .. },
                ..
            } if reason.contains("request digest changed")
        )));
        drop(lease);
        assert!(worker.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }

    // The selected short-circuit owns the complete receipt and never invokes the body.
    for native in [false, true] {
        let stack = BaseStack::activate().await;
        let policy = if native {
            Some(contributions::install(&stack, vec![native_short_circuit()]).await)
        } else {
            None
        };
        let body_calls = Arc::new(AtomicUsize::new(0));
        let trace = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(RecordedColdReceipts::default());
        let lease = stack
            .tool_registrar
            .register(ToolRegistration {
                definition: ToolDefinition::new("probe", "probe", json!({"type":"object"}))
                    .unwrap(),
                output: None,
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: Arc::new(TracedTool {
                    trace,
                    calls: body_calls.clone(),
                }),
            })
            .unwrap();
        let source = Arc::new(MiddlewareSource {
            catalogs: stack
                .runtime
                .root()
                .lookup_local::<ToolCatalogProviderContract>()
                .unwrap(),
            middleware: Arc::new(TwoPhaseMiddleware {
                behavior: MiddlewareBehavior::ShortCircuit { sink: sink.clone() },
            }),
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.short-circuit",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(tool_calls_script(&[("call-short", "probe", r#"{"x":3}"#)])),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.short", language).await;
        let executor = stack.activate_executor("executor-short").await;
        let (submitted, outcome) = stack.submit_and_wait("test short").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(body_calls.load(Ordering::SeqCst), 0);
        let receipts = sink.records.lock().unwrap().clone();
        let (source, expected) = if native {
            assert!(receipts.is_empty());
            ("policy.short", json!({"short":true}))
        } else {
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].0, submitted.session_id.as_str());
            ("ext.short-circuit", json!({"cached":true}))
        };
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        let mut stages = Vec::new();
        for fact in &facts {
            let (stage, effect_id, identity) = match fact.body() {
                SessionFactBody::ToolIntent {
                    effect_id,
                    identity,
                    ..
                } => ("intent", effect_id, identity),
                SessionFactBody::ToolStarted {
                    effect_id,
                    identity,
                    ..
                } => ("start", effect_id, identity),
                SessionFactBody::ToolResult {
                    effect_id,
                    identity,
                    result,
                    ..
                } => {
                    assert_eq!(result.value, expected);
                    ("result", effect_id, identity)
                }
                _ => continue,
            };
            assert_eq!(identity.short_circuit_contribution(), Some(source));
            assert_eq!(identity.invocation_id(), effect_id.as_str());
            assert_eq!(identity.call_id(), "call-short");
            if let Some(receipt) = receipts.first() {
                assert_eq!(&receipt.2, identity);
            }
            stages.push(stage);
        }
        assert_eq!(stages, ["intent", "start", "result"]);
        if let Some(policy) = policy {
            assert!(policy.dispose().await.is_clean());
        }
        drop(lease);
        assert!(worker.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }

    // 4. Outer native ToolAround + inner verified AroundTool continuation run strictly once.
    {
        let stack = BaseStack::activate().await;
        let body_calls = Arc::new(AtomicUsize::new(0));
        let outer_execs = Arc::new(AtomicUsize::new(0));
        let inner_execs = Arc::new(AtomicUsize::new(0));
        let trace = Arc::new(Mutex::new(Vec::new()));
        let lease = stack
            .tool_registrar
            .register(ToolRegistration {
                definition: ToolDefinition::new("probe", "probe", json!({"type":"object"}))
                    .unwrap(),
                output: None,
                run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                    std::time::Duration::from_secs(1),
                ),
                executor: Arc::new(TracedTool {
                    trace: trace.clone(),
                    calls: body_calls.clone(),
                }),
            })
            .unwrap();
        let around_fiber = contributions::install(
            &stack,
            vec![ContributionRegistration::new(
                ContributionId::new("native.outer").unwrap(),
                0,
                ContributionKind::ToolAround(Arc::new(OuterAround {
                    trace: trace.clone(),
                    executions: outer_execs.clone(),
                })),
            )],
        )
        .await;
        let source = Arc::new(MiddlewareSource {
            catalogs: stack
                .runtime
                .root()
                .lookup_local::<ToolCatalogProviderContract>()
                .unwrap(),
            middleware: Arc::new(TwoPhaseMiddleware {
                behavior: MiddlewareBehavior::AskThenVerifiedAround {
                    trace: trace.clone(),
                    executions: inner_execs.clone(),
                },
            }),
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.around-verified",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(tool_calls_script(&[(
                    "call-ok",
                    "probe",
                    r#"{"b":1,"a":2}"#,
                )])),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.around", language).await;
        let executor = stack.activate_executor("executor-around").await;
        let (_, outcome) = stack.submit_and_wait("test around").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(outer_execs.load(Ordering::SeqCst), 1);
        assert_eq!(inner_execs.load(Ordering::SeqCst), 1);
        assert_eq!(body_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            *trace.lock().unwrap(),
            [
                "outer:enter",
                "inner:enter",
                "body",
                "inner:exit",
                "outer:exit"
            ]
        );
        drop(lease);
        assert!(worker.dispose().await.is_clean());
        assert!(around_fiber.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }
}

#[derive(Debug)]
struct AssembledSteerCallbacks {
    sections: Vec<NamedPromptSection>,
    prepare_calls: AtomicUsize,
    stopping_calls: AtomicUsize,
    turns: Arc<dyn rsi_agent_turn_protocol::TurnService>,
    target_session: Mutex<Option<SessionId>>,
    steer_message_id: MessageId,
}

#[async_trait]
impl RequestCallbacks for AssembledSteerCallbacks {
    fn merge_into_prompt_assembler(&self) -> bool {
        true
    }

    fn named_prompt_sections(&self) -> &[NamedPromptSection] {
        &self.sections
    }

    async fn prepare(
        &self,
        context: &RequestInputContext<'_>,
        _stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<StepInputDecision> {
        self.prepare_calls.fetch_add(1, Ordering::SeqCst);
        let mut messages = Vec::new();
        for fact in context.claims {
            for ordinal in (0_u32..).take(fact.claimed_input_count()) {
                messages.push(PreparedInput::Claimed {
                    claim: InputClaimRef::new(fact.seq(), ordinal).unwrap(),
                });
            }
        }
        for offset in (1..=context.contributed.len()).rev() {
            messages.push(PreparedInput::Claimed {
                claim: InputClaimRef::preceding(offset + context.trailing_facts).unwrap(),
            });
        }
        Ok(StepInputDecision::enter(messages).unwrap())
    }

    async fn turn_stopping(
        &self,
        _stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<()> {
        let count = self.stopping_calls.fetch_add(1, Ordering::SeqCst);
        let session_id = self.target_session.lock().unwrap().clone();
        if count == 0
            && let Some(session_id) = session_id
        {
            let prepared = self.turns.prepare_resume(&session_id).await.unwrap();
            let message = AgentMessage {
                message_id: self.steer_message_id.clone(),
                source: AgentMessageSource::Application {
                    attribution: Some(MessageAttribution {
                        id: "ext.turn-stopping".into(),
                        source: json!({"hook": "turn-stopping"}),
                    }),
                },
                content: vec![AgentMessageContent::Text {
                    text: "same-turn stopping steer".into(),
                }],
                options: MessageOptions::default(),
            };
            // Submit once, and simulate lost-reply reconciliation via message_status.
            let submitted_receipt = self
                .turns
                .submit_message(SubmitMessage {
                    session: SubmitSession::Resume(prepared),
                    message,
                    delivery: MessageDelivery::NextStep,
                })
                .await
                .unwrap();
            let reconciled = self
                .turns
                .message_status(&session_id, &self.steer_message_id)
                .await
                .unwrap();
            assert_eq!(
                reconciled.accepted_control_seq,
                submitted_receipt.accepted_control_seq
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
struct AssembledSteerSource {
    catalogs: Arc<dyn rsi_tools_protocol::ToolCatalogProvider>,
    callbacks: Arc<AssembledSteerCallbacks>,
}

#[async_trait]
impl RequestToolSource for AssembledSteerSource {
    async fn await_input_preparer(
        &self,
        header: &SessionHeader,
    ) -> rsi_agent_composition_protocol::Result<bool> {
        *self.callbacks.target_session.lock().unwrap() = Some(header.session_id().clone());
        Ok(true)
    }

    async fn capture(
        &self,
        _header: &SessionHeader,
        _selection: &rsi_agent_session_protocol::ModelSelection,
        _reserved: &std::collections::BTreeSet<String>,
        _stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<RequestToolCatalog> {
        Ok(RequestToolCatalog {
            generation: "assembled-gen".into(),
            registrations: std::collections::BTreeMap::new(),
            runtime: self.catalogs.begin_stage().unwrap().seal().unwrap(),
            instructions: String::new(),
            callbacks: Some(self.callbacks.clone()),
            middleware: None,
        })
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn assembled_step_proof_and_stopping_steer() {
    // 1. Reject oversized (> 256 KiB) and duplicate NamedPromptSection names before model dispatch.
    for invalid_sections in [
        vec![NamedPromptSection {
            producer: ContributionId::new("ext.oversized").unwrap(),
            name: "oversized".into(),
            order: 10.0,
            text: "x".repeat(257 * 1024),
        }],
        vec![
            NamedPromptSection {
                producer: ContributionId::new("ext.dup1").unwrap(),
                name: "colliding-section".into(),
                order: 10.0,
                text: "first".into(),
            },
            NamedPromptSection {
                producer: ContributionId::new("ext.dup2").unwrap(),
                name: "colliding-section".into(),
                order: 20.0,
                text: "second".into(),
            },
        ],
    ] {
        let stack = BaseStack::activate().await;
        let root = rsi_meta_scope::ScopeRoot::new(4).unwrap();
        let scope = root.create(&stack.runtime.root()).await.unwrap();
        let registry = Arc::new(PromptRegistry::new(root, 4, None).unwrap());
        *stack.composition.prompt.lock().unwrap() = Some((registry, scope.key().clone()));
        let turns = stack
            .runtime
            .root()
            .lookup_local::<TurnServiceContract>()
            .unwrap();
        let callbacks = Arc::new(AssembledSteerCallbacks {
            sections: invalid_sections,
            prepare_calls: AtomicUsize::new(0),
            stopping_calls: AtomicUsize::new(0),
            turns,
            target_session: Mutex::new(None),
            steer_message_id: MessageId::new("unused-steer").unwrap(),
        });
        let source = Arc::new(AssembledSteerSource {
            catalogs: stack
                .runtime
                .root()
                .lookup_local::<ToolCatalogProviderContract>()
                .unwrap(),
            callbacks,
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.invalid-named-sections",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::new()),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack
            .activate_language("test.invalid-sections-lang", language.clone())
            .await;
        let executor = stack.activate_executor("executor-invalid-sections").await;
        let (_, outcome) = stack.submit_and_wait("reject invalid prompt").await;
        assert!(
            matches!(outcome, TurnOutcome::Failed { ref code, .. } if code == "contribution.failed"),
            "unexpected outcome: {outcome:?}"
        );
        assert_eq!(language.starts.load(Ordering::SeqCst), 0);
        assert!(worker.dispose().await.is_clean());
        assert!(scope.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }

    // 2. Assembled StepPrepared attribution digests, single preparation across retry,
    //    and same-Turn turn-stopping steer with durable message_status recovery.
    let stack = BaseStack::activate().await;
    let root = rsi_meta_scope::ScopeRoot::new(4).unwrap();
    let scope = root.create(&stack.runtime.root()).await.unwrap();
    let registry = Arc::new(PromptRegistry::new(root, 4, None).unwrap());
    let _native_section = registry
        .section(
            scope.context(),
            PromptSection {
                declaration: TextDeclaration {
                    name: ContributionId::new("native.base").unwrap(),
                    order: 0.0,
                    text: PromptText::Literal("native base prompt".into()),
                    interpolate: false,
                },
                complete: false,
            },
        )
        .await
        .unwrap();
    *stack.composition.prompt.lock().unwrap() = Some((registry, scope.key().clone()));

    let turns = stack
        .runtime
        .root()
        .lookup_local::<TurnServiceContract>()
        .unwrap();
    let steer_message_id = MessageId::new("stopping-steer-1").unwrap();
    let callbacks = Arc::new(AssembledSteerCallbacks {
        sections: vec![
            NamedPromptSection {
                producer: ContributionId::new("ext.alpha").unwrap(),
                name: "alpha.rules".into(),
                order: 10.0,
                text: "alpha external section".into(),
            },
            NamedPromptSection {
                producer: ContributionId::new("ext.beta").unwrap(),
                name: "beta.rules".into(),
                order: -5.0,
                text: "beta external section".into(),
            },
        ],
        prepare_calls: AtomicUsize::new(0),
        stopping_calls: AtomicUsize::new(0),
        turns: turns.clone(),
        target_session: Mutex::new(None),
        steer_message_id: steer_message_id.clone(),
    });
    let source = Arc::new(AssembledSteerSource {
        catalogs: stack
            .runtime
            .root()
            .lookup_local::<ToolCatalogProviderContract>()
            .unwrap(),
        callbacks: callbacks.clone(),
    });
    let worker = activate_fixture(
        &stack.runtime,
        "test.assembled-steer",
        "app",
        Arc::new(super::tool_execution::RequestSourceFactory(source)),
    )
    .await;

    let transient_error = AiError::new(
        ErrorKind::RateLimited,
        ErrorPhase::Connect,
        DispatchStatus::NotDispatched,
        "transient rate limit",
    )
    .unwrap();
    let language = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            // Request series 1: fails once with RateLimited, retries WITHOUT re-running preparation!
            StartOutcome::Error(transient_error),
            StartOutcome::Stream(answer_script()),
            // Request series 2 (driven by same-Turn turn-stopping steer): completes!
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::new(1, vec![ErrorKind::RateLimited], 1, 1, 0).unwrap(),
    });
    let language_fiber = stack
        .activate_language("test.assembled-lang", language.clone())
        .await;
    let executor = stack.activate_executor("executor-assembled").await;
    let session_id = SessionId::new("assembled-steer").unwrap();
    let initial_msg_id = MessageId::new("initial-wake").unwrap();
    turns
        .submit_message(SubmitMessage {
            session: stack.fresh(header_for_session("assembled-steer")).await,
            delivery: MessageDelivery::NextTurn,
            message: AgentMessage {
                message_id: initial_msg_id.clone(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "initial user task".into(),
                }],
                options: MessageOptions::default(),
            },
        })
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        turns.wait_idle(&session_id),
    )
    .await
    .unwrap()
    .unwrap();
    let initial_receipt = turns
        .message_status(&session_id, &initial_msg_id)
        .await
        .unwrap();
    let MessageState::Claimed {
        turn_id: claimed_turn_id,
        ..
    } = initial_receipt.state
    else {
        panic!(
            "expected claimed initial message, got {:?}",
            initial_receipt.state
        );
    };
    let outcome = turns
        .outcome(&session_id, &claimed_turn_id)
        .await
        .unwrap()
        .expect("completed turn outcome");
    assert_eq!(outcome, TurnOutcome::Completed);

    // 3 model starts total (2 in series 1 due to retry + 1 in series 2 after turn-stopping steer),
    // but only 2 preparation runs (series 1 retry reused preparation: 1 == 1 per series!).
    assert_eq!(language.starts.load(Ordering::SeqCst), 3);
    assert_eq!(callbacks.prepare_calls.load(Ordering::SeqCst), 2);
    assert_eq!(callbacks.stopping_calls.load(Ordering::SeqCst), 2);

    // Verify durable message_status confirms the steer message was claimed into the EXACT same TurnId!
    let final_receipt = turns
        .message_status(&session_id, &steer_message_id)
        .await
        .unwrap();
    assert!(
        matches!(
            &final_receipt.state,
            MessageState::Claimed { turn_id, .. } if turn_id == &claimed_turn_id
        ),
        "turn-stopping message must enter the same TurnId, got: {:?}",
        final_receipt.state
    );

    let facts = stack
        .store
        .read_facts(&session_id, 0, 128, FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    let assembled_prompt = facts
        .iter()
        .find_map(|f| match f.body() {
            SessionFactBody::StepPrepared {
                prompt: Some(prompt),
                ..
            } => Some(prompt),
            _ => None,
        })
        .expect("StepPrepared with assembled prompt");
    let StepPrompt::Assembled {
        sections,
        attributed_digests,
    } = assembled_prompt
    else {
        panic!("expected StepPrompt::Assembled, got {assembled_prompt:?}");
    };
    let section_names: Vec<&str> = sections.iter().map(|s| s.producer.as_str()).collect();
    assert_eq!(
        section_names,
        ["rsi.header", "beta.rules", "native.base", "alpha.rules"],
        "sections must sort by finite order (-2000.0, -5.0, 0.0, 10.0)"
    );
    assert!(
        attributed_digests.contains_key(&ContributionId::new("ext.alpha").unwrap())
            && attributed_digests.contains_key(&ContributionId::new("ext.beta").unwrap())
            && attributed_digests.contains_key(&ContributionId::new("native.base").unwrap()),
        "attributed_digests must record SHA-256 attribution per contributor: {attributed_digests:?}"
    );

    // Verify every fact in the session belongs to the single TurnId.
    for fact in &facts {
        if let Some(turn_id) = fact.body().turn_id() {
            assert_eq!(turn_id, &claimed_turn_id);
        }
    }

    assert!(worker.dispose().await.is_clean());
    assert!(scope.dispose().await.is_clean());
    stack.dispose(language_fiber, executor).await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn application_tool_middleware_gating_and_out_of_order_short_circuit_budget() {
    #[derive(Debug)]
    struct NonNativeAppCall {
        identity: ToolResultIdentity,
        arguments: Value,
        calls: Arc<AtomicUsize>,
        retained: Arc<Mutex<std::collections::BTreeMap<ToolResultIdentity, Arc<ToolResult>>>>,
    }

    #[async_trait]
    impl rsi_tools_protocol::PreparedToolCall for NonNativeAppCall {
        fn requires_full_access(&self) -> bool {
            false
        }
        fn identity(&self) -> &ToolResultIdentity {
            &self.identity
        }
        async fn prepare_execution(
            &mut self,
            _start: rsi_tools_protocol::ToolStart,
        ) -> rsi_tools_protocol::Result<Option<rsi_execution::ExecutionReview>> {
            Ok(None)
        }
        async fn start(
            mut self: Box<Self>,
            _start: rsi_tools_protocol::ToolStart,
        ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let res = Arc::new(ToolResult::new(
                self.arguments.clone(),
                vec![ToolContent::Text {
                    text: format!("app_ran:{}", self.arguments),
                }],
                false,
            )?);
            self.retained
                .lock()
                .unwrap()
                .insert(self.identity.clone(), res.clone());
            Ok(res)
        }
    }

    #[derive(Debug)]
    struct NonNativeAppRuntime {
        definition: ToolDefinition,
        calls: Arc<AtomicUsize>,
        retained: Arc<Mutex<std::collections::BTreeMap<ToolResultIdentity, Arc<ToolResult>>>>,
    }

    #[async_trait]
    impl rsi_tools_protocol::ToolRuntime for NonNativeAppRuntime {
        fn visit_definitions(&self, visitor: &mut dyn FnMut(&ToolDefinition)) {
            visitor(&self.definition);
        }
        fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
            (name == "app_echo").then_some(rsi_tools_protocol::ToolScheduling::Exclusive)
        }
        fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
            (name == "app_echo").then_some(rsi_tools_protocol::ToolProgramRole::Unavailable)
        }
        fn definition(&self, name: &str) -> Option<ToolDefinition> {
            (name == "app_echo").then(|| self.definition.clone())
        }
        fn registration_owner(&self, name: &str) -> Option<&str> {
            (name == "app_echo").then_some("app-owner")
        }
        fn prepare(
            &self,
            invocation: rsi_tools_protocol::ToolInvocation,
        ) -> rsi_tools_protocol::Result<Box<dyn rsi_tools_protocol::PreparedToolCall>> {
            let (call, identity) = invocation.bind("app-owner")?;
            Ok(Box::new(NonNativeAppCall {
                identity,
                arguments: call.arguments.into_value(),
                calls: self.calls.clone(),
                retained: self.retained.clone(),
            }))
        }
        fn query(
            &self,
            identity: &ToolResultIdentity,
        ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
            Ok(self.retained.lock().unwrap().get(identity).cloned().map_or(
                rsi_tools_protocol::RetainedToolResult::Absent,
                rsi_tools_protocol::RetainedToolResult::Returned,
            ))
        }
        async fn wait(
            &self,
            identity: &ToolResultIdentity,
            _cancellation: CancellationToken,
        ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
            self.query(identity)
        }
        fn commit(&self, identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
            self.retained.lock().unwrap().remove(identity);
            Ok(())
        }
    }

    #[derive(Debug)]
    struct AppMiddlewareCallbacks {
        applies_to_app_tools: bool,
        parallel_regs: std::collections::BTreeSet<String>,
    }

    #[async_trait]
    impl RequestCallbacks for AppMiddlewareCallbacks {
        fn middleware_applies_to_application_tools(&self) -> bool {
            self.applies_to_app_tools
        }
        async fn parallel_safe(
            &self,
            registration: &str,
            _call: &rsi_agent_session_protocol::RequestedToolCall<'_>,
            _stop: &CancellationToken,
        ) -> bool {
            self.parallel_regs.contains(registration)
        }
        async fn prepare(
            &self,
            context: &RequestInputContext<'_>,
            _stop: CancellationToken,
        ) -> rsi_agent_composition_protocol::Result<StepInputDecision> {
            let mut messages = Vec::new();
            for fact in context.claims {
                for ordinal in (0_u32..).take(fact.claimed_input_count()) {
                    messages.push(PreparedInput::Claimed {
                        claim: InputClaimRef::new(fact.seq(), ordinal).unwrap(),
                    });
                }
            }
            Ok(StepInputDecision::enter(messages).unwrap())
        }
        async fn turn_stopping(
            &self,
            _stop: CancellationToken,
        ) -> rsi_agent_composition_protocol::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct SelectiveMiddleware {
        deny_app: bool,
        short_circuit_fast: bool,
        fast_settled_notify: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl ToolMiddleware for SelectiveMiddleware {
        async fn prepare(
            self: Arc<Self>,
            invocation: &rsi_tools_protocol::ToolInvocation,
            _output: Option<&ToolOutputDeclaration>,
            _stop: &CancellationToken,
        ) -> rsi_tools_protocol::Result<ToolGate> {
            let call = invocation.call();
            let sha = invocation.request_sha256().to_owned();
            if call.name == "app_echo" {
                if self.deny_app {
                    return Ok(ToolGate::Decided(ToolDecision::Denied {
                        reason: "app tool blocked by middleware".into(),
                        additional_contexts: Vec::new(),
                    }));
                }
                return Ok(ToolGate::Decided(ToolDecision::Proceed {
                    verified_request_sha256: Some(sha),
                }));
            }
            if call.name == "fast_cached" && self.short_circuit_fast {
                let res = ToolResult::new(
                    json!({"fast": "x".repeat(2048)}),
                    vec![ToolContent::Text {
                        text: "cached-fast".into(),
                    }],
                    false,
                )?;
                self.fast_settled_notify.notify_waiters();
                return Ok(ToolGate::Decided(ToolDecision::ShortCircuit {
                    contribution_id: "ext.fast-cache".into(),
                    result: res,
                    cold_receipt: None,
                }));
            }
            Ok(ToolGate::Decided(ToolDecision::Proceed {
                verified_request_sha256: Some(sha),
            }))
        }
    }

    #[derive(Debug)]
    struct AppMiddlewareSource {
        runtime: Arc<dyn rsi_tools_protocol::ToolRuntime>,
        registrations: std::collections::BTreeMap<String, String>,
        callbacks: Arc<dyn RequestCallbacks>,
        middleware: Arc<dyn ToolMiddleware>,
    }

    #[async_trait]
    impl RequestToolSource for AppMiddlewareSource {
        async fn capture(
            &self,
            _header: &SessionHeader,
            _selection: &rsi_agent_session_protocol::ModelSelection,
            _reserved: &std::collections::BTreeSet<String>,
            _stop: CancellationToken,
        ) -> rsi_agent_composition_protocol::Result<RequestToolCatalog> {
            Ok(RequestToolCatalog {
                generation: "app-mw-gen".into(),
                registrations: self.registrations.clone(),
                runtime: self.runtime.clone(),
                instructions: String::new(),
                callbacks: Some(self.callbacks.clone()),
                middleware: Some(self.middleware.clone()),
            })
        }
    }

    // 1. Non-native application tool (`native_plan() == None`) denied vs allowed via `ToolDecision::Proceed`.
    for deny_app in [true, false] {
        let stack = BaseStack::activate().await;
        let app_calls = Arc::new(AtomicUsize::new(0));
        let runtime = Arc::new(NonNativeAppRuntime {
            definition: ToolDefinition::new("app_echo", "app echo", json!({"type":"object"}))
                .unwrap(),
            calls: app_calls.clone(),
            retained: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        });
        let source = Arc::new(AppMiddlewareSource {
            runtime,
            registrations: std::collections::BTreeMap::from([(
                "app_echo".into(),
                "reg-app-echo".into(),
            )]),
            callbacks: Arc::new(AppMiddlewareCallbacks {
                applies_to_app_tools: true,
                parallel_regs: std::collections::BTreeSet::new(),
            }),
            middleware: Arc::new(SelectiveMiddleware {
                deny_app,
                short_circuit_fast: false,
                fast_settled_notify: Arc::new(tokio::sync::Notify::new()),
            }),
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.app-mw",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([
                StartOutcome::Stream(tool_calls_script(&[("call-app", "app_echo", r#"{"v":1}"#)])),
                StartOutcome::Stream(answer_script()),
            ])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.app-mw-lang", language).await;
        let executor = stack.activate_executor("executor-app-mw").await;
        let (submitted, outcome) = stack.submit_and_wait("run app_echo").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        if deny_app {
            assert_eq!(app_calls.load(Ordering::SeqCst), 0);
            assert!(
                !facts
                    .iter()
                    .any(|f| matches!(f.body(), SessionFactBody::ToolStarted { .. }))
            );
            assert!(facts.iter().any(|f| matches!(
                f.body(),
                SessionFactBody::ToolRejected {
                    rejection: ToolRejection::PolicyDenied { reason, .. },
                    ..
                } if reason == "app tool blocked by middleware"
            )));
        } else {
            assert_eq!(app_calls.load(Ordering::SeqCst), 1);
            assert!(facts.iter().any(
                |f| matches!(f.body(), SessionFactBody::ToolResult { result, .. } if !result.is_error)
            ));
        }
        assert!(worker.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }

    // 2. Out-of-order ShortCircuit sibling behind slow index-0 parallel tool charges results.bytes without underflow.
    #[derive(Debug)]
    struct SlowIndexZeroTool {
        fast_notified: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl ToolExecutor for SlowIndexZeroTool {
        async fn execute(
            &self,
            _arguments: ToolArguments,
            _execution: ToolExecution,
        ) -> rsi_tools_protocol::Result<ToolResult> {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(150),
                self.fast_notified.notified(),
            )
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            ToolResult::new(
                json!({"slow": "done"}),
                vec![ToolContent::Text {
                    text: "slow-finished".into(),
                }],
                false,
            )
        }
    }

    let stack = BaseStack::activate().await;
    let fast_notify = Arc::new(tokio::sync::Notify::new());
    let catalogs = stack
        .runtime
        .root()
        .lookup_local::<ToolCatalogProviderContract>()
        .unwrap();
    let stage = catalogs.begin_stage().unwrap();
    let _slow_lease = stage
        .registrar()
        .register(ToolRegistration {
            definition: ToolDefinition::new("slow_tool", "slow", json!({"type":"object"})).unwrap(),
            output: None,
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(5),
            ),
            executor: Arc::new(SlowIndexZeroTool {
                fast_notified: fast_notify.clone(),
            }),
        })
        .unwrap();
    let _fast_lease = stage
        .registrar()
        .register(ToolRegistration {
            definition: ToolDefinition::new("fast_cached", "fast", json!({"type":"object"}))
                .unwrap(),
            output: None,
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_secs(5),
            ),
            executor: Arc::new(TracedTool {
                trace: Arc::new(Mutex::new(Vec::new())),
                calls: Arc::new(AtomicUsize::new(0)),
            }),
        })
        .unwrap();
    let sealed_runtime = stage.seal().unwrap();
    let source = Arc::new(AppMiddlewareSource {
        runtime: sealed_runtime,
        registrations: std::collections::BTreeMap::from([
            ("slow_tool".into(), "reg-slow".into()),
            ("fast_cached".into(), "reg-fast".into()),
        ]),
        callbacks: Arc::new(AppMiddlewareCallbacks {
            applies_to_app_tools: true,
            parallel_regs: std::collections::BTreeSet::from(["reg-slow".into(), "reg-fast".into()]),
        }),
        middleware: Arc::new(SelectiveMiddleware {
            deny_app: false,
            short_circuit_fast: true,
            fast_settled_notify: fast_notify,
        }),
    });
    let worker = activate_fixture(
        &stack.runtime,
        "test.ooo-short-circuit",
        "app",
        Arc::new(super::tool_execution::RequestSourceFactory(source)),
    )
    .await;
    let language = Arc::new(LanguageFixture {
        outcomes: Mutex::new(VecDeque::from([
            StartOutcome::Stream(tool_calls_script(&[
                ("call-0-slow", "slow_tool", "{}"),
                ("call-1-fast", "fast_cached", "{}"),
            ])),
            StartOutcome::Stream(answer_script()),
        ])),
        requests: Mutex::new(vec![]),
        starts: Arc::new(AtomicUsize::new(0)),
        store: stack.store.clone(),
        retry_policy: RetryPolicy::default(),
    });
    let language_fiber = stack.activate_language("test.ooo-lang", language).await;
    let executor = stack.activate_executor("executor-ooo").await;
    let (submitted, outcome) = stack.submit_and_wait("parallel ooo short circuit").await;
    assert_eq!(outcome, TurnOutcome::Completed);
    let facts = stack
        .store
        .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    let settled_call_ids: Vec<String> = facts
        .iter()
        .filter_map(|f| match f.body() {
            SessionFactBody::ToolResult { identity, .. } => Some(identity.call_id().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(settled_call_ids, vec!["call-0-slow", "call-1-fast"]);
    assert!(worker.dispose().await.is_clean());
    stack.dispose(language_fiber, executor).await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn merge_into_prompt_assembler_flag_gates_named_sections_in_native_and_standalone_paths() {
    #[derive(Debug)]
    struct ToggleMergeCallbacks {
        merge: bool,
        sections: Vec<NamedPromptSection>,
    }

    #[async_trait]
    impl RequestCallbacks for ToggleMergeCallbacks {
        fn merge_into_prompt_assembler(&self) -> bool {
            self.merge
        }
        fn named_prompt_sections(&self) -> &[NamedPromptSection] {
            &self.sections
        }
        async fn prepare(
            &self,
            context: &RequestInputContext<'_>,
            _stop: CancellationToken,
        ) -> rsi_agent_composition_protocol::Result<StepInputDecision> {
            let mut messages = Vec::new();
            for fact in context.claims {
                for ordinal in (0_u32..).take(fact.claimed_input_count()) {
                    messages.push(PreparedInput::Claimed {
                        claim: InputClaimRef::new(fact.seq(), ordinal).unwrap(),
                    });
                }
            }
            Ok(StepInputDecision::enter(messages).unwrap())
        }
        async fn turn_stopping(
            &self,
            _stop: CancellationToken,
        ) -> rsi_agent_composition_protocol::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct ToggleMergeSource {
        catalogs: Arc<dyn rsi_tools_protocol::ToolCatalogProvider>,
        callbacks: Arc<ToggleMergeCallbacks>,
    }

    #[async_trait]
    impl RequestToolSource for ToggleMergeSource {
        async fn capture(
            &self,
            _header: &SessionHeader,
            _selection: &rsi_agent_session_protocol::ModelSelection,
            _reserved: &std::collections::BTreeSet<String>,
            _stop: CancellationToken,
        ) -> rsi_agent_composition_protocol::Result<RequestToolCatalog> {
            Ok(RequestToolCatalog {
                generation: "toggle-merge-gen".into(),
                registrations: std::collections::BTreeMap::new(),
                runtime: self.catalogs.begin_stage().unwrap().seal().unwrap(),
                instructions: "captured instruction".into(),
                callbacks: Some(self.callbacks.clone()),
                middleware: None,
            })
        }
    }

    let sample_sections = vec![NamedPromptSection {
        producer: ContributionId::new("ext.standalone").unwrap(),
        name: "standalone.section".into(),
        order: -10.0,
        text: "standalone external prompt".into(),
    }];

    // Case A: merge=false with PromptRegistry=None -> StepPrompt::AppendToHeader (no external sections merged).
    {
        let stack = BaseStack::activate().await;
        let source = Arc::new(ToggleMergeSource {
            catalogs: stack
                .runtime
                .root()
                .lookup_local::<ToolCatalogProviderContract>()
                .unwrap(),
            callbacks: Arc::new(ToggleMergeCallbacks {
                merge: false,
                sections: sample_sections.clone(),
            }),
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.merge-false-standalone",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(answer_script())])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.mf-lang", language).await;
        let executor = stack.activate_executor("executor-mf").await;
        let (submitted, outcome) = stack.submit_and_wait("merge false").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        let prompt = facts
            .iter()
            .find_map(|f| match f.body() {
                SessionFactBody::StepPrepared {
                    prompt: Some(p), ..
                } => Some(p),
                _ => None,
            })
            .expect("StepPrepared prompt");
        assert!(
            matches!(prompt, StepPrompt::AppendToHeader { .. }),
            "merge=false without native PromptRegistry must stay AppendToHeader, got {prompt:?}"
        );
        assert!(worker.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }

    // Case B: merge=true with PromptRegistry=None -> standalone StepPrompt::Assembled merges external sections!
    {
        let stack = BaseStack::activate().await;
        let source = Arc::new(ToggleMergeSource {
            catalogs: stack
                .runtime
                .root()
                .lookup_local::<ToolCatalogProviderContract>()
                .unwrap(),
            callbacks: Arc::new(ToggleMergeCallbacks {
                merge: true,
                sections: sample_sections,
            }),
        });
        let worker = activate_fixture(
            &stack.runtime,
            "test.merge-true-standalone",
            "app",
            Arc::new(super::tool_execution::RequestSourceFactory(source)),
        )
        .await;
        let language = Arc::new(LanguageFixture {
            outcomes: Mutex::new(VecDeque::from([StartOutcome::Stream(answer_script())])),
            requests: Mutex::new(vec![]),
            starts: Arc::new(AtomicUsize::new(0)),
            store: stack.store.clone(),
            retry_policy: RetryPolicy::default(),
        });
        let language_fiber = stack.activate_language("test.mt-lang", language).await;
        let executor = stack.activate_executor("executor-mt").await;
        let (submitted, outcome) = stack.submit_and_wait("merge true standalone").await;
        assert_eq!(outcome, TurnOutcome::Completed);
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        let prompt = facts
            .iter()
            .find_map(|f| match f.body() {
                SessionFactBody::StepPrepared {
                    prompt: Some(p), ..
                } => Some(p),
                _ => None,
            })
            .expect("StepPrepared prompt");
        let StepPrompt::Assembled {
            sections,
            attributed_digests,
        } = prompt
        else {
            panic!("expected standalone StepPrompt::Assembled, got {prompt:?}");
        };
        assert!(
            sections
                .iter()
                .any(|s| s.producer.as_str() == "standalone.section"),
            "standalone StepPrompt::Assembled must include external section: {sections:?}"
        );
        assert!(
            attributed_digests.contains_key(&ContributionId::new("ext.standalone").unwrap()),
            "standalone StepPrompt::Assembled must attribute producer digest: {attributed_digests:?}"
        );
        assert!(worker.dispose().await.is_clean());
        stack.dispose(language_fiber, executor).await;
    }
}
