use super::*;
use rsi_agent_turn_protocol::TurnClaim;

pub(super) async fn flush_bodies(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    bodies: Vec<SessionFactBody>,
) {
    let facts = kernel.publish(claim, bodies).await.unwrap().published();
    kernel
        .flush(claim, facts.last().unwrap().seq())
        .await
        .unwrap();
}

async fn invocation<'a>(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    id: &'a EffectId,
) -> (&'a EffectId, u64) {
    let mut after = 0;
    let mut seq = 0;
    loop {
        let page = kernel
            .read_facts(claim, after, MAXIMUM_FACTS_PER_READ)
            .await
            .unwrap();
        for fact in &page.facts {
            if matches!(fact.body(), SessionFactBody::ToolIntent { effect_id, turn_id, .. } if effect_id == id && turn_id == claim.turn_id())
            {
                seq = fact.seq();
            }
        }
        if page.through_seq == after {
            return (id, seq);
        }
        after = page.through_seq;
    }
}

/// Enters real source evidence for tests whose control Tool remains live.
pub(super) async fn control_tool_caller(
    kernel: &AgentKernel,
    claim: &TurnClaim,
) -> rsi_agent_turn_protocol::AgentCallerAuthority {
    let tool = EffectId::new("fixture-control-tool").unwrap();
    if let Ok(caller) = kernel.tool_caller(claim, invocation(kernel, claim, &tool).await) {
        return caller;
    }
    let mut prepared = snapshot();
    prepared.deployment_id = claim
        .header()
        .settings()
        .default_model()
        .deployment()
        .into();
    prepared.model = claim.header().settings().default_model().model().into();
    let profile = rsi_ai_protocol::LanguageProfile::new(
        100_000,
        1_000,
        10_000,
        rsi_ai_protocol::ToolDialect::Responses,
        true,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    prepared.language_settings =
        Some(rsi_ai_protocol::PreparedLanguageSettings::new(profile, None).unwrap());
    control_tool_caller_with_snapshot(kernel, claim, prepared).await
}

async fn control_tool_caller_with_snapshot(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    prepared: PreparedCallSnapshot,
) -> rsi_agent_turn_protocol::AgentCallerAuthority {
    publish_model_source(kernel, claim, "fixture-call", "fixture_control", &prepared).await;
    start_control_call(kernel, claim, "fixture-call").await
}

async fn start_control_call(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    call: &str,
) -> rsi_agent_turn_protocol::AgentCallerAuthority {
    let tool = EffectId::new("fixture-control-tool").unwrap();
    let model = EffectId::new("source-model").unwrap();
    let turn_id = claim.turn_id().clone();
    let identity =
        ToolResultIdentity::new("fixture", "fixture-control-tool", call, "a".repeat(64)).unwrap();
    flush_bodies(
        kernel,
        claim,
        vec![SessionFactBody::ToolIntent {
            turn_id: turn_id.clone(),
            effect_id: tool.clone(),
            origin: rsi_agent_session_protocol::ToolOrigin::Model { effect_id: model },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            identity: identity.clone(),
            name: "fixture_control".into(),
            arguments: serde_json::json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        }],
    )
    .await;
    flush_bodies(
        kernel,
        claim,
        vec![SessionFactBody::ToolStarted {
            turn_id,
            effect_id: tool.clone(),
            identity,
        }],
    )
    .await;
    kernel
        .tool_caller(claim, invocation(kernel, claim, &tool).await)
        .unwrap()
}

pub(super) async fn publish_model_source(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    call_id: &str,
    name: &str,
    prepared: &PreparedCallSnapshot,
) {
    publish_model_calls(kernel, claim, &[(call_id, name)], prepared).await;
}

pub(super) async fn publish_model_calls(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    calls: &[(&str, &str)],
    prepared: &PreparedCallSnapshot,
) {
    publish_model_calls_named(kernel, claim, "source-model", calls, prepared).await;
}

pub(super) async fn publish_model_calls_named(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    model: &str,
    calls: &[(&str, &str)],
    prepared: &PreparedCallSnapshot,
) {
    prepare_claimed_inputs(kernel, claim).await;
    let model = EffectId::new(model).unwrap();
    let turn_id = claim.turn_id().clone();
    flush_bodies(
        kernel,
        claim,
        vec![SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: turn_id.clone(),
            effect_id: model.clone(),
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            snapshot: prepared.clone(),
        }],
    )
    .await;
    flush_bodies(
        kernel,
        claim,
        vec![SessionFactBody::ModelStarted {
            turn_id: turn_id.clone(),
            effect_id: model.clone(),
        }],
    )
    .await;
    let mut events = Vec::new();
    for (index, (call_id, name)) in calls.iter().enumerate() {
        let index = u32::try_from(index).unwrap();
        events.extend([
            LanguageEvent::ContentStarted {
                index,
                content: rsi_ai_protocol::ContentStart::ToolCall {
                    id: (*call_id).into(),
                    name: (*name).into(),
                    kind: rsi_ai_protocol::ToolCallKind::Function,
                },
            },
            LanguageEvent::ContentDelta {
                index,
                delta: rsi_ai_protocol::ContentDelta::ToolArguments("{}".into()),
            },
            LanguageEvent::ContentFinished { index },
        ]);
    }
    events.push(LanguageEvent::Finished {
        reason: rsi_ai_protocol::FinishReason::ToolCalls,
        replay: None,
    });
    flush_bodies(
        kernel,
        claim,
        vec![SessionFactBody::ModelAttemptSettled {
            turn_id: turn_id.clone(),
            effect_id: model.clone(),
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                events.into_iter().map(|event| (0, event)),
                true,
            )
            .unwrap(),
        }],
    )
    .await;
}

