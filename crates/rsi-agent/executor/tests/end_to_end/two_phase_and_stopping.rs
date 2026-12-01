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
    canonical_tool_request_sha256,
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
        arguments: Value,
        _execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("body");
        ToolResult::new(
            arguments.clone(),
            vec![ToolContent::Text {
                text: format!("executed:{arguments}"),
            }],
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
        std::future::pending::<()>().await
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
        call: &rsi_tools_protocol::ToolCall,
        _output: Option<&ToolOutputDeclaration>,
        _stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolGate> {
        let digest = canonical_tool_request_sha256(call)?;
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
                ContributionRegistration::new(
                    ContributionId::new("policy.short").unwrap(),
                    0,
                    ContributionKind::ToolPolicy(Arc::new(StaticToolPolicy {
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
                    })),
                ),
                ContributionRegistration::new(
                    ContributionId::new("policy.deny").unwrap(),
                    1,
                    ContributionKind::ToolPolicy(Arc::new(StaticToolPolicy {
                        decision: ToolPolicyDecision::Deny {
                            reason: "explicitly denied".into(),
                        },
                    })),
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

    // 3. ShortCircuit persists durable ToolResult + cold receipt without invoking body.
    {
        let stack = BaseStack::activate().await;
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
        let receipts = sink.records.lock().unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].0, submitted.session_id.as_str());
        assert_eq!(
            receipts[0].2.short_circuit_contribution(),
            Some("ext.short-circuit")
        );
        drop(receipts);
        let facts = stack
            .store
            .read_facts(&submitted.session_id, 0, 64, FACT_PAGE_BYTES)
            .await
            .unwrap()
            .facts;
        assert!(facts.iter().any(|f| matches!(
            f.body(),
            SessionFactBody::ToolResult { identity, result, .. }
                if identity.short_circuit_contribution() == Some("ext.short-circuit")
                    && result.value == json!({"cached": true})
        )));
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
