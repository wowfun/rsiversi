//! Indexed reads of canonical message feedback over `SessionIndex`, `session_index_pages`, and `.log.zst`.

use super::session_index_pages::{PagedIndexCache, find_feedback_control_seq};
use super::session_log::{self, SessionLogState};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, MAXIMUM_SESSION_FACT_BYTES, Path,
    Result, SessionFact, SessionId, StoreError,
};
use rsi_agent_session_protocol::{MessageFeedbackChange, SavedMessageFeedback};
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::Arc;

pub(super) fn read(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: session_log::LogView<'_>,
    staged: &[AgentControlRecord],
    message: NonZeroU64,
) -> Result<Option<SavedMessageFeedback>> {
    let Some(seq) = find_feedback_control_seq(connection, session, state.index, message.get())?
    else {
        return Ok(None);
    };
    let record = session_log::ControlReader::new(root, connection, session).read_or_staged(
        state,
        staged,
        seq,
        MAXIMUM_SESSION_FACT_BYTES,
    )?;
    let version = NonZeroU64::new(record.seq()).expect("validated control");
    match record.into_owned().into_body() {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_and_insert(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &mut SessionLogState,
    staged_records: &[AgentControlRecord],
    batch_facts: &[Arc<SessionFact>],
    change: &MessageFeedbackChange,
    control_seq: u64,
    fact_cut: u64,
) -> Result<()> {
    let current = read(
        root,
        connection,
        session,
        state.view(),
        staged_records,
        change.message_seq,
    )?;
    let target_seq = change.message_seq.get();
    rsi_agent_store_protocol::validate_feedback_append(change, current.as_ref(), || {
        valid_target(
            root,
            connection,
            session,
            state,
            batch_facts,
            target_seq,
            fact_cut,
        )
    })?;
    Arc::make_mut(&mut state.index)
        .message_feedback
        .entry(target_seq)
        .or_default()
        .push(control_seq);
    Ok(())
}

pub(super) fn valid_target(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    batch_facts: &[Arc<SessionFact>],
    target_seq: u64,
    fact_cut: u64,
) -> Result<bool> {
    if target_seq > fact_cut {
        return Ok(false);
    }
    if let Some(in_batch) = batch_facts.iter().find(|fact| fact.seq() == target_seq) {
        return Ok(in_batch.body().is_feedback_target());
    }
    let mut cache = PagedIndexCache::default();
    let mut facts = session_log::read_facts_admitted(
        &mut session_log::FactReader::new(root, connection),
        session,
        state.view(),
        &mut cache,
        [target_seq],
    )?;
    Ok(facts
        .pop()
        .is_some_and(|fact| fact.body().is_feedback_target()))
}

pub(super) struct Replay<'a> {
    index: &'a BTreeMap<u64, Vec<u64>>,
    pending: BTreeMap<u64, (&'a [u64], Option<SavedMessageFeedback>)>,
    completed: usize,
}

impl<'a> Replay<'a> {
    pub(super) fn new(state: &'a SessionLogState) -> Self {
        Self {
            index: &state.index.message_feedback,
            pending: BTreeMap::new(),
            completed: 0,
        }
    }

    pub(super) fn apply(
        &mut self,
        change: &MessageFeedbackChange,
        seq: u64,
        target: impl FnOnce() -> Result<bool>,
    ) -> Result<()> {
        let id = change.message_seq.get();
        let (positions, head) = self
            .pending
            .remove(&id)
            .unwrap_or_else(|| (self.index.get(&id).map_or(&[][..], Vec::as_slice), None));
        if positions.first() != Some(&seq) {
            return Err(StoreError::Corrupt(
                "feedback index differs from canonical order".into(),
            ));
        }
        rsi_agent_store_protocol::validate_feedback_append(change, head.as_ref(), target)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        if positions.len() == 1 {
            self.completed += 1;
        } else {
            let next = change.value.clone().map(|value| SavedMessageFeedback {
                version: NonZeroU64::new(seq).expect("contiguous canonical control"),
                value,
            });
            self.pending.insert(id, (&positions[1..], next));
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<()> {
        if self.completed != self.index.len() {
            return Err(StoreError::Corrupt("extra feedback index entry".into()));
        }
        Ok(())
    }
}