/// Builds the ordinary input-preparation phase for model-source fixtures.
pub(super) async fn prepare_claimed_inputs(kernel: &AgentKernel, claim: &TurnClaim) {
    use rsi_agent_session_protocol::{
        InputClaimRef, PreparedInput, StepInputDecision, StepOutcome,
    };
    let mut after = 0;
    let mut inputs = Vec::new();
    let mut step = None;
    loop {
        let page = kernel
            .read_facts(claim, after, MAXIMUM_FACTS_PER_READ)
            .await
            .unwrap();
        for fact in &page.facts {
            if fact.body().turn_id() != Some(claim.turn_id()) {
                continue;
            }
            match fact.body() {
                SessionFactBody::StepStarted { step_id, .. } => step = Some(step_id.clone()),
                SessionFactBody::StepEnded { .. } => step = None,
                SessionFactBody::StepInputsPrepared { .. } => inputs.clear(),
                _ => {}
            }
            for ordinal in 0..fact.claimed_input_count() {
                inputs.push(PreparedInput::Claimed {
                    claim: InputClaimRef::new(fact.seq(), u32::try_from(ordinal).unwrap()).unwrap(),
                });
            }
        }
        if page.through_seq == after {
            break;
        }
        after = page.through_seq;
    }
    if inputs.is_empty() {
        return;
    }
    let opened_here = step.is_none();
    let step_id = step.unwrap_or_else(|| StepId::new("fixture-input-preparation").unwrap());
    let mut bodies = Vec::new();
    if opened_here {
        bodies.push(SessionFactBody::StepStarted {
            turn_id: claim.turn_id().clone(),
            step_id: step_id.clone(),
        });
    }
    bodies.push(SessionFactBody::StepInputsPrepared {
        turn_id: claim.turn_id().clone(),
        step_id: step_id.clone(),
        decision: StepInputDecision::enter(inputs).unwrap(),
    });
    if opened_here {
        bodies.push(SessionFactBody::StepEnded {
            turn_id: claim.turn_id().clone(),
            step_id,
            outcome: StepOutcome::Completed,
        });
    }
    flush_bodies(kernel, claim, bodies).await;
}

