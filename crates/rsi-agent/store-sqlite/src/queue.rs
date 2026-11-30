//! Bounded receipt lookup and immutable queue-slot projections over `SessionIndex`, `session_index_pages`, and `.log.zst`.

use super::feedback::read_control_from_state_or_staged;
use super::session_index_pages::find_queue_mutation_seq;
use super::session_log::{self, RawLogRecord, SessionIndex, SessionLogState};
use super::{
    AgentControlRecord, AgentControlRecordBody as Body, Connection, Path, Result, SessionId,
    StoreError,
};
use rsi_agent_session_protocol::{
    MAXIMUM_QUEUE_MUTATION_RECEIPT_BYTES, MAXIMUM_SESSION_FACT_BYTES, QueueMutationReceipt,
    QueueOperationId, QueueSlot,
};

const MAXIMUM_RECEIPT_CONTROL_BYTES: usize = MAXIMUM_QUEUE_MUTATION_RECEIPT_BYTES + 1024;

pub(super) fn acceptance_slot(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    staged: &[RawLogRecord],
    acceptance: &AgentControlRecord,
) -> Result<QueueSlot> {
    if acceptance.seq() > 1 {
        let previous = read_control_from_state_or_staged(
            root,
            connection,
            session,
            state,
            staged,
            acceptance.seq() - 1,
            MAXIMUM_SESSION_FACT_BYTES,
        )?;
        if matches!(previous.body(), Body::MessageSuccessor { .. }) {
            return acceptance_slot_from_link(acceptance, Some(&previous));
        }
    }
    acceptance_slot_from_link(acceptance, None)
}

pub(super) fn acceptance_slot_from_link(
    acceptance: &AgentControlRecord,
    previous: Option<&AgentControlRecord>,
) -> Result<QueueSlot> {
    let Body::MessageAccepted { message, .. } = acceptance.body() else {
        return Err(StoreError::Corrupt("queue acceptance is absent".into()));
    };
    if let Some(previous) = previous {
        let Body::MessageSuccessor {
            successor_id, slot, ..
        } = previous.body()
        else {
            return Err(StoreError::Corrupt(
                "queue predecessor is not a successor link".into(),
            ));
        };
        if previous.seq().checked_add(1) != Some(acceptance.seq())
            || successor_id != &message.message_id
        {
            return Err(StoreError::Corrupt(
                "queue successor identity or sequence differs".into(),
            ));
        }
        return Ok(slot.clone());
    }
    Ok(QueueSlot::initial(
        &message.message_id,
        acceptance.timestamp_ms(),
        acceptance.seq(),
    ))
}

pub(super) fn count(index: &SessionIndex) -> usize {
    (index.spilled_queue_mutations as usize).saturating_add(index.queue_mutations.len())
}

pub(super) fn receipt_position(index: &SessionIndex, operation: &QueueOperationId) -> Option<u64> {
    index.queue_mutations.get(operation.as_str()).copied()
}

pub(super) fn read(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    operation: &QueueOperationId,
) -> Result<Option<QueueMutationReceipt>> {
    let state = session_log::load_any_session_log_state(connection, session)?;
    let Some(seq) =
        find_queue_mutation_seq(connection, session, &state.index, operation.as_str())?
    else {
        return Ok(None);
    };
    let record = read_control_from_state_or_staged(
        root,
        connection,
        session,
        &state,
        &[],
        seq,
        MAXIMUM_RECEIPT_CONTROL_BYTES,
    )?;
    let Body::QueueMutationRecorded { receipt } = record.body() else {
        return Err(StoreError::Corrupt(
            "queue receipt index points to another control".into(),
        ));
    };
    if &receipt.operation_id != operation {
        return Err(StoreError::Corrupt(
            "queue receipt operation differs".into(),
        ));
    }
    receipt
        .validate()
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    Ok(Some(receipt.clone()))
}

pub(super) fn insert(
    connection: &Connection,
    session: &SessionId,
    index: &mut SessionIndex,
    receipt: &QueueMutationReceipt,
) -> Result<()> {
    receipt
        .validate()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    if find_queue_mutation_seq(connection, session, index, receipt.operation_id.as_str())?.is_some()
    {
        return Err(StoreError::Invalid(
            "queue receipt operation already exists".into(),
        ));
    }
    index
        .queue_mutations
        .insert(receipt.operation_id.to_string(), receipt.control_seq);
    Ok(())
}

pub(super) fn validate_successor(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    predecessor: &super::StoreAgentMessage,
    link: &AgentControlRecord,
) -> Result<()> {
    let acceptance = read_control_from_state_or_staged(
        root,
        connection,
        session,
        state,
        &[],
        link.seq() + 1,
        MAXIMUM_SESSION_FACT_BYTES,
    )?;
    let receipt = read_control_from_state_or_staged(
        root,
        connection,
        session,
        state,
        &[],
        link.seq() + 2,
        MAXIMUM_RECEIPT_CONTROL_BYTES,
    )?;
    rsi_agent_store_protocol::validate_queue_successor(predecessor, link, &acceptance, &receipt)?;
    rsi_agent_store_protocol::validate_queue_suffix(&[link.clone(), acceptance, receipt])
}

pub(super) fn validate_receipt_boundary(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
    state: &SessionLogState,
    record: &AgentControlRecord,
) -> Result<()> {
    use rsi_agent_session_protocol::QueueMutationOutcome;
    let Body::QueueMutationRecorded { receipt } = record.body() else {
        return Ok(());
    };
    let span = match receipt.outcome {
        QueueMutationOutcome::Rejected { .. } => 0,
        QueueMutationOutcome::Withdrawn => 1,
        _ => 2,
    };
    let mut records = Vec::with_capacity(span + 1);
    let start = record
        .seq()
        .checked_sub(span as u64)
        .filter(|seq| *seq > 0)
        .ok_or_else(|| StoreError::Corrupt("queue receipt has no mutation boundary".into()))?;
    for seq in start..record.seq() {
        records.push(read_control_from_state_or_staged(
            root,
            connection,
            session,
            state,
            &[],
            seq,
            MAXIMUM_SESSION_FACT_BYTES,
        )?);
    }
    records.push(record.clone());
    rsi_agent_store_protocol::validate_queue_suffix(&records)?;
    if matches!(receipt.outcome, QueueMutationOutcome::Withdrawn) {
        let predecessor = super::validation::read_indexed_agent_message(
            root,
            connection,
            session,
            &receipt.expected_message_id,
        )?;
        if predecessor.queue_slot.id != receipt.slot_id {
            return Err(StoreError::Corrupt(
                "withdraw receipt has a foreign slot".into(),
            ));
        }
    }
    Ok(())
}
