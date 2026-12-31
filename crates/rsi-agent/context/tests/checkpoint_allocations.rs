//! Full-builder allocation bounds and cold recovery of the retained model request.
#![expect(
    unsafe_code,
    reason = "isolated allocation regression delegates all memory operations to System"
)]
use rsi_agent_context::{
    ContextLimits, ContextPage, DefaultContextBuilder, ModelContextState, PlannedCompaction,
};
use rsi_agent_session_protocol::*;
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
fn add(size: usize) {
    ALLOCATED.fetch_add(size, Ordering::Relaxed);
    let now = LIVE.fetch_add(size, Ordering::Relaxed) + size;
    PEAK.fetch_max(now, Ordering::Relaxed);
}
// SAFETY: Delegation preserves allocator pointers and layouts; accounting uses atomics only.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: The caller supplies a valid GlobalAlloc layout.
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            add(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // SAFETY: The caller supplies a valid GlobalAlloc layout.
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            add(l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        // SAFETY: This delegated allocator owns the pointer with its original layout.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        // SAFETY: The pointer, layout and size satisfy the caller's realloc contract.
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            LIVE.fetch_sub(l.size(), Ordering::Relaxed);
            add(n);
        }
        q
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn checkpoint_history() -> Vec<Arc<SessionFact>> {
    let mut facts = Vec::with_capacity(72);
    for i in 0..24_u64 {
        let turn = TurnId::new(format!("turn-{i}")).unwrap();
        facts.push(Arc::new(
            SessionFact::new(
                i * 3 + 1,
                1,
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id: turn.clone(),
                    text: "payload-界\"".repeat(65536),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap(),
        ));
        facts.push(Arc::new(
            SessionFact::new(
                i * 3 + 2,
                1,
                SessionFactBody::StepInputsPrepared {
                    turn_id: turn.clone(),
                    step_id: StepId::new("fixture-input").unwrap(),
                    decision: StepInputDecision::enter(vec![PreparedInput::Claimed {
                        claim: InputClaimRef::new(i * 3 + 1, 0).unwrap(),
                    }])
                    .unwrap(),
                },
            )
            .unwrap(),
        ));
        facts.push(Arc::new(
            SessionFact::new(
                i * 3 + 3,
                1,
                SessionFactBody::TurnTerminal {
                    turn_id: turn,
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        ));
    }
    facts
}

#[test]
fn full_builder_encodes_and_restores_one_checkpoint_allocation() {
    let header = SessionHeader::new_local(
        SessionId::new("checkpoint-probe").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("fixture").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "system",
            ModelRef::new("fixture", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap();
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header.clone(),
        ContextLimits::new(1024, 32 * 1024 * 1024).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    let facts = checkpoint_history();
    let first_ingest = ALLOCATED.load(Ordering::Relaxed);
    state.ingest(ContextPage::Canonical(&facts[..12])).unwrap();
    let first_allocated = ALLOCATED.load(Ordering::Relaxed) - first_ingest;
    assert_preparation_allocations(&mut state);
    let remaining_ingest = ALLOCATED.load(Ordering::Relaxed);
    state.ingest(ContextPage::Canonical(&facts[12..])).unwrap();
    let ingest_bytes = first_allocated + (ALLOCATED.load(Ordering::Relaxed) - remaining_ingest);
    println!("ingest_allocated_bytes={ingest_bytes}");
    drop(facts);
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let bytes = state.checkpoint().unwrap();
    let additional = PEAK.load(Ordering::Relaxed) - before;
    println!(
        "{{\"checkpoint_bytes\":{},\"peak_additional_bytes\":{additional}}}",
        bytes.len()
    );
    assert_checkpoint_contract(&bytes);
    assert!(
        additional <= bytes.len() + 64 * 1024,
        "checkpoint needs only its framed allocation and turn metadata: {additional}"
    );
    let expected = summary_plan(&state);
    let position = state.through_seq();
    drop(state);
    let mut restored = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header,
        ContextLimits::new(1024, 32 * 1024 * 1024).unwrap(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    restored.restore(&bytes).unwrap();
    assert_eq!(restored.through_seq(), position);
    let actual = assert_planning_allocations(&restored, bytes.len());
    assert_eq!(actual.plan, expected.plan);
    assert!(
        actual.request == expected.request,
        "cold recovery changed the summary request"
    );
    drop(actual);
    drop(expected);
    assert_installation_allocations(&mut restored);
}

fn assert_checkpoint_contract(bytes: &[u8]) {
    let magic = b"rsi-agent-model-context-v8\0";
    assert!(bytes.starts_with(magic));
    let prefix = magic.len();
    let metadata_len = u32::from_le_bytes(bytes[prefix..prefix + 4].try_into().unwrap()) as usize;
    let metadata: serde_json::Value =
        serde_json::from_slice(&bytes[prefix + 4..prefix + 4 + metadata_len]).unwrap();
    assert_eq!(metadata["builder"]["semantic_version"], "2.21.0");
    let payload = &bytes[prefix + 4 + metadata_len..];
    let decoded: serde_json::Value = serde_json::from_slice(payload).unwrap();
    assert_eq!(decoded["version"], 28);
    assert_eq!(
        metadata["through_seq"].as_u64().unwrap(),
        decoded["through_seq"]
    );
    assert!(metadata["header_fingerprint"].is_string());
    assert!(metadata["limits"].is_object());
    assert!(decoded.get("header_fingerprint").is_none());
    assert!(decoded.get("retention_limits").is_none());
    assert!(decoded.get("omitted_turns").is_none());
    assert!(decoded["semantic"].is_object());
    assert!(decoded["semantic"].get("last_region").is_none());
    assert_eq!(
        decoded["step_prompt"],
        serde_json::json!({"mode":"append_to_header", "sections":[]})
    );
    assert_eq!(decoded["turns"].as_array().unwrap().len(), 24);
    let expected_text = "payload-界\"".repeat(65536);
    for (index, turn) in decoded["turns"].as_array().unwrap().iter().enumerate() {
        assert!(turn.get("runtime_context").is_none());
        assert!(turn.get("claimed").is_none());
        assert!(turn.get("batches").is_none());
        assert!(
            turn.get("context_input_times").is_none(),
            "empty timing metadata is not stored"
        );
        let key: (String, String) = serde_json::from_str(turn["id"].as_str().unwrap()).unwrap();
        assert_eq!(key, ("checkpoint-probe".into(), format!("turn-{index}")));
        assert!(
            turn["messages"][0]["content"][0]["content"]["text"] == expected_text,
            "retained message changed"
        );
    }
}

fn assert_preparation_allocations(state: &mut ModelContextState) {
    let options = rsi_ai_protocol::LanguageRequestOptions::default();
    let model = ModelRef::new("fixture", "model").unwrap();
    let profile = profile();
    let start = ALLOCATED.load(Ordering::Relaxed);
    assert!(
        state
            .plan_compaction(&options, &model, &profile, None, false)
            .unwrap()
            .is_none()
    );
    let separate = state.build(options.clone(), &model, &profile).unwrap();
    let separate_bytes = ALLOCATED.load(Ordering::Relaxed) - start;
    let start = ALLOCATED.load(Ordering::Relaxed);
    let rsi_agent_context::ContextPreparation::Request(prepared) =
        state.prepare(options, &model, &profile).unwrap()
    else {
        panic!("unexpected compaction")
    };
    let prepared_bytes = ALLOCATED.load(Ordering::Relaxed) - start;
    assert_eq!(prepared, separate);
    assert!(
        prepared
            .messages()
            .iter()
            .zip(separate.messages())
            .all(|(a, b)| std::ptr::eq(a.content(), b.content())),
        "requests must share unchanged message blocks"
    );
    assert!(
        prepared_bytes < separate_bytes,
        "preparation must avoid the second projection"
    );
    println!(
        "preparation allocated_bytes={prepared_bytes} separate_plan_build_bytes={separate_bytes}"
    );
}

fn summary_plan(state: &ModelContextState) -> PlannedCompaction {
    state
        .plan_compaction(
            &rsi_ai_protocol::LanguageRequestOptions::default(),
            &ModelRef::new("fixture", "model").unwrap(),
            &profile(),
            Some(CompactionTrigger::ProviderContextLimit),
            false,
        )
        .unwrap()
        .unwrap()
}

fn assert_planning_allocations(
    state: &ModelContextState,
    checkpoint_bytes: usize,
) -> PlannedCompaction {
    let before = LIVE.load(Ordering::Relaxed);
    let allocated_before = ALLOCATED.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let planned = summary_plan(state);
    let additional = PEAK.load(Ordering::Relaxed) - before;
    let allocated = ALLOCATED.load(Ordering::Relaxed) - allocated_before;
    println!(
        "planning peak_additional_bytes={additional} allocated_bytes={allocated} selections={}",
        planned.plan.selections.len()
    );
    assert!(
        allocated < 3 * checkpoint_bytes,
        "planning repeatedly copied retained history: {allocated}"
    );
    planned
}

fn assert_installation_allocations(state: &mut ModelContextState) {
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};
    let turn = TurnId::new("install-probe").unwrap();
    let effect = EffectId::new("install-summary").unwrap();
    let mut sequence = state.through_seq() + 1;
    let mut ingest = |state: &mut ModelContextState, body| {
        let fact = Arc::new(SessionFact::new(sequence, 1, body).unwrap());
        sequence += 1;
        state.ingest(ContextPage::Canonical(&[fact])).unwrap();
    };
    ingest(
        state,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn.clone(),
            text: "current".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    );
    let planned = summary_plan(state);
    ingest(
        state,
        SessionFactBody::ModelIntent {
            evidence: RequestEvidence::Unavailable {
                reason: EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            purpose: ModelPurpose::ContextCompaction(Box::new(planned.plan)),
            snapshot: summary_snapshot(),
        },
    );
    ingest(
        state,
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: effect.clone(),
        },
    );
    let mut events = [
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Text,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Text("brief factual summary".into()),
        },
        LanguageEvent::ContentFinished { index: 0 },
    ]
    .to_vec();
    let allocated_before = ALLOCATED.load(Ordering::Relaxed);
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    ingest(
        state,
        SessionFactBody::ModelAttemptSettled {
            purpose: ModelEventPurpose::ContextCompaction,
            turn_id: turn.clone(),
            effect_id: effect.clone(),
            attempt: {
                events.push(LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                });
                rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    events.into_iter().map(|event| (0, event)),
                    true,
                )
                .unwrap()
            },
        },
    );
    let allocated = ALLOCATED.load(Ordering::Relaxed) - allocated_before;
    let additional = PEAK.load(Ordering::Relaxed).saturating_sub(before);
    assert!(state.summary_installed(&effect));
    println!("installation allocated_bytes={allocated} peak_additional_bytes={additional}");
    // An untouched payload alone is > 700 KiB. Metadata and selected-turn
    // replacements must not clone even one of those retained message bodies.
    assert!(
        allocated < 512 * 1024,
        "installation copied unaffected payloads: {allocated}"
    );
}

fn summary_snapshot() -> rsi_ai_protocol::PreparedCallSnapshot {
    use rsi_ai_protocol::{AiCapability, PreparedCallSnapshot, RetryPolicy};
    PreparedCallSnapshot {
        language_settings: None,
        call_id: "summary".into(),
        deployment_id: "fixture".into(),
        provider_family: "fixture".into(),
        capability: AiCapability::Language,
        model: "model".into(),
        protocol: "test".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "fixture".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    }
}

fn profile() -> rsi_ai_protocol::LanguageProfile {
    rsi_ai_protocol::LanguageProfile::new(
        // This fixture isolates a no-pressure build with a multi-MiB transcript.
        12_000_000,
        4096,
        8192,
        rsi_ai_protocol::ToolDialect::Responses,
        true,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap()
}
