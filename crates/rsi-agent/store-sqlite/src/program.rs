//! Mechanical run membership and budget indexes; Kernel interprets lifecycle semantics.

use super::catalog_records::{AP_END, AP_PREFIX};
use super::session_index_pages::{PagedIndexCache, find_program, visit_program_runs_reverse};
use super::session_log::{self, IndexedProgramRun, SessionIndex, SessionLogState};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, MAXIMUM_SESSION_FACT_BYTES, Result,
    SessionId, SqliteStore, StoreError, TransactionBehavior, bounded_text, params, sql_error,
    validate_session_read_limit,
};
use rsi_agent_session_protocol::{
    MAXIMUM_AGENT_IDENTIFIER_BYTES, MAXIMUM_PROGRAM_RECORD_BYTES, ProgramRunEvent, ProgramRunId,
};
use rsi_agent_store_protocol::{
    MAXIMUM_PROGRAM_RECORDS, StoreProgramCursor, StoreProgramHead, StoreProgramPage,
    StoreProgramRecords, program_head_after,
};
use std::ops::ControlFlow;

const ACTIVE_PROGRAMS: &str =
    "SELECT substr(record_key, 4), CASE WHEN octet_length(payload) <= ?6 THEN payload END
     FROM store_records
     WHERE (record_key, payload) > (?1 || ?2, ?3) AND record_key < ?4
     ORDER BY record_key LIMIT ?5";

fn unfinished(runs: &[IndexedProgramRun]) -> Option<&StoreProgramHead> {
    runs.last()
        .map(|run| &run.head)
        .filter(|head| !head.terminal)
}

