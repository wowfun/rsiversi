//! Bounded canonical counterparts for shared Program graph validation.

use super::session_index_pages::{PagedIndexCache, find_activation_controls, find_program};
use super::session_log;
use super::{
    AgentControlRecord, Connection, MAXIMUM_SESSION_FACT_BYTES, MessageId, Path, Result,
    SessionHeader, SessionId, StoreAgentMessage, StoreError, read_session_header_row, validation,
};
use rsi_agent_store_protocol::{ProgramGraphQuery, ProgramGraphRead};

pub(super) struct Graph<'a> {
    pub root: &'a Path,
    pub connection: &'a Connection,
}

impl ProgramGraphRead for Graph<'_> {
    fn header(&self, session: &SessionId) -> Result<SessionHeader> {
        read_session_header_row(self.connection, session).map(|(header, _)| header)
    }

    fn message(&self, session: &SessionId, message: &MessageId) -> Result<StoreAgentMessage> {
        validation::read_indexed_agent_message(self.root, self.connection, session, message)
    }

    fn control(
        &self,
        session: &SessionId,
        query: ProgramGraphQuery<'_>,
    ) -> Result<AgentControlRecord> {
        let state =
            session_log::load_any_session_log_state(self.connection, session).map_err(|error| {
                match error {
                    StoreError::NotFound(_) => missing(),
                    other => other,
                }
            })?;
        let mut cache = PagedIndexCache::default();
        match query {
            ProgramGraphQuery::Admission(run_id, _)
            | ProgramGraphQuery::Start(run_id, _)
            | ProgramGraphQuery::Terminal(run_id) => {
                let run = find_program(self.connection, session, &state.index, |head| {
                    &head.run_id == run_id
                })?
                .ok_or_else(missing)?;
                let seqs: Vec<u64> = run.records.iter().map(|(seq, _)| *seq).collect();
                let controls = session_log::read_controls_admitted(
                    self.root,
                    self.connection,
                    session,
                    &state,
                    &mut cache,
                    &seqs,
                    MAXIMUM_SESSION_FACT_BYTES,
                )?;
                let mut matched = None;
                for (record, _) in controls {
                    if query.matches(record.body()) && matched.replace(record).is_some() {
                        return Err(missing());
                    }
                }
                matched.ok_or_else(missing)
            }
            ProgramGraphQuery::Sink(act_id) | ProgramGraphQuery::Settlement(act_id) => {
                let seqs = find_activation_controls(
                    self.connection,
                    session,
                    &state.index,
                    act_id.as_str(),
                )?
                .ok_or_else(missing)?;
                let controls = session_log::read_controls_admitted(
                    self.root,
                    self.connection,
                    session,
                    &state,
                    &mut cache,
                    &seqs,
                    MAXIMUM_SESSION_FACT_BYTES,
                )?;
                let mut matched = None;
                for (record, _) in controls {
                    if query.matches(record.body()) && matched.replace(record).is_some() {
                        return Err(missing());
                    }
                }
                matched.ok_or_else(missing)
            }
        }
    }
}

fn missing() -> StoreError {
    StoreError::Invalid("Program graph counterpart is absent, duplicated or inconsistent".into())
}
