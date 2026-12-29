//! Bounded validation and summaries must not allocate their full JSON encoding.
#![expect(
    unsafe_code,
    reason = "test allocator delegates unchanged pointers and layouts to System"
)]
use rsi_agent_session_protocol::{
    ActivationId, ActivationOutcome, AgentMessage, AgentMessageContent, AgentMessageSource,
    MAXIMUM_AGENT_IDENTIFIER_BYTES, MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS, MAXIMUM_TURN_TEXT_BYTES,
    MessageId, MessageOptions, OutputContract, PriceQuote, PriceTable, SessionFact,
    SessionFactBody, SessionId, StepId, TurnId,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
struct Counting;
static ENABLED: AtomicBool = AtomicBool::new(false);
static LARGE: AtomicUsize = AtomicUsize::new(0);
fn observe(size: usize) {
    if size >= 8192 && ENABLED.load(Ordering::Relaxed) {
        LARGE.fetch_add(1, Ordering::Relaxed);
    }
}
// SAFETY: Every operation forwards its original layout and pointer to System;
// allocation-free atomics only observe requested sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        observe(layout.size());
        // SAFETY: The caller supplies GlobalAlloc's valid layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        observe(layout.size());
        // SAFETY: The caller supplies GlobalAlloc's valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer and layout belong to this delegated allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if size > layout.size() {
            observe(size);
        }
        // SAFETY: The caller satisfies GlobalAlloc's reallocation contract.
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;
#[test]
fn bounded_validation_and_summaries_avoid_full_encoded_copies() {
    let body = SessionFactBody::TurnAccepted {
        turn_id: TurnId::new("large-turn").unwrap(),
        text: "x".repeat(MAXIMUM_TURN_TEXT_BYTES),
        model: None,
        reasoning_effort: None,
        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
        require_approval: false,
    };
    ENABLED.store(true, Ordering::Relaxed);
    let record = SessionFact::new(1, 1, body).unwrap();
    ENABLED.store(false, Ordering::Relaxed);
    assert_eq!(
        LARGE.swap(0, Ordering::Relaxed),
        1,
        "grow once for a long contiguous string and retain that buffer"
    );
    assert_eq!(
        record.encoded_body().unwrap(),
        serde_json::to_vec(record.body()).unwrap()
    );

    let accepted = AgentMessage {
        message_id: MessageId::new("m".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![
            AgentMessageContent::Text {
                text: "\u{7}"
                    .repeat(MAXIMUM_TURN_TEXT_BYTES / MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS),
            };
            MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS
        ],
        options: MessageOptions::default(),
    };
    let turn = TurnId::new("t".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap();
    let step = StepId::new("s".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap();
    ENABLED.store(true, Ordering::Relaxed);
    let claim =
        SessionFact::from_accepted_message(u64::MAX, u64::MAX, turn, step, accepted).unwrap();
    ENABLED.store(false, Ordering::Relaxed);
    assert_eq!(LARGE.swap(0, Ordering::Relaxed), 0);
    assert!(claim.encoded_body().is_none());
    assert_eq!(
        claim.encoded_len(),
        serde_json::to_vec(&claim).unwrap().len()
    );

    let message = AgentMessage {
        message_id: MessageId::new("completion").unwrap(),
        source: AgentMessageSource::Completion {
            child_session_id: SessionId::new("child").unwrap(),
            activation_id: ActivationId::new("activation").unwrap(),
            outcome: ActivationOutcome::Completed { result: None },
        },
        content: vec![AgentMessageContent::Text {
            text: "\\".repeat(6000),
        }],
        options: MessageOptions::default(),
    };
    ENABLED.store(true, Ordering::Relaxed);
    let rejected = message.validate();
    ENABLED.store(false, Ordering::Relaxed);
    assert!(
        rejected
            .unwrap_err()
            .to_string()
            .contains("encoded Completion")
    );
    assert_eq!(LARGE.swap(0, Ordering::Relaxed), 0);

    let contract = OutputContract::new(serde_json::json!({"type":"object"})).unwrap();
    contract.validate_value(&serde_json::json!({})).unwrap();
    let value = serde_json::json!({"text":"x".repeat(200_000)});
    ENABLED.store(true, Ordering::Relaxed);
    let summary = contract.summarize(&value);
    ENABLED.store(false, Ordering::Relaxed);
    assert!(summary.is_ok());
    assert_eq!(LARGE.swap(0, Ordering::Relaxed), 0);

    let quotes = (0..192)
        .map(|id| {
            serde_json::from_value(serde_json::json!({
                "model":{"deployment":"fixture","model":format!("text-{id}")},
                "endpoint_fingerprint":"endpoint","currency":"USD","input_nanos":1,"output_nanos":2
            }))
            .unwrap()
        })
        .collect::<Vec<PriceQuote>>();
    let expected = serde_json::to_vec(&quotes).unwrap();
    ENABLED.store(true, Ordering::Relaxed);
    let prices = PriceTable::try_from(quotes).unwrap();
    serde_json::to_writer(std::io::sink(), &prices).unwrap();
    ENABLED.store(false, Ordering::Relaxed);
    assert_eq!(LARGE.load(Ordering::Relaxed), 0);
    assert_eq!(serde_json::to_vec(&prices).unwrap(), expected);
}