fn verify_active_program(
    connection: &Connection,
    session: &SessionId,
    runs: &[IndexedProgramRun],
) -> Result<()> {
    let active = unfinished(runs).map(|head| head.run_id.as_str());
    let matches: bool = connection
        .query_row(
            "SELECT (SELECT payload FROM store_records WHERE record_key = 'ap:' || ?1) IS ?2",
            params![session.as_str(), active],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if !matches {
        return Err(StoreError::Corrupt("active program index differs".into()));
    }
    Ok(())
}

fn validate_head(head: &StoreProgramHead) -> Result<()> {
    if head.record_count == 0
        || head.record_count > MAXIMUM_PROGRAM_RECORDS
        || head.encoded_bytes == 0
        || head.encoded_bytes > MAXIMUM_PROGRAM_RECORD_BYTES
        || head.first_control_seq == 0
        || head.last_control_seq < head.first_control_seq
    {
        return Err(StoreError::Corrupt(
            "program head exceeds record bounds".into(),
        ));
    }
    Ok(())
}

pub(super) fn insert(
    connection: &Connection,
    session: &SessionId,
    index: &mut SessionIndex,
    record: &AgentControlRecord,
) -> Result<()> {
    let AgentControlRecordBody::ProgramRun { run_id, event } = record.body() else {
        return Err(StoreError::Invalid(
            "program index requires its canonical event".into(),
        ));
    };
    let next = program_head_after(session, unfinished(&index.program_runs), record)?;
    if matches!(event, ProgramRunEvent::Accepted { .. }) {
        super::append::require_mailbox_slot(
            connection,
            session,
            "program completion notice has no reserved mailbox slot",
        )?;
        if find_program(connection, session, index, |head| {
            head.run_id == *run_id || head.creator_turn_id == next.creator_turn_id
        })?
        .is_some()
        {
            return Err(StoreError::Invalid(
                "program acceptance repeats a run or creator Turn".into(),
            ));
        }
        connection
            .execute(
                "INSERT INTO store_records(record_key, payload) VALUES ('ap:' || ?1, ?2)",
                params![session.as_str(), run_id.as_str()],
            )
            .map_err(sql_error)?;
    } else if next.terminal {
        let removed = connection
            .execute(
                "DELETE FROM store_records WHERE record_key = 'ap:' || ?1 AND payload = ?2",
                params![session.as_str(), run_id.as_str()],
            )
            .map_err(sql_error)?;
        if removed == 0 {
            return Err(StoreError::Corrupt("active program index differs".into()));
        }
    }
    record_head(&mut index.program_runs, next, record);
    Ok(())
}

// program_head_after admits an update only to the single unfinished run.
// Index spilling moves terminal prefixes, leaving this tail in place.
fn record_head(
    runs: &mut Vec<IndexedProgramRun>,
    head: StoreProgramHead,
    record: &AgentControlRecord,
) {
    let position = (record.seq(), record.encoded_len() as u64);
    if head.record_count == 1 {
        runs.push(IndexedProgramRun {
            head,
            records: vec![position],
        });
    } else {
        let entry = runs.last_mut().expect("validated unfinished program");
        entry.head = head;
        entry.records.push(position);
    }
}

impl SqliteStore {
    pub(super) async fn program_records(
        &self,
        session: &SessionId,
        run: &ProgramRunId,
    ) -> Result<Option<StoreProgramRecords>> {
        self.program_records_after(session, run, 0).await
    }

    pub(super) async fn program_records_after(
        &self,
        session: &SessionId,
        run: &ProgramRunId,
        after: u64,
    ) -> Result<Option<StoreProgramRecords>> {
        self.ensure_session_validated(session).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session) {
                Ok(None)
            } else {
                Err(StoreError::NotFound(session.to_string()))
            };
        }
        let lookup_id = session.clone();
        let session = session.clone();
        let run = run.clone();
        let root = self.inner.root.clone();
        let result = self
            .with_reader(move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&transaction, &session)?;
                let Some(entry) = find_program(&transaction, &session, &state.index, |head| {
                    head.run_id == run
                })?
                else {
                    return Ok(None);
                };
                validate_head(&entry.head)?;
                let selected: Vec<(u64, u64)> = entry
                    .records
                    .iter()
                    .copied()
                    .filter(|&(seq, _)| seq > after)
                    .take(MAXIMUM_PROGRAM_RECORDS as usize + 1)
                    .collect();
                let seqs: Vec<u64> = selected.iter().map(|&(seq, _)| seq).collect();
                let mut cache = PagedIndexCache::default();
                let controls = session_log::read_controls_admitted(
                    &root,
                    &transaction,
                    &session,
                    &state,
                    &mut cache,
                    &seqs,
                    MAXIMUM_SESSION_FACT_BYTES,
                )?;
                let mut records = Vec::with_capacity(controls.len());
                let mut bytes = 0_u64;
                for ((expected_seq, indexed_len), (record, _)) in selected.into_iter().zip(controls)
                {
                    let length = record.encoded_len() as u64;
                    bytes = bytes
                        .checked_add(length)
                        .ok_or_else(|| StoreError::Corrupt("program byte overflow".into()))?;
                    if bytes > MAXIMUM_PROGRAM_RECORD_BYTES
                        || records.len() >= MAXIMUM_PROGRAM_RECORDS as usize
                    {
                        return Err(StoreError::Corrupt("program records exceed bounds".into()));
                    }
                    if record.seq() != expected_seq || length != indexed_len {
                        return Err(StoreError::Corrupt(
                            "program control coordinates differ".into(),
                        ));
                    }
                    records.push(record);
                }
                let page = StoreProgramRecords {
                    head: entry.head.clone(),
                    records,
                };
                if after == 0 {
                    page.validate(&session, &run)?;
                }
                transaction.commit().map_err(sql_error)?;
                Ok(Some(page))
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    pub(super) async fn active_programs(
        &self,
        after: Option<&StoreProgramCursor>,
        limit: usize,
    ) -> Result<StoreProgramPage> {
        validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(StoreProgramPage {
                runs: Vec::new(),
                has_more: false,
            });
        }
        let after = after.cloned();
        self.with_reader(move |connection| {
            let (session, run) = after.as_ref().map_or(("", ""), |cursor| {
                (cursor.session_id.as_str(), cursor.run_id.as_str())
            });
            let mut statement = connection
                .prepare_cached(ACTIVE_PROGRAMS)
                .map_err(sql_error)?;
            let mut rows = statement
                .query(params![
                    AP_PREFIX,
                    session,
                    run,
                    AP_END,
                    i64::try_from(limit + 1).expect("admitted page limit fits SQLite INTEGER"),
                    i64::try_from(MAXIMUM_AGENT_IDENTIFIER_BYTES)
                        .expect("identifier limit fits SQLite INTEGER"),
                ])
                .map_err(sql_error)?;
            let mut runs = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let session =
                    bounded_text(row, 0, MAXIMUM_AGENT_IDENTIFIER_BYTES).map_err(sql_error)?;
                let run =
                    bounded_text(row, 1, MAXIMUM_AGENT_IDENTIFIER_BYTES).map_err(sql_error)?;
                runs.push(StoreProgramCursor {
                    session_id: SessionId::new(session)
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                    run_id: ProgramRunId::new(run)
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                });
            }
            let has_more = runs.len() > limit;
            runs.truncate(limit);
            Ok(StoreProgramPage { runs, has_more })
        })
        .await
    }

    pub(super) async fn program_history(
        &self,
        session: &SessionId,
        seed: u64,
        before: Option<u64>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreProgramHistoryPage> {
        if limit == 0
            || limit > rsi_agent_store_protocol::MAXIMUM_PROGRAM_HISTORY_ROWS
            || before.is_some_and(|n| n == 0 || n > seed.saturating_add(1))
        {
            return Err(StoreError::Invalid(
                "invalid program history cursor or limit".into(),
            ));
        }
        self.ensure_session_validated(session).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session) {
                Ok(rsi_agent_store_protocol::StoreProgramHistoryPage {
                    runs: Vec::new(),
                    has_more: false,
                })
            } else {
                Err(StoreError::NotFound(session.to_string()))
            };
        }
        let lookup_id = session.clone();
        let session = session.clone();
        let result = self
            .with_reader(move |connection| {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&tx, &session)?;
                verify_active_program(&tx, &session, &state.index.program_runs)?;
                let mut runs = Vec::new();
                let mut has_more = false;
                visit_program_runs_reverse(&tx, &session, &state.index, |entry| {
                    let accepted = entry.head.first_control_seq;
                    if entry.records.first().map(|&(seq, _)| seq) != Some(accepted)
                        || accepted > state.control_seq
                    {
                        return Err(StoreError::Corrupt(
                            "program head acceptance sequence disagrees with records".into(),
                        ));
                    }
                    if accepted > seed || before.is_some_and(|cursor| accepted >= cursor) {
                        return Ok(ControlFlow::Continue(()));
                    }
                    validate_head(&entry.head)?;
                    if u32::try_from(entry.records.len()).ok() != Some(entry.head.record_count)
                        || entry.records.last().map(|&(seq, _)| seq)
                            != Some(entry.head.last_control_seq)
                        || entry
                            .records
                            .iter()
                            .try_fold(0_u64, |sum, &(_, len)| sum.checked_add(len))
                            != Some(entry.head.encoded_bytes)
                        || (!entry.head.terminal
                            && unfinished(&state.index.program_runs) != Some(&entry.head))
                    {
                        return Err(StoreError::Corrupt(
                            "program head warm correlation disagrees with indexed state".into(),
                        ));
                    }
                    if runs.len() == limit {
                        has_more = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    runs.push(entry.head.clone());
                    Ok(ControlFlow::Continue(()))
                })?;
                tx.commit().map_err(sql_error)?;
                Ok(rsi_agent_store_protocol::StoreProgramHistoryPage { runs, has_more })
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(rsi_agent_store_protocol::StoreProgramHistoryPage {
                    runs: Vec::new(),
                    has_more: false,
                })
            }
            other => other,
        }
    }
}

#[derive(Default)]
pub(super) struct Projection {
    runs: Vec<IndexedProgramRun>,
}

impl Projection {
    pub(super) fn apply(&mut self, session: &SessionId, record: &AgentControlRecord) -> Result<()> {
        if !matches!(record.body(), AgentControlRecordBody::ProgramRun { .. }) {
            return Ok(());
        }
        let next = program_head_after(session, unfinished(&self.runs), record)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        record_head(&mut self.runs, next, record);
        Ok(())
    }

    pub(super) fn finish(
        self,
        connection: &Connection,
        session: &SessionId,
        state: &SessionLogState,
    ) -> Result<()> {
        if state.index.program_runs != self.runs {
            return Err(StoreError::Corrupt(
                "program history index differs from canonical controls".into(),
            ));
        }
        verify_active_program(connection, session, &self.runs)
    }
}
