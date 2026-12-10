//! Mechanical run membership and budget indexes; Kernel interprets lifecycle semantics.

use super::catalog_records::{
    AP_END, AP_PREFIX, ap_key, session_prefix_bounds, split_session_suffix,
};
use super::session_index_pages::{
    PagedIndexCache, find_program_for_creator, find_program_run, visit_program_runs_reverse,
};
use super::session_log::{self, IndexedProgramRun, SessionIndex, SessionLogState};
use super::{
    AgentControlRecord, AgentControlRecordBody, Connection, MAXIMUM_SESSION_FACT_BYTES, Result,
    SessionId, SqliteStore, StoreError, TransactionBehavior, bounded_text, params, sql_error,
    sqlite_u64, validate_session_read_limit,
};
use rsi_agent_session_protocol::{MAXIMUM_PROGRAM_RECORD_BYTES, ProgramRunEvent, ProgramRunId};
use rsi_agent_store_protocol::{
    MAXIMUM_PROGRAM_RECORDS, StoreProgramCursor, StoreProgramHead, StoreProgramPage,
    StoreProgramRecords, program_head_after,
};
use std::ops::ControlFlow;

const OCCUPIED_MAILBOX_SQL: &str = "SELECT (SELECT COUNT(*)
    FROM store_records
    WHERE record_key >= 'pm:' || ?1 || char(1)
      AND record_key < 'pm:' || ?1 || char(2))
    + (SELECT COUNT(*)
    FROM store_records
    WHERE substr(record_key, 1, 3) = 'aa:'
      AND json_extract(payload, '$.p') = ?1
      AND json_extract(payload, '$.rb') IS NOT NULL)";
const HAS_ACTIVE_RUN_SQL: &str = "SELECT EXISTS(SELECT 1
    FROM store_records
    WHERE record_key >= 'ap:' || ?1 || char(1)
      AND record_key < 'ap:' || ?1 || char(2))";
const ACTIVE_RUNS_AFTER_SQL: &str = "SELECT record_key
    FROM store_records
    WHERE record_key > ?1 AND record_key < ?2
    ORDER BY record_key
    LIMIT ?3";
const ACTIVE_RUNS_FIRST_SQL: &str = "SELECT record_key
    FROM store_records
    WHERE record_key >= ?1 AND record_key < ?2
    ORDER BY record_key
    LIMIT ?3";

