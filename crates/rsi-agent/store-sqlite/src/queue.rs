//! Queue receipt positions and bounded canonical lookup.

use super::session_index_pages::find_queue_mutation_seq;
use super::session_log::{self, SessionIndex};
use super::{AgentControlRecordBody as Body, Connection, Path, Result, SessionId, StoreError};
use rsi_agent_session_protocol::{
    MAXIMUM_QUEUE_MUTATION_RECEIPT_BYTES, QueueMutationReceipt, QueueOperationId,
};

const MAXIMUM_RECEIPT_CONTROL_BYTES: usize = MAXIMUM_QUEUE_MUTATION_RECEIPT_BYTES + 1024;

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
    let state = session_log::load_live_session_log_state(connection, session)?;
    let Some(seq) = find_queue_mutation_seq(connection, session, &state.index, operation.as_str())?
    else {
        return Ok(None);
    };
    let record = session_log::ControlReader::new(root, connection, session).read(
        &state,
        seq,
        MAXIMUM_RECEIPT_CONTROL_BYTES,
    )?;
    let Body::QueueMutationRecorded { receipt } = record.into_body() else {
        return Err(StoreError::Corrupt(
            "queue receipt index points to another control".into(),
        ));
    };
    rsi_counters::observe!(Verification);
    if &receipt.operation_id != operation {
        return Err(StoreError::Corrupt(
            "queue receipt operation differs".into(),
        ));
    }
    Ok(Some(receipt))
}

pub(super) fn insert(
    connection: &Connection,
    session: &SessionId,
    index: &mut SessionIndex,
    receipt: &QueueMutationReceipt,
) -> Result<()> {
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