pub(super) async fn finish_control_tool(kernel: &AgentKernel, claim: &TurnClaim) {
    flush_bodies(
        kernel,
        claim,
        vec![SessionFactBody::ToolResult {
            turn_id: claim.turn_id().clone(),
            effect_id: EffectId::new("fixture-control-tool").unwrap(),
            identity: ToolResultIdentity::new(
                "fixture",
                "fixture-control-tool",
                "fixture-call",
                "a".repeat(64),
            )
            .unwrap(),
            result: rsi_tools_protocol::ToolResult::new(serde_json::json!({}), vec![], false)
                .unwrap()
                .into(),
            conclusion: None,
        }],
    )
    .await;
}

#[tokio::test]
async fn reusing_an_effect_id_in_one_batch_does_not_revive_the_first_caller() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    submit(&kernel, "repeated-effect", "use two calls").await;
    let lease = kernel.register("batch-worker".into()).unwrap();
    let claim = kernel
        .claim("batch-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    publish_model_calls(
        &kernel,
        &claim,
        &[
            ("fixture-call", "fixture_control"),
            ("second", "fixture_control"),
        ],
        &snapshot(),
    )
    .await;
    let first = start_control_call(&kernel, &claim, "fixture-call").await;
    store.pause_domain_read.store(true, Ordering::Release);
    let read = kernel.tool_settlement_domains(&claim, first.tool_invocation().unwrap());
    let replace = async {
        store.domain_read_entered.notified().await;
        finish_control_tool(&kernel, &claim).await;
        let second = start_control_call(&kernel, &claim, "second").await;
        store.release_domain_read.notify_one();
        second
    };
    let (stale, second) = tokio::join!(read, replace);
    assert!(matches!(stale, Err(TurnError::StaleClaim)));
    assert_eq!(first.tool_effect_id(), second.tool_effect_id());
    let old = first.tool_invocation().unwrap();
    assert_ne!(old, second.tool_invocation().unwrap());
    assert!(matches!(
        kernel.tool_start_authorities(&claim, old),
        Err(TurnError::StaleClaim)
    ));
    assert!(matches!(
        kernel.tool_settlement_domains(&claim, old).await,
        Err(TurnError::StaleClaim)
    ));
    kernel
        .tool_settlement_domains(&claim, second.tool_invocation().unwrap())
        .await
        .unwrap();
    assert!(kernel.subagent_models(&second).is_ok());
    assert!(matches!(
        kernel.subagent_models(&first),
        Err(TurnError::StaleClaim)
    ));
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn application_registration_binds_owner_without_forcing_approval() {
    use rsi_agent_session_protocol::{ApplicationToolBinding, ApplicationToolView};
    use rsi_tools_protocol::ToolProgramRole::{Callable, Unavailable};
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let workers = kernel.start_workers();
    let session =
        PreparedFreshSession::new(header("application-policy"), program::program_pin()).unwrap();
    submit_in(&kernel, SubmitSession::Fresh(session), "work").await;
    let lease = kernel.register("worker".into()).unwrap();
    let claim = kernel
        .claim("worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let turn = claim.turn_id().clone();
    assert_eq!(
        kernel
            .composition(&claim)
            .unwrap()
            .tools()
            .program_role("file_read"),
        Some(Callable)
    );
    let step = StepId::new("step").unwrap();
    let names: Arc<[rsi_agent_session_protocol::StepToolName]> =
        ["alpha", "file_read", "other", "zeta"]
            .map(|name| rsi_agent_session_protocol::StepToolName::new(name).unwrap())
            .into();
    flush_bodies(
        &kernel,
        &claim,
        vec![
            SessionFactBody::StepStarted {
                turn_id: turn.clone(),
                step_id: step.clone(),
            },
            SessionFactBody::StepPrepared {
                turn_id: turn.clone(),
                step_id: step,
                names: Arc::clone(&names),
                prompt: Some(rsi_agent_session_protocol::StepPrompt::AppendToHeader {
                    sections: vec![],
                }),
                application: Some(ApplicationToolView::Ready {
                    generation: "worker".into(),

                    tools: ["alpha", "file_read", "zeta"]
                        .map(|name| ApplicationToolBinding {
                            name: name.into(),
                            owner: format!("owner-{name}"),
                            registration: format!("registration-{name}"),
                        })
                        .into(),
                }),
            },
        ],
    )
    .await;
    publish_model_calls(
        &kernel,
        &claim,
        &[("call", "file_read"), ("other-call", "other")],
        &snapshot(),
    )
    .await;
    let intent = |owner, name: &str, call, program_role| SessionFactBody::ToolIntent {
        turn_id: turn.clone(),
        effect_id: EffectId::new("effect").unwrap(),
        origin: rsi_agent_session_protocol::ToolOrigin::Model {
            effect_id: EffectId::new("source-model").unwrap(),
        },
        program_role,
        identity: ToolResultIdentity::new(owner, "effect", call, "a".repeat(64)).unwrap(),
        name: name.into(),
        arguments: serde_json::json!({}).try_into().unwrap(),
        approval: None,
        parallel_safe: false,
    };
    for invalid in [
        intent("replacement", "file_read", "call", Unavailable),
        intent("owner-alpha", "file_read", "call", Unavailable),
        intent("owner-zeta", "other", "other-call", Unavailable),
        intent("owner-file_read", "file_read", "call", Callable),
    ] {
        assert!(matches!(
            kernel.publish(&claim, vec![invalid]).await,
            Err(TurnError::Invalid(_))
        ));
    }
    let allowed = intent("owner-file_read", "file_read", "call", Unavailable);
    let SessionFactBody::ToolIntent {
        ref effect_id,
        ref identity,
        ..
    } = allowed
    else {
        unreachable!()
    };
    let (effect_id, identity) = (effect_id.clone(), identity.clone());
    flush_bodies(&kernel, &claim, vec![allowed]).await;
    flush_bodies(
        &kernel,
        &claim,
        vec![SessionFactBody::ToolStarted {
            turn_id: turn.clone(),
            effect_id: effect_id.clone(),
            identity,
        }],
    )
    .await;
    let caller = kernel
        .tool_caller(&claim, invocation(&kernel, &claim, &effect_id).await)
        .unwrap();
    assert!(std::ptr::eq(
        caller.source_tools().unwrap().as_ptr(),
        names.as_ptr()
    ));
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One exact source claim proves route, role retry and authority expiry together.
async fn child_model_comes_from_producing_request_and_tool_authority_expires() {
    use rsi_ai_protocol::{
        ModelRef, PreparedLanguageSettings, ReasoningEffortId, ReasoningEffortProfile,
    };
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let workers = kernel.start_workers();
    submit(&kernel, "source-selection", "spawn work").await;
    let lease = kernel.register("source-worker".into()).unwrap();
    let claim = kernel
        .claim("source-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let request = |caller, id: &str, model, reasoning_effort| SpawnAgentRequest {
        output_contract: None,
        role: None,
        caller,
        model,
        reasoning_effort,
        cancellation: CancellationToken::new(),
        child_session_id: SessionId::new(id).unwrap(),
        task_name: id.into(),
        message_id: MessageId::new(format!("start-{id}")).unwrap(),
        message: "perform child work".into(),
        fork_turns: ForkTurnSelection::None,
    };
    assert!(
        matches!(kernel.spawn_agent(request(kernel.agent_caller(&claim).unwrap(), "no-source", None, None)).await,
        Err(TurnError::Invalid(message)) if message.contains("Tool model origin"))
    );
    let mut prepared = snapshot();
    prepared.deployment_id = "source-deployment".into();
    prepared.model = "actual-model".into();
    let high = ReasoningEffortId::new("high").unwrap();
    let profile = prepared
        .language_settings
        .as_ref()
        .unwrap()
        .profile
        .clone()
        .with_reasoning_efforts(
            ReasoningEffortProfile::new(vec![high.clone()], Some(high.clone())).unwrap(),
        );
    prepared.language_settings = Some(PreparedLanguageSettings::new(profile, None).unwrap());
    let caller = control_tool_caller_with_snapshot(&kernel, &claim, prepared).await;
    let mut oversized = request(caller.clone(), "too-long", None, None);
    oversized.message = "x".repeat(rsi_agent_session_protocol::MAXIMUM_AGENT_MESSAGE_BYTES + 1);
    assert!(matches!(
        kernel.spawn_agent(oversized).await,
        Err(TurnError::Invalid(_))
    ));
    let mut inherited = request(caller.clone(), "inherited", None, None);
    inherited.role = Some(
        rsi_agent_session_protocol::DelegationRole {
            name: "auditor".into(),
            persona: Some("frozen role text".into()),
            allow: Some(std::collections::BTreeSet::default()),
            deny: std::collections::BTreeSet::default(),
        }
        .into(),
    );
    let first = kernel.spawn_agent(inherited.clone()).await.unwrap();
    assert_eq!(kernel.spawn_agent(inherited.clone()).await.unwrap(), first);
    let mut sibling = request(caller.clone(), "sibling", None, None);
    sibling.task_name = inherited.task_name.clone();
    assert!(
        matches!(kernel.spawn_agent(sibling).await,Err(TurnError::Invalid(reason)) if reason.contains("task name"))
    );
    let mut changed_role = inherited.clone();
    let rsi_agent_turn_protocol::SpawnRoleSelection::Inline(role) =
        changed_role.role.as_mut().unwrap()
    else {
        panic!("inline role")
    };
    role.persona = Some("changed".into());
    assert!(kernel.spawn_agent(changed_role).await.is_err());
    let header = store.header(&first.session_id).await.unwrap();
    assert_eq!(
        header.delegation_policy().unwrap().persona(),
        Some("frozen role text")
    );
    assert!(header.delegation_policy().unwrap().tools().is_empty());
    assert_eq!(
        header.settings().default_model(),
        &ModelRef::new("source-deployment", "actual-model").unwrap()
    );
    assert_eq!(header.settings().default_reasoning_effort(), Some(&high));
    assert_ne!(
        header.settings().default_model(),
        claim.header().settings().default_model()
    );
    assert!(kernel.subagent_models(&caller).unwrap().is_empty());
    assert!(matches!(
        kernel.spawn_agent(request(
            caller.clone(),
            "overridden",
            Some(ModelRef::new("other", "new-model").unwrap()),
            None,
        )).await,
        Err(TurnError::Invalid(message)) if message.contains("not authorized")
    ));
    assert!(matches!(
        kernel
            .spawn_agent(request(caller.clone(), "orphan-effort", None, Some(high)))
            .await,
        Err(TurnError::Invalid(_))
    ));
    finish_control_tool(&kernel, &claim).await;
    assert!(matches!(
        kernel.spawn_agent(inherited).await,
        Err(TurnError::StaleClaim)
    ));
    assert!(
        kernel
            .tool_caller(&claim, caller.tool_invocation().unwrap())
            .is_err()
    );
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
async fn frozen_tool_policy_is_enforced_before_kernel_publication() {
    let store = Arc::new(MemoryStore::new());
    let kernel = kernel(store.clone()).await;
    let worker = kernel.start_workers();
    let header = header("restricted-root")
        .with_spawn_bindings(
            Some(
                rsi_agent_session_protocol::DelegationPolicy::freeze(
                    None,
                    std::collections::BTreeSet::new(),
                    None,
                )
                .unwrap(),
            ),
            None,
            None,
        )
        .unwrap();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header),
            message: mailbox_message("restricted-input"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let _lease = kernel.register("restricted-worker".into()).unwrap();
    let claim = kernel
        .claim("restricted-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    publish_model_source(&kernel, &claim, "denied-call", "denied_tool", &snapshot()).await;
    let before = store.read_watermarks(claim.session_id()).await.unwrap();
    let result = kernel
        .publish(
            &claim,
            vec![SessionFactBody::ToolIntent {
                turn_id: claim.turn_id().clone(),
                effect_id: EffectId::new("denied-effect").unwrap(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: EffectId::new("source-model").unwrap(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                identity: ToolResultIdentity::new(
                    "owner",
                    "denied-effect",
                    "denied-call",
                    "a".repeat(64),
                )
                .unwrap(),
                name: "denied_tool".into(),
                arguments: serde_json::json!({}).try_into().unwrap(),
                approval: None,
                parallel_safe: false,
            }],
        )
        .await;
    assert!(
        matches!(result, Err(TurnError::Invalid(_))),
        "denied ToolIntent was admitted"
    );
    assert_eq!(
        store.read_watermarks(claim.session_id()).await.unwrap(),
        before
    );
    assert!(
        kernel
            .tool_caller(
                &claim,
                invocation(&kernel, &claim, &EffectId::new("denied-effect").unwrap()).await
            )
            .is_err()
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel.shutdown(worker).await.unwrap();
}

#[tokio::test]
async fn executor_cannot_inject_kernel_owned_supersession() {
    let kernel = kernel(Arc::new(MemoryStore::new())).await;
    let workers = kernel.start_workers();
    let submitted = submit(&kernel, "supersession-owner", "work").await;
    let _lease = kernel.register("worker".into()).unwrap();
    let claim = kernel
        .claim("worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    publish_model_source(&kernel, &claim, "call", "read", &snapshot()).await;
    assert!(matches!(
        kernel
            .publish(
                &claim,
                vec![SessionFactBody::ToolCallsSuperseded {
                    turn_id: submitted.turn_id.clone(),
                    source_model_effect_id: EffectId::new("source-model").unwrap(),
                }]
            )
            .await,
        Err(TurnError::Invalid(_))
    ));
    flush_bodies(
        &kernel,
        &claim,
        vec![SessionFactBody::ToolIntent {
            turn_id: submitted.turn_id,
            origin: rsi_agent_session_protocol::ToolOrigin::Model {
                effect_id: EffectId::new("source-model").unwrap(),
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
            effect_id: EffectId::new("tool").unwrap(),
            identity: ToolResultIdentity::new("owner", "tool", "call", "a".repeat(64)).unwrap(),
            name: "read".into(),
            arguments: serde_json::json!({}).try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        }],
    )
    .await;
    kernel.shutdown(workers).await.unwrap();
}

fn named_receipt_v1(request: &SpawnAgentRequest) -> String {
    use sha2::{Digest as _, Sha256};
    let Some(rsi_agent_turn_protocol::SpawnRoleSelection::Reference { reference, .. }) =
        &request.role
    else {
        panic!("expected named role");
    };
    let value = serde_json::json!({
        "version": 1, "reference": reference, "model": request.model,
        "effort": request.reasoning_effort, "child": request.child_session_id,
        "task": request.task_name, "message_id": request.message_id, "message": request.message,
        "fork": request.fork_turns, "output": request.output_contract,
        "parent": request.caller.header().fingerprint(),
        "turn": request.caller.turn_id(), "effect": request.caller.tool_invocation(),
        "selection": request.caller.source_selection(),
    });
    format!("{:x}", Sha256::digest(serde_json::to_vec(&value).unwrap()))
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One SQLite scenario proves fresh admission, exact retries, edits, deletion, and cold restoration"
)]
async fn named_spawn_resolves_once_and_retries_use_the_durable_seed() {
    use rsi_agent_session_protocol::{ModelSelection, SpawnRoleReference, SpawnRoleSeed};
    use rsi_agent_turn_protocol::{SpawnRoleResolver, SpawnRoleSelection};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Resolver {
        calls: AtomicUsize,
        seed: std::sync::Mutex<Option<SpawnRoleSeed>>,
    }
    #[async_trait::async_trait]
    impl SpawnRoleResolver for Resolver {
        async fn resolve(
            &self,
            _: &rsi_agent_session_protocol::ExecutionCoordinates,
            _: Option<&rsi_execution::ExecutionLease>,
            _: &SpawnRoleReference,
            _: CancellationToken,
        ) -> rsi_agent_turn_protocol::Result<SpawnRoleSeed> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seed
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| TurnError::Invalid("definition removed".into()))
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(directory.path()).unwrap());
    let kernel =
        AgentKernel::recover_with_clock(store.clone(), composition(), Arc::new(FixedClock))
            .await
            .unwrap();
    let workers = kernel.start_workers();
    kernel
        .submit_message(SubmitMessage {
            session: fresh(header("named-parent")),
            message: mailbox_message("named-parent-message"),
            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let lease = kernel.register("named-worker".into()).unwrap();
    let claim = kernel
        .claim("named-worker", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = control_tool_caller_with_snapshot(&kernel, &claim, snapshot()).await;
    let reference = SpawnRoleReference {
        provider: "fixture.agents".into(),
        name: "reviewer".into(),
    };
    let resolver = Arc::new(Resolver {
        calls: AtomicUsize::new(0),
        seed: std::sync::Mutex::new(Some(SpawnRoleSeed {
            reference: reference.clone(),
            role: rsi_agent_session_protocol::DelegationRole {
                name: "reviewer".into(),
                persona: Some("first instructions".into()),
                allow: Some(std::collections::BTreeSet::default()),
                deny: std::collections::BTreeSet::default(),
            },
            model: Some(ModelSelection {
                model: rsi_ai_protocol::ModelRef::new("role", "chosen").unwrap(),
                reasoning_effort: None,
            }),
            source: "fixture/reviewer.md".into(),
            sha256: "a".repeat(64),
        })),
    });
    let request = SpawnAgentRequest {
        output_contract: None,
        role: Some(SpawnRoleSelection::Reference {
            reference,
            resolver: resolver.clone(),
        }),
        model: None,
        reasoning_effort: None,
        cancellation: CancellationToken::new(),
        caller,
        child_session_id: SessionId::new("named-child").unwrap(),
        task_name: "named-child".into(),
        message_id: MessageId::new("named-message").unwrap(),
        message: "review \"this\"\n示例".into(),
        fork_turns: ForkTurnSelection::None,
    };
    let (first, concurrent) = tokio::join!(
        kernel.spawn_agent(request.clone()),
        kernel.spawn_agent(request.clone())
    );
    let first = first.unwrap();
    assert_eq!(concurrent.unwrap(), first);
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
    let header = store.header(&first.session_id).await.unwrap();
    assert_eq!(
        header.spawn_role().unwrap().request_sha256,
        named_receipt_v1(&request)
    );
    assert_eq!(header.settings().default_model().model(), "chosen");
    assert_eq!(
        header.delegation_policy().unwrap().persona(),
        Some("first instructions")
    );
    let restored: SessionHeader =
        serde_json::from_slice(&serde_json::to_vec(&header).unwrap()).unwrap();
    assert_eq!(restored, header);
    {
        let mut seed = resolver.seed.lock().unwrap();
        let seed = seed.as_mut().unwrap();
        seed.role.persona = Some("edited instructions".into());
        seed.sha256 = "b".repeat(64);
    }
    let mut edited = request.clone();
    edited.child_session_id = SessionId::new("edited-child").unwrap();
    edited.task_name = "edited-child".into();
    edited.message_id = MessageId::new("edited-message").unwrap();
    edited.model = Some(rsi_ai_protocol::ModelRef::new("explicit", "override").unwrap());
    assert!(matches!(
        kernel.spawn_agent(edited.clone()).await,
        Err(TurnError::Invalid(message)) if message.contains("not authorized")
    ));
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
    edited.model = None;
    let edited_digest = named_receipt_v1(&edited);
    let edited = kernel.spawn_agent(edited).await.unwrap();
    let edited_header = store.header(&edited.session_id).await.unwrap();
    assert_eq!(
        edited_header.spawn_role().unwrap().request_sha256,
        edited_digest
    );
    assert_eq!(
        edited_header.delegation_policy().unwrap().persona(),
        Some("edited instructions")
    );
    assert_eq!(edited_header.settings().default_model().model(), "chosen");
    assert_eq!(
        header.delegation_policy().unwrap().persona(),
        Some("first instructions")
    );
    *resolver.seed.lock().unwrap() = None;
    assert_eq!(kernel.spawn_agent(request.clone()).await.unwrap(), first);
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 2);
    for (index, mut changed) in [
        request.clone(),
        request.clone(),
        request.clone(),
        request.clone(),
    ]
    .into_iter()
    .enumerate()
    {
        match index {
            0 => changed.message.push_str(" changed"),
            1 => changed.model = Some(rsi_ai_protocol::ModelRef::new("other", "model").unwrap()),
            2 => changed.fork_turns = ForkTurnSelection::All,
            _ => {
                let Some(SpawnRoleSelection::Reference { reference, .. }) = &mut changed.role
                else {
                    panic!("reference")
                };
                reference.name = "different".into();
            }
        }
        assert!(kernel.spawn_agent(changed).await.is_err());
    }
    let mut fresh = request.clone();
    fresh.child_session_id = SessionId::new("second-child").unwrap();
    fresh.task_name = "second-child".into();
    fresh.message_id = MessageId::new("second-message").unwrap();
    assert!(kernel.spawn_agent(fresh).await.is_err());
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
    assert!(
        store
            .header(&SessionId::new("second-child").unwrap())
            .await
            .is_err()
    );
    finish_control_tool(&kernel, &claim).await;
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    drop((claim, request, kernel, store));
    rsi_agent_store_sqlite::SqliteStore::verify(directory.path()).unwrap();
    let reopened = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(directory.path()).unwrap());
    assert_eq!(reopened.header(&first.session_id).await.unwrap(), header);
    assert_eq!(
        reopened.header(&edited.session_id).await.unwrap(),
        edited_header
    );
    let cold = AgentKernel::recover_with_clock(reopened, composition(), Arc::new(FixedClock))
        .await
        .unwrap();
    let workers = cold.start_workers();
    let _lease = cold.register("cold-worker".into()).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..2 {
        let claim = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            cold.claim("cold-worker", CancellationToken::new()),
        )
        .await
        .unwrap_or_else(|_| {
            panic!(
                "cold child claim timed out: seen={seen:?} health={:?}",
                cold.ready_health()
            )
        })
        .unwrap()
        .unwrap();
        let expected = if claim.session_id() == &first.session_id {
            &header
        } else {
            &edited_header
        };
        assert_eq!(claim.header().spawn_role(), expected.spawn_role());
        assert_eq!(
            claim.header().settings().default_model(),
            expected.settings().default_model()
        );
        assert_eq!(
            claim.header().delegation_policy(),
            expected.delegation_policy()
        );
        seen.insert(claim.session_id().clone());
        cold.finish_turn(&claim, &TurnOutcome::Completed)
            .await
            .unwrap();
    }
    assert_eq!(seen, [first.session_id, edited.session_id].into());
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
    cold.shutdown(workers).await.unwrap();
}

#[path = "tool_origin/program.rs"]
pub(crate) mod program;