fn validate_head(run: &ProgramRunId, head: &StoreProgramHead) -> Result<()> {
    if &head.run_id != run
        || head.record_count == 0
        || head.record_count > MAXIMUM_PROGRAM_RECORDS
        || head.encoded_bytes == 0
        || head.encoded_bytes > MAXIMUM_PROGRAM_RECORD_BYTES
        || head.first_control_seq == 0
        || head.last_control_seq < head.first_control_seq
    {
        return Err(StoreError::Corrupt(
            "program index identity or budget mismatch".into(),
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
    let existing_pos = index
        .program_runs
        .iter()
        .position(|entry| entry.head.run_id == *run_id);
    let spilled_previous = if existing_pos.is_none() {
        find_program_run(connection, session, index, run_id)?.map(|entry| entry.head)
    } else {
        None
    };
    let previous = existing_pos
        .map(|pos| &index.program_runs[pos].head)
        .or(spilled_previous.as_ref());
    let next = program_head_after(session, previous, record)?;

    if matches!(event, ProgramRunEvent::Accepted { .. }) {
        let occupied = connection
            .query_row(OCCUPIED_MAILBOX_SQL, [session.as_str()], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(sql_error)?;
        if occupied
            >= sqlite_u64(
                "program index bound",
                rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES as u64,
            )?
        {
            return Err(StoreError::Invalid(
                "program completion notice has no reserved mailbox slot".into(),
            ));
        }
        let active = connection
            .query_row(HAS_ACTIVE_RUN_SQL, [session.as_str()], |row| {
                row.get::<_, bool>(0)
            })
            .map_err(sql_error)?;
        let repeated_creator =
            find_program_for_creator(connection, session, index, &next.creator_turn_id)?.is_some();
        if active || repeated_creator {
            return Err(StoreError::Invalid(
                "program acceptance repeats a creator Turn or overlaps an unfinished run".into(),
            ));
        }
        if !next.terminal {
            connection
                .execute(
                    "INSERT INTO store_records(record_key, payload) VALUES (?1, ?2)",
                    params![ap_key(session.as_str(), run_id.as_str()), next.creator_turn_id.as_str()],
                )
                .map_err(sql_error)?;
        }
        index.program_runs.push(IndexedProgramRun {
            head: next,
            records: vec![(record.seq(), record.encoded_len() as u64)],
        });
    } else {
        let pos = existing_pos
            .ok_or_else(|| StoreError::Invalid("program event has no accepted run".into()))?;
        if next.terminal {
            connection
                .execute(
                    "DELETE FROM store_records WHERE record_key = ?1",
                    [ap_key(session.as_str(), run_id.as_str())],
                )
                .map_err(sql_error)?;
        }
        let entry = &mut index.program_runs[pos];
        entry.head = next;
        entry
            .records
            .push((record.seq(), record.encoded_len() as u64));
    }
    Ok(())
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
            let Some(entry) = find_program_run(&transaction, &session, &state.index, &run)? else {
                return Ok(None);
            };
            validate_head(&run, &entry.head)?;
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
            for ((expected_seq, indexed_len), (record, _)) in selected.into_iter().zip(controls) {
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
            let sql = if after.is_some() {
                ACTIVE_RUNS_AFTER_SQL
            } else {
                ACTIVE_RUNS_FIRST_SQL
            };
            let mut statement = connection.prepare(sql).map_err(sql_error)?;
            let mut rows = if let Some(after) = after {
                let cursor = ap_key(after.session_id.as_str(), after.run_id.as_str());
                statement.query(params![
                    cursor,
                    AP_END,
                    sqlite_u64("program index bound", (limit + 1) as u64)?
                ])
            } else {
                statement.query(params![
                    AP_PREFIX,
                    AP_END,
                    sqlite_u64("program index bound", (limit + 1) as u64)?
                ])
            }
            .map_err(sql_error)?;
            let mut runs = Vec::new();
            let max_key = 4 + 2 * rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
            while let Some(row) = rows.next().map_err(sql_error)? {
                let key = bounded_text(row, 0, max_key).map_err(sql_error)?;
                let (session, run) = split_session_suffix(&key, AP_PREFIX)?;
                runs.push(StoreProgramCursor {
                    session_id: SessionId::new(session.to_owned())
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                    run_id: ProgramRunId::new(run.to_owned())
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
            let mut runs = Vec::new();
            let mut has_more = false;
            visit_program_runs_reverse(&tx, &session, &state.index, |entry| {
                let accepted = entry.head.first_control_seq;
                if accepted > seed || before.is_some_and(|cursor| accepted >= cursor) {
                    if entry.records.first().map(|&(seq, _)| seq) != Some(accepted)
                        || accepted > state.control_seq
                    {
                        return Err(StoreError::Corrupt(
                            "program head acceptance sequence disagrees with records".into(),
                        ));
                    }
                    return Ok(ControlFlow::Continue(()));
                }
                validate_head(&entry.head.run_id, &entry.head)?;
                let sum_bytes: u64 = entry.records.iter().map(|&(_, b)| b).sum();
                let active_in_sql: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = ?1)",
                        [ap_key(session.as_str(), entry.head.run_id.as_str())],
                        |row| row.get(0),
                    )
                    .map_err(sql_error)?;
                if entry.records.first().map(|&(seq, _)| seq) != Some(accepted)
                    || entry.records.last().map(|&(seq, _)| seq) != Some(entry.head.last_control_seq)
                    || u32::try_from(entry.records.len()).ok() != Some(entry.head.record_count)
                    || sum_bytes != entry.head.encoded_bytes
                    || active_in_sql == entry.head.terminal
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
    active: Option<StoreProgramHead>,
    runs: Vec<IndexedProgramRun>,
}

impl Projection {
    pub(super) fn apply(&mut self, session: &SessionId, record: &AgentControlRecord) -> Result<()> {
        let AgentControlRecordBody::ProgramRun { run_id, event } = record.body() else {
            return Ok(());
        };
        let next = program_head_after(session, self.active.as_ref(), record)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        if matches!(event, ProgramRunEvent::Accepted { .. }) {
            self.runs.push(IndexedProgramRun {
                head: next.clone(),
                records: vec![(record.seq(), record.encoded_len() as u64)],
            });
        } else {
            let entry = self
                .runs
                .iter_mut()
                .find(|entry| entry.head.run_id == *run_id)
                .ok_or_else(|| StoreError::Corrupt("missing accepted program run".into()))?;
            entry.head = next.clone();
            entry
                .records
                .push((record.seq(), record.encoded_len() as u64));
        }
        self.active = (!next.terminal).then_some(next);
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
        let (lower, upper) = session_prefix_bounds(AP_PREFIX, session.as_str());
        let mut statement = connection
            .prepare(
                "SELECT record_key, payload FROM store_records
                 WHERE record_key >= ?1 AND record_key < ?2
                 ORDER BY record_key",
            )
            .map_err(sql_error)?;
        let mut rows = statement.query(params![lower, upper]).map_err(sql_error)?;
        let mut actual = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            let key = bounded_text(row, 0, 520).map_err(sql_error)?;
            let (_, run_id) = split_session_suffix(&key, AP_PREFIX)?;
            let creator = bounded_text(row, 1, 256).map_err(sql_error)?;
            actual.push((run_id.to_owned(), creator));
        }
        let expected: Vec<(String, String)> = self
            .active
            .into_iter()
            .map(|head| (head.run_id.to_string(), head.creator_turn_id.to_string()))
            .collect();
        if actual != expected {
            return Err(StoreError::Corrupt("active program index differs".into()));
        }
        Ok(())
    }
}
