//! Indexed reads of canonical message feedback over `SessionIndex` and `.log.zst`.

use super::session_log::{self, RawLogRecord, SessionIndex, SessionLogState};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, MAXIMUM_SESSION_FACT_BYTES, Path,
    Result, SessionFact, SessionId, StoreError,
};
use rsi_agent_session_protocol::{MessageFeedbackChange, SavedMessageFeedback};
use std::num::NonZeroU64;

pub(super) fn read_from_state(
    root: &Path,
    session: &SessionId,
    state: &SessionLogState,
    staged: &[RawLogRecord],
    message: NonZeroU64,
    through: u64,
) -> Result<Option<SavedMessageFeedback>> {
    let Some(positions) = state.index.message_feedback.get(&message.get()) else {
        return Ok(None);
    };
    let Some(&seq) = positions.iter().rev().find(|&&seq| seq <= through) else {
        return Ok(None);
    };
    let record = read_control_from_state_or_staged(
        root,
        session,
        &state.index,
        state.tail_frame.as_deref(),
        staged,
        seq,
        MAXIMUM_SESSION_FACT_BYTES,
    )?;
    let version = NonZeroU64::new(record.seq()).expect("validated control");
    match record.into_body() {
        AgentControlRecordBody::MessageFeedbackChanged { change }
            if change.message_seq == message =>
        {
            Ok(change
                .value
                .map(|value| SavedMessageFeedback { version, value }))
        }
        _ => Err(StoreError::Corrupt(
            "feedback index disagrees with its canonical record".into(),
        )),
    }
}

pub(super) fn read(
    root: &Path,
    db: &Connection,
    session: &SessionId,
    message: NonZeroU64,
    through: u64,
) -> Result<Option<SavedMessageFeedback>> {
    let state = session_log::load_any_session_log_state(db, session)?;
    read_from_state(root, session, &state, &[], message, through)
}

pub(super) fn validate_and_insert(
    root: &Path,
    session: &SessionId,
    state: &mut SessionLogState,
    staged_records: &[RawLogRecord],
    batch_facts: &[std::sync::Arc<SessionFact>],
    change: &MessageFeedbackChange,
    control_seq: u64,
    fact_cut: u64,
) -> Result<()> {
    let current = read_from_state(
        root,
        session,
        state,
        staged_records,
        change.message_seq,
        control_seq - 1,
    )?;
    let target_seq = change.message_seq.get();
    rsi_agent_store_protocol::validate_feedback_append(change, current.as_ref(), || {
        if target_seq > fact_cut {
            return Ok(false);
        }
        if let Some(in_batch) = batch_facts.iter().find(|fact| fact.seq() == target_seq) {
            return Ok(in_batch.body().is_feedback_target());
        }
        let mut facts = session_log::read_facts_admitted(
            root,
            session,
            &state.index,
            state.tail_frame.as_deref(),
            &[target_seq],
        )?;
        Ok(facts
            .pop()
            .is_some_and(|fact| fact.body().is_feedback_target()))
    })?;
    state
        .index
        .message_feedback
        .entry(target_seq)
        .or_default()
        .push(control_seq);
    Ok(())
}

pub(super) fn validate_change_replay(
    root: &Path,
    session: &SessionId,
    state: &SessionLogState,
    change: &MessageFeedbackChange,
    control_seq: u64,
    fact_cut: u64,
) -> Result<()> {
    let positions = state
        .index
        .message_feedback
        .get(&change.message_seq.get())
        .ok_or_else(|| StoreError::Corrupt("missing feedback index entry".into()))?;
    if !positions.contains(&control_seq) {
        return Err(StoreError::Corrupt(
            "feedback control missing from session_index".into(),
        ));
    }
    let current = read_from_state(
        root,
        session,
        state,
        &[],
        change.message_seq,
        control_seq - 1,
    )?;
    let target_seq = change.message_seq.get();
    rsi_agent_store_protocol::validate_feedback_append(change, current.as_ref(), || {
        if target_seq > fact_cut {
            return Ok(false);
        }
        let mut facts = session_log::read_facts_admitted(
            root,
            session,
            &state.index,
            state.tail_frame.as_deref(),
            &[target_seq],
        )?;
        Ok(facts
            .pop()
            .is_some_and(|fact| fact.body().is_feedback_target()))
    })
}

pub(super) fn read_control_from_state_or_staged(
    root: &Path,
    session: &SessionId,
    index: &SessionIndex,
    tail_frame: Option<&[u8]>,
    staged: &[RawLogRecord],
    target_seq: u64,
    maximum: usize,
) -> Result<AgentControlRecord> {
    for item in staged {
        if let RawLogRecord::Control { seq, meta, json } = item
            && *seq == target_seq
        {
            if meta.encoded_bytes() > maximum {
                return Err(StoreError::Corrupt(format!(
                    "Agent control exceeds {maximum} encoded bytes"
                )));
            }
            let record: AgentControlRecord = super::cas::decode_projected_json(
                "Agent control record",
                (
                    i64::try_from(meta.encoded_bytes()).expect("bounded control"),
                    Some(json.as_str()),
                ),
                maximum,
            )?;
            if record.seq() != target_seq {
                return Err(StoreError::Corrupt("control cursor differs".into()));
            }
            return Ok(record);
        }
    }
    let mut records =
        session_log::read_controls_admitted(root, session, index, tail_frame, &[target_seq], maximum)?;
    records
        .pop()
        .map(|(record, _)| record)
        .ok_or_else(|| StoreError::Corrupt("absent canonical control".into()))
}
