use super::session_index_pages::{
    PagedIndexCache, find_program_for_creator, find_turn_anywhere, latest_command_fact_seq,
    latest_settled_for_slot, load_merged_session_index, previous_intent_seq,
    turn_contains_model_effect, visit_control_metas_forward, visit_fact_metas_backward,
    visit_fact_metas_forward,
};
use super::session_log::{self, SettledMessageEntry};
use super::*;
use rsi_agent_store_protocol::{MailboxRead, admit_page_record};
use std::ops::ControlFlow;

pub(super) const LIST_READY_MESSAGES_AFTER_SQL: &str =
    "SELECT json_extract(r.payload, '$.s'),
            json_extract(r.payload, '$.m'),
            json_extract(r.payload, '$.rc'),
            json_extract(r.payload, '$.rt'),
            CASE WHEN octet_length(json_extract(r.payload, '$.src')) <= 12
                 THEN json_extract(r.payload, '$.src') ELSE '' END
     FROM store_records AS r
     WHERE substr(r.record_key, 1, 3) = 'pm:'
       AND json_extract(r.payload, '$.rc') IS NOT NULL
       AND json_extract(r.payload, '$.r') = ?1
       AND COALESCE((SELECT json_extract(meta_json, '$.p') FROM sessions WHERE session_id = json_extract(r.payload, '$.s')), 0) = 0
       AND (printf('%016x', json_extract(r.payload, '$.rt')) || char(1) || json_extract(r.payload, '$.s') || char(1) || printf('%016x', json_extract(r.payload, '$.rc')))
           > (printf('%016x', ?2) || char(1) || ?3 || char(1) || printf('%016x', ?4))
     ORDER BY printf('%016x', json_extract(r.payload, '$.rt')) || char(1) || json_extract(r.payload, '$.s') || char(1) || printf('%016x', json_extract(r.payload, '$.rc')) LIMIT ?5";

const LIST_READY_MESSAGES_FIRST_SQL: &str =
    "SELECT json_extract(r.payload, '$.s'),
            json_extract(r.payload, '$.m'),
            json_extract(r.payload, '$.rc'),
            json_extract(r.payload, '$.rt'),
            CASE WHEN octet_length(json_extract(r.payload, '$.src')) <= 12
                 THEN json_extract(r.payload, '$.src') ELSE '' END
     FROM store_records AS r
     WHERE substr(r.record_key, 1, 3) = 'pm:'
       AND json_extract(r.payload, '$.rc') IS NOT NULL
       AND json_extract(r.payload, '$.r') = ?1
       AND COALESCE((SELECT json_extract(meta_json, '$.p') FROM sessions WHERE session_id = json_extract(r.payload, '$.s')), 0) = 0
     ORDER BY printf('%016x', json_extract(r.payload, '$.rt')) || char(1) || json_extract(r.payload, '$.s') || char(1) || printf('%016x', json_extract(r.payload, '$.rc')) LIMIT ?5";

pub(super) const LIST_AGENT_CHILDREN_AFTER_SQL: &str =
    "SELECT substr(record_key, 4),
            json_extract(payload, '$.path'),
            json_extract(payload, '$.t')
     FROM store_records
     WHERE substr(record_key, 1, 3) = 'an:'
       AND json_extract(payload, '$.p') = ?1
       AND record_key > 'an:' || ?2
       AND NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || substr(store_records.record_key, 4))
     ORDER BY record_key LIMIT ?3";

const LIST_AGENT_CHILDREN_FIRST_SQL: &str =
    "SELECT substr(record_key, 4),
            json_extract(payload, '$.path'),
            json_extract(payload, '$.t')
     FROM store_records
     WHERE substr(record_key, 1, 3) = 'an:'
       AND json_extract(payload, '$.p') = ?1
       AND NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || substr(store_records.record_key, 4))
     ORDER BY record_key LIMIT ?3";

pub(super) const LIST_WAITING_ACTIVATIONS_AFTER_SQL: &str =
    "SELECT substr(record_key, 4) FROM store_records
     WHERE substr(record_key, 1, 3) = 'aa:'
       AND json_extract(payload, '$.ph') = 'waiting'
       AND record_key > 'aa:' || ?1
     ORDER BY record_key LIMIT ?2";

pub(super) const LIST_WAITING_ACTIVATIONS_FIRST_SQL: &str =
    "SELECT substr(record_key, 4) FROM store_records
     WHERE substr(record_key, 1, 3) = 'aa:'
       AND json_extract(payload, '$.ph') = 'waiting'
     ORDER BY record_key LIMIT ?2";

pub(super) const LIST_READY_ROOTS_AFTER_SQL: &str =
    "SELECT json_extract(r.payload, '$.r') FROM store_records AS r
     WHERE substr(r.record_key, 1, 3) = 'pm:'
       AND json_extract(r.payload, '$.rc') IS NOT NULL
       AND json_extract(r.payload, '$.r') > ?1
       AND COALESCE((SELECT json_extract(meta_json, '$.p') FROM sessions WHERE session_id = json_extract(r.payload, '$.s')), 0) = 0
     ORDER BY json_extract(r.payload, '$.r') LIMIT ?2";

pub(super) const LIST_READY_ROOTS_FIRST_SQL: &str =
    "SELECT json_extract(r.payload, '$.r') FROM store_records AS r
     WHERE substr(r.record_key, 1, 3) = 'pm:'
       AND json_extract(r.payload, '$.rc') IS NOT NULL
       AND COALESCE((SELECT json_extract(meta_json, '$.p') FROM sessions WHERE session_id = json_extract(r.payload, '$.s')), 0) = 0
     ORDER BY json_extract(r.payload, '$.r') LIMIT ?2";

fn read_pending_metadata(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<Vec<rsi_agent_store_protocol::StorePendingMessage>> {
    use rsi_agent_session_protocol::{MAXIMUM_PENDING_AGENT_MESSAGES, MessageDelivery};
    use rsi_agent_store_protocol::StorePendingMessage;
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(payload) <= ?3 THEN payload END
             FROM store_records
             WHERE substr(record_key, 1, 3) = 'pm:'
               AND json_extract(payload, '$.s') = ?1
             ORDER BY json_extract(payload, '$.ac') LIMIT ?2",
        )
        .map_err(sql_error)?;
    let rows = statement
        .query_map(
            params![
                session_id.as_str(),
                i64::try_from(MAXIMUM_PENDING_AGENT_MESSAGES + 1).expect("bounded mailbox"),
                i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
                    .expect("bounded record"),
            ],
            |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
        )
        .map_err(sql_error)?;
    let mut pending = Vec::new();
    for row in rows {
        let raw = row.map_err(sql_error)?;
        let rec = catalog_records::PendingMessageRecord::decode(raw.as_deref())?;
        let permits_promotion = matches!(rec.src.as_str(), "completion" | "program")
            || (rec.d == "steer" && rec.bt.is_some());
        pending.push(StorePendingMessage {
            queue_slot: rsi_agent_session_protocol::QueueSlot {
                id: rsi_agent_session_protocol::QueueSlotId::new(rec.qs)
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                timestamp_ms: rec.qt,
                control_seq: rec.qc,
            },
            source_kind: crate::append::decode_message_source(rec.src.as_bytes())?,
            has_turn_options: rec.o,
            permits_promotion,
            message_id: MessageId::new(rec.m)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            delivery: match rec.d.as_str() {
                "next_turn" => MessageDelivery::NextTurn,
                "next_step" => MessageDelivery::NextStep,
                "steer" => MessageDelivery::Steer,
                _ => return Err(StoreError::Corrupt("invalid inspected delivery".into())),
            },
            target: super::append::mailbox_target(rec.rc.is_some()),
            bound_turn_id: rec
                .bt
                .map(TurnId::new)
                .transpose()
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            accepted_control_seq: rec.ac,
        });
    }
    if pending.len() > MAXIMUM_PENDING_AGENT_MESSAGES {
        return Err(StoreError::Corrupt("pending message limit exceeded".into()));
    }
    Ok(pending)
}

impl SqliteStore {
    async fn read_summary_row(&self, session_id: &SessionId) -> Result<StoreRecentSession> {
        if self.inner.connections.get().is_none() {
            return self
                .inner
                .blanks
                .summary(session_id)
                .ok_or_else(|| StoreError::NotFound(session_id.to_string()));
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader_named(StoreOperation::Header, move |connection| {
                let mut statement = validation::live_headers(connection)?;
                validation::read_selected_header(&mut statement, &session_id)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) => self
                .inner
                .blanks
                .summary(&lookup_id)
                .ok_or_else(|| StoreError::NotFound(lookup_id.to_string())),
            other => other,
        }
    }
}

fn live_watermarks(
    connection: &Connection,
    session_id: SessionId,
) -> Result<StoreSessionWatermarks> {
    let raw = connection
        .query_row(
            "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END FROM sessions
             WHERE session_id = ?1
               AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
            params![
                session_id.as_str(),
                i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                    .expect("bounded session meta")
            ],
            |row| optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES),
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
    let meta = catalog_records::SessionCatalogMeta::decode(raw.as_deref())?;
    Ok(StoreSessionWatermarks {
        session_id,
        durable_fact_seq: meta.fs,
        durable_control_seq: meta.cs,
    })
}

#[async_trait]
#[allow(clippy::too_many_lines)]
impl SessionStore for SqliteStore {
    async fn save_blank(
        &self,
        header: SessionHeader,
        previous_preset: Option<rsi_agent_session_protocol::AgentPresetId>,
    ) -> Result<()> {
        use rsi_agent_store_protocol::BlankWrite;
        if self.inner.blanks.is_enabled() {
            let writer_permit = self
                .inner
                .writer_admission
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| StoreError::Io("SQLite writer admission closed".into()))?;
            if let Some(existing) = self.inner.blanks.get(header.session_id()) {
                match BlankWrite::compare(
                    Some((&existing, true)),
                    &header,
                    previous_preset.as_ref(),
                )? {
                    BlankWrite::Keep => return Ok(()),
                    BlankWrite::SelectPreset if blanks::is_eligible_ordinary_root(&header) => {
                        return self.inner.blanks.save(header).await;
                    }
                    BlankWrite::Insert | BlankWrite::SelectPreset => {}
                }
            } else if blanks::is_eligible_ordinary_root(&header) {
                let present_in_sqlite = if self.inner.connections.get().is_none() {
                    false
                } else {
                    let check_id = header.session_id().clone();
                    self.with_reader(move |connection| {
                        connection
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1)
                                     OR EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                                [check_id.as_str()],
                                |row| row.get::<_, bool>(0),
                            )
                            .map_err(sql_error)
                    })
                    .await?
                };
                if !present_in_sqlite {
                    match BlankWrite::compare(None, &header, previous_preset.as_ref())? {
                        BlankWrite::Insert => {
                            return self.inner.blanks.save(header).await;
                        }
                        BlankWrite::Keep => return Ok(()),
                        BlankWrite::SelectPreset => {}
                    }
                }
            }
            drop(writer_permit);
        }
        let owner = Arc::clone(&self.inner);
        let promoted_any = self
            .with_writer(move |connection| {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                let mut ancestors = Vec::new();
                if let Some(origin) = header.fork_origin() {
                    ancestors.push(origin.root_session_id.clone());
                    ancestors.push(origin.parent.session_id().clone());
                }
                let promoted = owner.promote_blanks_in_tx(&tx, &ancestors)?;
                let id = header.session_id();
                let references = reference_index::Writer::new(&tx, id)?;
                let saved = match validation::read_session_summary(&tx, id) {
                    Ok(record) => Some(record),
                    Err(StoreError::NotFound(_)) => None,
                    Err(error) => return Err(error),
                };
                match BlankWrite::compare(
                    saved.as_ref().map(|row| (&row.header, row.is_blank())),
                    &header,
                    previous_preset.as_ref(),
                )? {
                    BlankWrite::Insert => {
                        append::insert_session(&tx, &header, &references)?;
                    }
                    BlankWrite::Keep => {}
                    BlankWrite::SelectPreset => {
                        tx.execute(
                            "UPDATE sessions SET header_json=?2 WHERE session_id=?1",
                            params![id.as_str(), super::encode_json("header", &header)?],
                        )
                        .map_err(sql_error)?;
                    }
                }
                tx.commit().map_err(sql_error)?;
                Ok(owner.blanks.mark_promoted_in_memory(&promoted))
            })
            .await?;
        if promoted_any {
            self.inner.blanks.flush_prunes().await;
        }
        Ok(())
    }

    async fn read_message_feedback(
        &self,
        id: &SessionId,
        message: std::num::NonZeroU64,
    ) -> Result<rsi_agent_store_protocol::StoreMessageFeedback> {
        let blank_feedback = |id: &SessionId| rsi_agent_store_protocol::StoreMessageFeedback {
            watermarks: StoreSessionWatermarks {
                session_id: id.clone(),
                durable_fact_seq: 0,
                durable_control_seq: 0,
            },
            current: None,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(id) {
                Ok(blank_feedback(id))
            } else {
                Err(StoreError::NotFound(id.to_string()))
            };
        }
        let lookup_id = id.clone();
        let id = id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
                let tx = connection.transaction().map_err(sql_error)?;
                let watermarks = live_watermarks(&tx, id)?;
                let current = super::feedback::read(
                    &root,
                    &tx,
                    &watermarks.session_id,
                    message,
                    watermarks.durable_control_seq,
                )?;
                Ok(rsi_agent_store_protocol::StoreMessageFeedback {
                    watermarks,
                    current,
                })
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_feedback(&lookup_id))
            }
            other => other,
        }
    }

    async fn manual_compaction_fact(
        &self,
        session: &SessionId,
        command: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<SessionFact>> {
        if self.inner.connections.get().is_none() {
            return Ok(None);
        }
        let id = session.clone();
        let command = command.clone();
        let root = Arc::clone(&self.inner.root);
        self.with_reader(move |connection| {
            let tx = connection.transaction().map_err(sql_error)?;
            reference_index::available(&tx, &id)?;
            let state = match session_log::load_live_session_log_state(&tx, &id) {
                Ok(state) => state,
                Err(StoreError::NotFound(_)) => return Ok(None),
                Err(error) => return Err(error),
            };
            let Some(seq) = latest_command_fact_seq(&tx, &id, &state.index, command.as_str())?
            else {
                return Ok(None);
            };
            let mut cache = PagedIndexCache::default();
            let mut facts =
                session_log::read_facts_admitted(&root, &tx, &id, &state, &mut cache, &[seq])?;
            Ok(facts.pop())
        })
        .await
    }

    async fn previous_model_intent(
        &self,
        session_id: &SessionId,
        before: u64,
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> Result<Option<u64>> {
        use rsi_agent_session_protocol::ModelEventPurpose;
        let is_compaction = matches!(purpose, ModelEventPurpose::ContextCompaction);
        let _ = sqlite_u64("intent cursor", before)?;
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(None)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let id = session_id.clone();
        let result = self
            .with_reader(move |connection| {
                let tx = connection.transaction().map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&tx, &id)?;
                let upper = before.saturating_sub(1).min(state.durable_seq);
                if upper == 0 {
                    return Ok(None);
                }
                previous_intent_seq(&tx, &id, &state.index, upper, is_compaction)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    fn maintenance(&self) -> Option<&dyn rsi_agent_store_protocol::StoreMaintenance> {
        Some(self)
    }

    async fn contains_model_intent(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        effect_id: &rsi_agent_session_protocol::EffectId,
    ) -> Result<bool> {
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return Ok(false);
        }
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        let effect_id = effect_id.clone();
        self.with_reader(move |connection| {
            let transaction = connection.transaction().map_err(sql_error)?;
            reference_index::available(&transaction, &session_id)?;
            let state = match session_log::load_live_session_log_state(&transaction, &session_id) {
                Ok(state) => state,
                Err(StoreError::NotFound(_)) => return Ok(false),
                Err(error) => return Err(error),
            };
            let Some((turn_ord, turn)) =
                find_turn_anywhere(&transaction, &session_id, &state.index, turn_id.as_str())?
            else {
                return Ok(false);
            };
            turn_contains_model_effect(
                &transaction,
                &session_id,
                &state.index,
                turn_ord,
                &turn,
                effect_id.as_str(),
                session_log::MODEL_EFFECT_INTENT,
            )
        })
        .await
    }

    async fn session_activity_summaries(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<Vec<Option<rsi_agent_store_protocol::StoreActivityRow>>>
    {
        self.activity_summaries(sessions).await
    }

    async fn list_session_activity(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        scope: rsi_agent_store_protocol::ActivityScope<'_>,
        after: Option<&rsi_agent_store_protocol::StoreActivityCursor>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreActivityPage> {
        self.activity_page(locations, scope, after, limit).await
    }

    async fn session_order_seed(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        coordinates: Option<&rsi_agent_session_protocol::ExecutionCoordinates>,
    ) -> Result<rsi_agent_store_protocol::StoreOrderSeed> {
        self.order_seed(locations, coordinates).await
    }

    async fn list_program_notices(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramNotice>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreProgramNoticePage> {
        use rsi_agent_store_protocol::{StoreProgramNotice, StoreProgramNoticePage};
        validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(StoreProgramNoticePage {
                notices: Vec::new(),
                has_more: false,
            });
        }
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sql = if after.is_some() {
                "SELECT record_key FROM store_records
                 WHERE substr(record_key, 1, 3) = 'pm:'
                   AND json_extract(payload, '$.src') = 'program'
                   AND record_key > ?1
                   AND record_key < 'pm;'
                   AND NOT EXISTS (
                       SELECT 1 FROM store_records t
                       WHERE t.record_key = 'st:' || substr(store_records.record_key, 4, instr(substr(store_records.record_key, 4), char(1)) - 1)
                   )
                 ORDER BY record_key LIMIT ?2"
            } else {
                "SELECT record_key FROM store_records
                 WHERE substr(record_key, 1, 3) = 'pm:'
                   AND json_extract(payload, '$.src') = 'program'
                   AND NOT EXISTS (
                       SELECT 1 FROM store_records t
                       WHERE t.record_key = 'st:' || substr(store_records.record_key, 4, instr(substr(store_records.record_key, 4), char(1)) - 1)
                   )
                 ORDER BY record_key LIMIT ?1"
            };
            let mut statement = connection.prepare(sql).map_err(sql_error)?;
            let mut rows = if let Some(after) = after {
                statement.query(params![
                    catalog_records::pm_key(after.session_id.as_str(), after.message_id.as_str()),
                    sqlite_u64("program notice limit", (limit + 1) as u64)?
                ])
            } else {
                statement.query([sqlite_u64("program notice limit", (limit + 1) as u64)?])
            }
            .map_err(sql_error)?;
            let mut notices = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let key = bounded_text(row, 0, 520).map_err(sql_error)?;
                let (sid, mid) =
                    catalog_records::split_session_suffix(&key, catalog_records::PM_PREFIX)?;
                notices.push(StoreProgramNotice {
                    session_id: SessionId::new(sid.to_owned())
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                    message_id: MessageId::new(mid.to_owned())
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                });
            }
            let has_more = notices.len() > limit;
            notices.truncate(limit);
            Ok(StoreProgramNoticePage { notices, has_more })
        })
        .await
    }

    async fn program_run_for_creator(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> Result<Option<rsi_agent_session_protocol::ProgramRunId>> {
        self.ensure_session_validated(session).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session) {
                Ok(None)
            } else {
                Err(StoreError::NotFound(session.to_string()))
            };
        }
        let lookup_id = session.clone();
        let (session, turn) = (session.clone(), turn.clone());
        let result = self
            .with_reader(move |connection| {
                let transaction = connection.transaction().map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&transaction, &session)?;
                find_program_for_creator(&transaction, &session, &state.index, &turn)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    async fn read_program_records(
        &self,
        session: &SessionId,
        run: &rsi_agent_session_protocol::ProgramRunId,
    ) -> Result<Option<rsi_agent_store_protocol::StoreProgramRecords>> {
        self.program_records(session, run).await
    }

    async fn read_program_records_after(
        &self,
        session: &SessionId,
        run: &rsi_agent_session_protocol::ProgramRunId,
        after: u64,
    ) -> Result<Option<rsi_agent_store_protocol::StoreProgramRecords>> {
        self.program_records_after(session, run, after).await
    }

    async fn list_program_history(
        &self,
        session: &SessionId,
        seed: u64,
        before: Option<u64>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreProgramHistoryPage> {
        self.program_history(session, seed, before, limit).await
    }

    async fn list_active_program_runs(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramCursor>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreProgramPage> {
        self.active_programs(after, limit).await
    }

    async fn read_fact_window(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<rsi_agent_store_protocol::StoreFactWindow> {
        self.fact_window(session_id, after_seq, limit, maximum_bytes)
            .await
    }

    async fn read_fact_suffix(
        &self,
        session_id: &SessionId,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<rsi_agent_store_protocol::StoreFactSuffix> {
        self.fact_suffix(session_id, limit, maximum_bytes).await
    }

    async fn prepare_session(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::SessionValidationLease> {
        self.pin_session(session_id).await
    }

    async fn read_watermarks(&self, session_id: &SessionId) -> Result<StoreSessionWatermarks> {
        let blank_watermarks = |id: &SessionId| StoreSessionWatermarks {
            session_id: id.clone(),
            durable_fact_seq: 0,
            durable_control_seq: 0,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_watermarks(session_id))
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader_named(StoreOperation::Watermarks, move |connection| {
                live_watermarks(connection, session_id)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_watermarks(&lookup_id))
            }
            other => other,
        }
    }

    async fn append(&self, batch: AppendBatch) -> Result<AppendCommit> {
        batch.validate()?;
        let session_id = batch.session_id.clone();
        if !self.touch_validated_session(&session_id)
            && (batch.header.is_none() || self.session_exists(&session_id).await?)
        {
            self.ensure_session_validated(&session_id).await?;
        }
        let owner = Arc::clone(&self.inner);
        let (commit, promoted_any) = self
            .with_writer(move |connection| {
                let mut journal = session_log::LogRollbackJournal::new(&owner.root);
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                let promoted = owner.promote_blanks_in_tx(&transaction, &[batch.session_id.clone()])?;
                let references = reference_index::Writer::new(&transaction, &batch.session_id)?;
                let durable_seq =
                    append_facts(&owner.root, &transaction, &batch, &references, &mut journal)?;
                super::activity::advance_activity(
                    &transaction,
                    &batch.session_id,
                    rsi_agent_store_protocol::appended_activity(
                        batch.header.as_ref(),
                        &batch.facts,
                        &[],
                    ),
                )?;
                transaction.commit().map_err(sql_error)?;
                journal.commit();
                let promoted_any = owner.blanks.mark_promoted_in_memory(&promoted);
                Ok((AppendCommit { durable_seq }, promoted_any))
            })
            .await?;
        if promoted_any {
            self.inner.blanks.flush_prunes().await;
        }
        self.mark_session_validated(session_id);
        Ok(commit)
    }

    async fn commit_agent(&self, commit: AtomicAgentCommit) -> Result<AtomicAgentCommitResult> {
        commit.validate()?;
        for append in &commit.sessions {
            if !self.touch_validated_session(&append.session_id)
                && (append.header.is_none() || self.session_exists(&append.session_id).await?)
            {
                self.ensure_session_validated(&append.session_id).await?;
            }
        }
        for guard in &commit.required_active_activations {
            if let Err(error) = self.ensure_session_validated(&guard.session_id).await {
                return Err(match error {
                    StoreError::NotFound(_) => StoreError::ActivationGuardConflict {
                        session: guard.session_id.to_string(),
                    },
                    other => other,
                });
            }
        }
        let mut commit = commit;
        let mut proofs = BTreeSet::new();
        loop {
            let known = proofs.clone();
            let owner = Arc::clone(&self.inner);
            let attempt = self
                .with_writer(move |connection| {
                    let mut journal = session_log::LogRollbackJournal::new(&owner.root);
                    let transaction = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(sql_error)?;
                    validate_sqlite_activation_guards(&transaction, &commit)?;
                    let mut to_promote = Vec::new();
                    for append in &commit.sessions {
                        if let Some(header) = &append.header
                            && let Some(origin) = header.fork_origin()
                        {
                            to_promote.push(origin.root_session_id.clone());
                            to_promote.push(origin.parent.session_id().clone());
                        }
                        to_promote.push(append.session_id.clone());
                    }
                    let promoted = owner.promote_blanks_in_tx(&transaction, &to_promote)?;
                    if let Some(guard) = &commit.quiescent_descendants_of {
                        let root = &guard.session_id;
                        let exists = transaction
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1 AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1))",
                                [root.as_str()],
                                |row| row.get::<_, bool>(0),
                            )
                            .map_err(sql_error)?;
                        if exists {
                            let snapshot = read_agent_subtree(&transaction, root)?;
                            let missing: Vec<_> = subtree_session_ids(&snapshot)
                                .filter(|id| !known.contains(*id) && !owner.touch_validated_session(id))
                                .cloned()
                                .collect();
                            if !missing.is_empty() {
                                return Ok(Err((commit, missing)));
                            }
                        }
                    }
                    let graph =
                        rsi_agent_store_protocol::ProgramGraphChecks::capture(&commit.sessions);
                    let mut sessions = Vec::with_capacity(commit.sessions.len());
                    for append in commit.sessions {
                        sessions.push(apply_atomic_sqlite_append(
                            &owner.root,
                            &transaction,
                            append,
                            &mut journal,
                        )?);
                    }
                    graph.validate(&program_graph::Graph {
                        root: &owner.root,
                        connection: &transaction,
                    })?;
                    let quiescence_target = commit.quiescent_descendants_of.as_ref().filter(|g| {
                        let exists_in_sql: bool = transaction
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1)",
                                [g.session_id.as_str()],
                                |row| row.get(0),
                            )
                            .unwrap_or(true);
                        exists_in_sql || !owner.blanks.contains(&g.session_id)
                    });
                    let subtree = validate_sqlite_quiescence_guard(&transaction, quiescence_target)?;
                    transaction.commit().map_err(sql_error)?;
                    journal.commit();
                    let promoted_any = owner.blanks.mark_promoted_in_memory(&promoted);
                    if let Some(subtree) = &subtree {
                        owner.mark_subtree_validated(subtree);
                    }
                    if let Ok(mut cache) = owner.validated_sessions.lock() {
                        for watermark in &sessions {
                            cache.insert(watermark.session_id.clone());
                        }
                    }
                    Ok(Ok((AtomicAgentCommitResult { sessions }, promoted_any)))
                })
                .await?;
            match attempt {
                Ok((result, promoted_any)) => {
                    if promoted_any {
                        self.inner.blanks.flush_prunes().await;
                    }
                    return Ok(result);
                }
                Err((original, missing)) => {
                    commit = original;
                    for session_id in missing {
                        self.ensure_session_validated(&session_id).await?;
                        proofs.insert(session_id);
                    }
                    assert!(
                        proofs.len() <= MAXIMUM_DURABLE_AGENT_TREE_NODES,
                        "immutable subtree proof set cannot exceed the validated tree bound"
                    );
                }
            }
        }
    }

    async fn validate_session(&self, session_id: &SessionId) -> Result<()> {
        self.ensure_session_validated(session_id).await?;
        self.ensure_not_retired(session_id).await
    }

    async fn session_activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreActivityCut>>> {
        self.activity_cuts(sessions).await
    }

    async fn session_access(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreSessionAccess>>> {
        rsi_agent_store_protocol::validate_access_selection(sessions)?;
        if self.inner.connections.get().is_none() {
            return Ok(sessions
                .iter()
                .map(|id| match self.inner.blanks.get(id) {
                    Some(header) => Ok(rsi_agent_store_protocol::StoreSessionAccess::at(&header, 0)),
                    None => Err(StoreError::NotFound(id.to_string())),
                })
                .collect());
        }
        let sessions = sessions.to_vec();
        let owner = Arc::clone(&self.inner);
        self.with_reader_named(StoreOperation::AccessBatch, move |connection| {
            let transaction = connection.transaction().map_err(sql_error)?;
            let mut statement = validation::live_headers(&transaction)?;
            let result = sessions
                .iter()
                .map(|id| match validation::read_selected_header(&mut statement, id) {
                    Ok(row) => Ok(rsi_agent_store_protocol::StoreSessionAccess::at(
                        &row.header,
                        row.durable_fact_seq,
                    )),
                    Err(StoreError::NotFound(_)) => match owner.blanks.get(id) {
                        Some(header) => {
                            Ok(rsi_agent_store_protocol::StoreSessionAccess::at(&header, 0))
                        }
                        None => Err(StoreError::NotFound(id.to_string())),
                    },
                    Err(error) => Err(error),
                })
                .collect();
            drop(statement);
            transaction.commit().map_err(sql_error)?;
            Ok(result)
        })
        .await
    }

    async fn header(&self, session_id: &SessionId) -> Result<SessionHeader> {
        let row = self.read_summary_row(session_id).await?;
        if row.is_blank() {
            return Err(StoreError::NotFound(session_id.to_string()));
        }
        Ok(row.header)
    }

    async fn session_summary(&self, session_id: &SessionId) -> Result<StoreRecentSession> {
        self.read_summary_row(session_id).await
    }

    async fn read_domain_watermarks(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::StoreDomainWatermarks> {
        let blank_wm = || rsi_agent_store_protocol::StoreDomainWatermarks {
            fact_seq: 0,
            control_seq: 0,
            domain_seq: 0,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_wm())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader_named(StoreOperation::Watermarks, move |connection| {
                super::domain::read_watermarks(connection, &session_id)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_wm())
            }
            other => other,
        }
    }

    async fn read_executable_generation(
        &self,
        session_id: &SessionId,
    ) -> Result<(
        rsi_agent_store_protocol::StoreDomainWatermarks,
        Option<rsi_agent_store_protocol::StoreGenerationSelection>,
    )> {
        self.ensure_session_validated(session_id).await?;
        let blank_gen = || {
            (
                rsi_agent_store_protocol::StoreDomainWatermarks {
                    fact_seq: 0,
                    control_seq: 0,
                    domain_seq: 0,
                },
                None,
            )
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_gen())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let id = session_id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader_named(StoreOperation::DomainStates, move |connection| {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let generation = domain::read_executable_generation(&root, &tx, &id)?;
                tx.commit().map_err(sql_error)?;
                Ok(generation)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_gen())
            }
            other => other,
        }
    }

    async fn read_domain_admission(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::StoreDomainAdmissionSnapshot> {
        self.ensure_session_validated(session_id).await?;
        let blank_admission = || {
            rsi_agent_store_protocol::StoreDomainAdmissionSnapshot::new(
                rsi_agent_store_protocol::StoreDomainWatermarks {
                    fact_seq: 0,
                    control_seq: 0,
                    domain_seq: 0,
                },
                Vec::new(),
            )
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_admission()
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader_named(StoreOperation::Watermarks, move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let page = domain::read_admission(&transaction, &session_id)?;
                transaction.commit().map_err(sql_error)?;
                Ok(page)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_admission()
            }
            other => other,
        }
    }

    async fn read_domain_states(
        &self,
        session_id: &SessionId,
        at_control_seq: Option<u64>,
        domain: Option<&str>,
    ) -> Result<rsi_agent_store_protocol::StoreDomainStatePage> {
        self.ensure_session_validated(session_id).await?;
        let blank_states = |at: Option<u64>| -> Result<rsi_agent_store_protocol::StoreDomainStatePage> {
            let selected = at.unwrap_or(0);
            if selected > 0 {
                return Err(StoreError::Invalid(
                    "domain horizon exceeds current control tail".into(),
                ));
            }
            Ok(rsi_agent_store_protocol::StoreDomainStatePage {
                durable_fact_seq: 0,
                durable_control_seq: 0,
                selected_control_seq: 0,
                domain_control_seq: 0,
                generation: None,
                states: Vec::new(),
            })
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_states(at_control_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let domain = domain.map(str::to_owned);
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader_named(StoreOperation::DomainStates, move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let states = super::domain::read_states(
                    &root,
                    &transaction,
                    &session_id,
                    at_control_seq,
                    domain.as_deref(),
                )?;
                transaction.commit().map_err(sql_error)?;
                Ok(states)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_states(at_control_seq)
            }
            other => other,
        }
    }

    async fn read_domain_request(
        &self,
        session_id: &SessionId,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<AgentControlRecord>> {
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(None)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let request_id = request_id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                reference_index::available(&transaction, &session_id)?;
                let record =
                    super::domain::read_request(&root, &transaction, &session_id, &request_id)?;
                transaction.commit().map_err(sql_error)?;
                Ok(record)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    async fn read_queue_slot(
        &self,
        session: &SessionId,
        slot: &rsi_agent_session_protocol::QueueSlotId,
    ) -> Result<Option<StoreAgentMessage>> {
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
        let slot = slot.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&transaction, &session)?;
                let pending_hit: Option<(String, u64)> = transaction
                    .query_row(
                        "SELECT json_extract(payload, '$.m'), json_extract(payload, '$.ac')
                         FROM store_records
                         WHERE substr(record_key, 1, 3) = 'pm:'
                           AND json_extract(payload, '$.s') = ?1
                           AND json_extract(payload, '$.qs') = ?2
                         ORDER BY json_extract(payload, '$.ac') DESC LIMIT 1",
                        params![session.as_str(), slot.as_str()],
                        |row| Ok((bounded_text(row, 0, 256)?, row.get::<_, i64>(1)?)),
                    )
                    .optional()
                    .map_err(sql_error)?
                    .map(|(id, seq)| Ok((id, decode_u64("slot acceptance", seq)?)))
                    .transpose()?;
                let settled_hit: Option<SettledMessageEntry> =
                    latest_settled_for_slot(&transaction, &session, &state.index, slot.as_str())?;

                let chosen_id = match (pending_hit, settled_hit.as_ref()) {
                    (Some((pid, pseq)), Some(settled)) => {
                        if pseq >= settled.accepted_control_seq {
                            Some(pid)
                        } else {
                            Some(settled.message_id.clone())
                        }
                    }
                    (Some((pid, _)), None) => Some(pid),
                    (None, Some(settled)) => Some(settled.message_id.clone()),
                    (None, None) => None,
                };

                let entry = match chosen_id {
                    Some(id) => {
                        let msg_id = MessageId::new(id)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                        append::read_message_in_state(
                            &root,
                            &transaction,
                            &session,
                            &state,
                            &[],
                            &msg_id,
                        )?
                    }
                    None => None,
                };
                transaction.commit().map_err(sql_error)?;
                Ok(entry)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    async fn read_queue_mutation(
        &self,
        session: &SessionId,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>> {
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
        let operation = operation.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
                let transaction = connection.transaction().map_err(sql_error)?;
                reference_index::available(&transaction, &session)?;
                super::queue::read(&root, &transaction, &session, &operation)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    async fn queue_mutation_count(&self, session: &SessionId) -> Result<usize> {
        self.ensure_session_validated(session).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session) {
                Ok(0)
            } else {
                Err(StoreError::NotFound(session.to_string()))
            };
        }
        let lookup_id = session.clone();
        let session = session.clone();
        let result = self
            .with_reader(move |connection| {
                let transaction = connection.transaction().map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&transaction, &session)?;
                Ok(super::queue::count(&state.index))
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(0),
            other => other,
        }
    }

    async fn read_turn_domain_usage(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<rsi_agent_store_protocol::StoreTurnDomainUsage> {
        self.ensure_session_validated(session_id).await?;
        let blank_usage = || rsi_agent_store_protocol::StoreTurnDomainUsage {
            durable_fact_seq: 0,
            durable_control_seq: 0,
            records: 0,
            bytes: 0,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_usage())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        let result = self
            .with_reader(move |connection| {
                super::domain::read_turn_usage(connection, &session_id, &turn_id)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_usage())
            }
            other => other,
        }
    }

    async fn read_facts(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactPage> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        let blank_page = |after_seq: u64| -> Result<StoreFactPage> {
            if after_seq > 0 {
                return Err(StoreError::Invalid(
                    "Fact cursor exceeds the durable tail".into(),
                ));
            }
            Ok(StoreFactPage {
                after_seq: 0,
                facts: Vec::new(),
                durable_seq: 0,
            })
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_page(after_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let owner = Arc::clone(&self.inner);
        #[cfg(any(test, feature = "test-support"))]
        let materializations = Arc::clone(&self.inner.fact_materializations);
        #[cfg(feature = "test-support")]
        let barrier = Arc::clone(&self.inner.fact_page_barrier);
        let page = match self
            .with_reader_named(StoreOperation::FactPage, move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
                #[cfg(test)]
                if let Some((entered, release)) =
                    owner.reader_snapshot_barrier.lock().unwrap().take()
                {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                let durable_seq = state.durable_seq;
                if after_seq > durable_seq {
                    return Err(StoreError::Invalid(
                        "Fact cursor exceeds the durable tail".into(),
                    ));
                }
                if state.index.fact_count()? != durable_seq {
                    return Err(StoreError::Corrupt("missing canonical Fact".into()));
                }
                let mut cache = PagedIndexCache::default();
                let mut admitted = Vec::new();
                let mut encoded_bytes = 0_usize;
                if after_seq < durable_seq {
                    visit_fact_metas_forward(
                        &transaction,
                        &session_id,
                        &state.index,
                        &mut cache,
                        after_seq + 1,
                        durable_seq.min(after_seq + limit as u64),
                        |seq, meta| {
                            let encoded_len = meta.logical_bytes();
                            if encoded_len == 0 || encoded_len > MAXIMUM_SESSION_FACT_BYTES {
                                return Err(StoreError::Corrupt(
                                    "session Fact exceeds its byte bound".into(),
                                ));
                            }
                            let projected =
                                encoded_bytes.checked_add(encoded_len).ok_or_else(|| {
                                    StoreError::Corrupt("Fact page size overflow".into())
                                })?;
                            if !admit_page_record(projected, maximum_bytes, admitted.is_empty())? {
                                return Ok(ControlFlow::Break(()));
                            }
                            encoded_bytes = projected;
                            admitted.push(seq);
                            Ok(ControlFlow::Continue(()))
                        },
                    )?;
                }
                let facts = if admitted.is_empty() {
                    Vec::new()
                } else {
                    #[cfg(any(test, feature = "test-support"))]
                    materializations.fetch_add(admitted.len() as u64, Ordering::Relaxed);
                    session_log::read_facts_admitted(
                        &owner.root,
                        &transaction,
                        &session_id,
                        &state,
                        &mut cache,
                        &admitted,
                    )?
                };
                let page = StoreFactPage {
                    after_seq,
                    facts,
                    durable_seq,
                };
                page.validate()?;
                transaction.commit().map_err(sql_error)?;
                Ok(page)
            })
            .await
        {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_page(after_seq)?
            }
            other => other?,
        };
        #[cfg(feature = "test-support")]
        let pause = barrier.lock().unwrap().take();
        #[cfg(feature = "test-support")]
        let page = if let Some((entered, release)) = pause {
            tokio::task::spawn_blocking(move || {
                let _ = entered.send(());
                let _ = release.recv();
                page
            })
            .await
            .map_err(|error| StoreError::Io(error.to_string()))?
        } else {
            page
        };
        Ok(page)
    }

    async fn read_controls(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreControlPage> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        let blank_controls = |after_seq: u64| -> Result<StoreControlPage> {
            if after_seq > 0 {
                return Err(StoreError::Invalid(
                    "control cursor exceeds the durable tail".into(),
                ));
            }
            Ok(StoreControlPage {
                after_seq: 0,
                records: Vec::new(),
                fact_cursors: Vec::new(),
                durable_fact_seq: 0,
                durable_seq: 0,
            })
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_controls(after_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let durable_seq = state.control_seq;
            let durable_fact_seq = state.durable_seq;
            if after_seq > durable_seq {
                return Err(StoreError::Invalid(
                    "control cursor exceeds the durable tail".into(),
                ));
            }
            if state.index.control_count()? != durable_seq {
                return Err(StoreError::Corrupt("missing canonical control".into()));
            }
            let mut cache = PagedIndexCache::default();
            let previous_anchor = if after_seq == 0 {
                0
            } else {
                let (meta, _) =
                    cache.locate_control(&transaction, &session_id, &state.index, after_seq)?;
                meta.fact_seq()
            };
            if previous_anchor > durable_fact_seq {
                return Err(StoreError::Corrupt(
                    "control cursor anchor exceeds Fact tail".into(),
                ));
            }
            let mut admitted = Vec::new();
            let mut encoded_bytes = 0_usize;
            if after_seq < durable_seq {
                visit_control_metas_forward(
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    after_seq + 1,
                    durable_seq.min(after_seq + limit as u64),
                    |seq, meta| {
                        let encoded_len = meta.encoded_bytes();
                        if encoded_len == 0 || encoded_len > MAXIMUM_STORE_CONTROL_PAGE_BYTES {
                            return Err(StoreError::Corrupt(
                                "Agent control exceeds its byte bound".into(),
                            ));
                        }
                        let projected =
                            encoded_bytes.checked_add(encoded_len).ok_or_else(|| {
                                StoreError::Corrupt("control page size overflow".into())
                            })?;
                        if !admit_page_record(projected, maximum_bytes, admitted.is_empty())? {
                            return Ok(ControlFlow::Break(()));
                        }
                        encoded_bytes = projected;
                        admitted.push(seq);
                        Ok(ControlFlow::Continue(()))
                    },
                )?;
            }
            let decoded = session_log::read_controls_admitted(
                &root,
                &transaction,
                &session_id,
                &state,
                &mut cache,
                &admitted,
                MAXIMUM_STORE_CONTROL_PAGE_BYTES,
            )?;
            let mut records = Vec::with_capacity(decoded.len());
            let mut fact_cursors = Vec::with_capacity(decoded.len());
            for (idx, (record, anchor)) in decoded.into_iter().enumerate() {
                if idx == 0 && anchor < previous_anchor {
                    return Err(StoreError::Corrupt("control Fact anchors descend".into()));
                }
                fact_cursors.push(anchor);
                records.push(record);
            }
            let page = StoreControlPage {
                after_seq,
                records,
                fact_cursors,
                durable_fact_seq,
                durable_seq,
            };
            page.validate()?;
            transaction.commit().map_err(sql_error)?;
            Ok(page)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_controls(after_seq)
            }
            other => other,
        }
    }

    async fn read_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreBackwardFactPage> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        let blank_backward = |exclusive_before_seq: u64| -> Result<StoreBackwardFactPage> {
            let before_seq = if exclusive_before_seq == 0 {
                1
            } else {
                exclusive_before_seq
            };
            if before_seq > 1 {
                return Err(StoreError::Invalid(
                    "backward Fact cursor exceeds one past the durable tail".into(),
                ));
            }
            Ok(StoreBackwardFactPage {
                durable_control_seq: 0,
                before_seq,
                facts: Vec::new(),
                durable_seq: 0,
                has_more: false,
            })
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_backward(exclusive_before_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let root = Arc::clone(&self.inner.root);
        #[cfg(any(test, feature = "test-support"))]
        let materializations = Arc::clone(&self.inner.fact_materializations);
        let result = self
            .with_reader_named(StoreOperation::FactPage, move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let durable_seq = state.durable_seq;
            let maximum_before = durable_seq
                .checked_add(1)
                .ok_or_else(|| StoreError::Corrupt("durable sequence is exhausted".into()))?;
            let before_seq = if exclusive_before_seq == 0 {
                maximum_before
            } else {
                exclusive_before_seq
            };
            if before_seq > maximum_before {
                return Err(StoreError::Invalid(
                    "backward Fact cursor exceeds one past the durable tail".into(),
                ));
            }
            if state.index.fact_count()? != durable_seq {
                return Err(StoreError::Corrupt("missing canonical Fact".into()));
            }
            let mut cache = PagedIndexCache::default();
            let mut admitted = Vec::new();
            let mut encoded_bytes = 0_usize;
            if before_seq > 1 {
                visit_fact_metas_backward(
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    before_seq - 1,
                    |seq, meta| {
                        let encoded_len = meta.logical_bytes();
                        if encoded_len == 0 || encoded_len > MAXIMUM_SESSION_FACT_BYTES {
                            return Err(StoreError::Corrupt(
                                "session Fact exceeds its byte bound".into(),
                            ));
                        }
                        let projected = encoded_bytes
                            .checked_add(encoded_len)
                            .ok_or_else(|| StoreError::Corrupt("Fact page size overflow".into()))?;
                        if !admit_page_record(projected, maximum_bytes, admitted.is_empty())? {
                            return Ok(ControlFlow::Break(()));
                        }
                        encoded_bytes = projected;
                        admitted.push(seq);
                        Ok(if admitted.len() == limit {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        })
                    },
                )?;
            }
            admitted.reverse();
            let facts = if admitted.is_empty() {
                Vec::new()
            } else {
                #[cfg(any(test, feature = "test-support"))]
                materializations.fetch_add(admitted.len() as u64, Ordering::Relaxed);
                session_log::read_facts_admitted(
                    &root,
                    &transaction,
                    &session_id,
                    &state,
                    &mut cache,
                    &admitted,
                )?
            };
            let has_more = facts.first().is_some_and(|fact| fact.seq() > 1);
            let page = StoreBackwardFactPage {
                durable_control_seq: state.control_seq,
                before_seq,
                facts,
                durable_seq,
                has_more,
            };
            transaction.commit().map_err(sql_error)?;
            Ok(page)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_backward(exclusive_before_seq)
            }
            other => other,
        }
    }

    async fn read_conversation_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<rsi_agent_store_protocol::StoreConversationFactWindow> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        let blank_conv = |exclusive_before_seq: u64| -> Result<rsi_agent_store_protocol::StoreConversationFactWindow> {
            let before_seq = if exclusive_before_seq == 0 {
                1
            } else {
                exclusive_before_seq
            };
            if before_seq > 1 {
                return Err(StoreError::Invalid(
                    "backward Fact cursor exceeds one past the durable tail".into(),
                ));
            }
            Ok(rsi_agent_store_protocol::StoreConversationFactWindow {
                pending: Vec::new(),
                inbox_paused: false,
                durable_control_seq: 0,
                before_seq,
                durable_seq: 0,
                has_more: false,
                first_scanned_seq: None,
                facts: Vec::new(),
            })
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_conv(exclusive_before_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let root = Arc::clone(&self.inner.root);
        #[cfg(any(test, feature = "test-support"))]
        let materializations = Arc::clone(&self.inner.fact_materializations);
        let result = self
            .with_reader_named(StoreOperation::FactPage, move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let durable_seq = state.durable_seq;
            let maximum_before = durable_seq
                .checked_add(1)
                .ok_or_else(|| StoreError::Corrupt("durable sequence is exhausted".into()))?;
            let before_seq = if exclusive_before_seq == 0 {
                maximum_before
            } else {
                exclusive_before_seq
            };
            if before_seq > maximum_before {
                return Err(StoreError::Invalid(
                    "backward Fact cursor exceeds one past the durable tail".into(),
                ));
            }
            if state.index.fact_count()? != durable_seq {
                return Err(StoreError::Corrupt("missing canonical Fact".into()));
            }
            let mut cache = PagedIndexCache::default();
            let mut admitted = Vec::new();
            let mut encoded_bytes = 0_usize;
            if before_seq > 1 {
                visit_fact_metas_backward(
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    before_seq - 1,
                    |seq, meta| {
                        let encoded_len = meta.logical_bytes();
                        if encoded_len == 0 || encoded_len > MAXIMUM_SESSION_FACT_BYTES {
                            return Err(StoreError::Corrupt(
                                "session Fact exceeds its byte bound".into(),
                            ));
                        }
                        let projected = encoded_bytes
                            .checked_add(encoded_len)
                            .ok_or_else(|| StoreError::Corrupt("Fact page size overflow".into()))?;
                        if !admit_page_record(projected, maximum_bytes, admitted.is_empty())? {
                            return Ok(ControlFlow::Break(()));
                        }
                        encoded_bytes = projected;
                        admitted.push(seq);
                        Ok(if admitted.len() == limit {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        })
                    },
                )?;
            }
            admitted.reverse();
            let first_scanned_seq = admitted.first().copied();
            let facts = if admitted.is_empty() {
                Vec::new()
            } else {
                #[cfg(any(test, feature = "test-support"))]
                materializations.fetch_add(admitted.len() as u64, Ordering::Relaxed);
                session_log::read_conversation_facts_admitted(
                    &root,
                    &transaction,
                    &session_id,
                    &state,
                    &mut cache,
                    &admitted,
                )?
            };
            let has_more = first_scanned_seq.is_some_and(|seq| seq > 1);
            let pending = if exclusive_before_seq == 0 && state.control_seq != 0 {
                read_pending_metadata(&transaction, &session_id)?
            } else {
                Vec::new()
            };
            transaction.commit().map_err(sql_error)?;
            Ok(rsi_agent_store_protocol::StoreConversationFactWindow {
                pending,
                inbox_paused: exclusive_before_seq == 0 && state.meta.p,
                durable_control_seq: state.control_seq,
                before_seq,
                durable_seq,
                has_more,
                first_scanned_seq,
                facts,
            })
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_conv(exclusive_before_seq)
            }
            other => other,
        }
    }

    async fn read_turn_facts(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreTurnFactPage> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        self.ensure_session_validated(session_id).await?;
        let blank_turn_err = |session_id: &SessionId, turn_id: &TurnId, after_seq: u64| {
            if after_seq > 0 {
                Err(StoreError::Invalid(
                    "turn Fact cursor exceeds the durable tail".into(),
                ))
            } else {
                Err(StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: turn_id.to_string(),
                })
            }
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_turn_err(session_id, turn_id, after_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let lookup_turn = turn_id.clone();
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        let root = Arc::clone(&self.inner.root);
        #[cfg(any(test, feature = "test-support"))]
        let materializations = Arc::clone(&self.inner.fact_materializations);
        let result = self
            .with_reader_named(StoreOperation::FactPage, move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let durable_seq = state.durable_seq;
            if after_seq > durable_seq {
                return Err(StoreError::Invalid(
                    "turn Fact cursor exceeds the durable tail".into(),
                ));
            }
            let Some((turn_ord, turn)) =
                find_turn_anywhere(&transaction, &session_id, &state.index, turn_id.as_str())?
            else {
                return Err(StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: turn_id.to_string(),
                });
            };
            let end = turn.terminal_seq.unwrap_or(durable_seq);
            let start = (after_seq + 1).max(turn.accepted_seq);
            let mut cache = PagedIndexCache::default();
            let mut admitted = Vec::new();
            let mut encoded_bytes = 0_usize;
            let mut has_more = false;
            if start <= end {
                visit_fact_metas_forward(
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    start,
                    end,
                    |seq, meta| {
                        if meta.turn_ord() != Some(turn_ord) {
                            return Ok(ControlFlow::Continue(()));
                        }
                        let encoded_len = meta.logical_bytes();
                        if encoded_len == 0 || encoded_len > MAXIMUM_SESSION_FACT_BYTES {
                            return Err(StoreError::Corrupt(
                                "session Fact exceeds its byte bound".into(),
                            ));
                        }
                        let projected = encoded_bytes
                            .checked_add(encoded_len)
                            .ok_or_else(|| StoreError::Corrupt("Fact page size overflow".into()))?;
                        if !admit_page_record(projected, maximum_bytes, admitted.is_empty())? {
                            has_more = true;
                            return Ok(ControlFlow::Break(()));
                        }
                        if admitted.len() == limit {
                            has_more = true;
                            return Ok(ControlFlow::Break(()));
                        }
                        encoded_bytes = projected;
                        admitted.push(seq);
                        Ok(ControlFlow::Continue(()))
                    },
                )?;
            }
            let facts = if admitted.is_empty() {
                Vec::new()
            } else {
                #[cfg(any(test, feature = "test-support"))]
                materializations.fetch_add(admitted.len() as u64, Ordering::Relaxed);
                session_log::read_facts_admitted(
                    &root,
                    &transaction,
                    &session_id,
                    &state,
                    &mut cache,
                    &admitted,
                )?
            };
            let page = StoreTurnFactPage {
                turn_id,
                after_seq,
                facts,
                durable_seq,
                has_more,
            };
            page.validate()?;
            transaction.commit().map_err(sql_error)?;
            Ok(page)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_turn_err(&lookup_id, &lookup_turn, after_seq)
            }
            other => other,
        }
    }

    async fn read_turn_boundary(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<StoreTurnBoundary> {
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Err(StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: turn_id.to_string(),
                })
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let lookup_turn = turn_id.clone();
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let Some((_, turn)) =
                find_turn_anywhere(&transaction, &session_id, &state.index, turn_id.as_str())?
            else {
                return Err(StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: turn_id.to_string(),
                });
            };
            let mut seqs = vec![turn.accepted_seq];
            if let Some(tseq) = turn.terminal_seq {
                seqs.push(tseq);
            }
            let mut cache = PagedIndexCache::default();
            let mut facts = session_log::read_facts_admitted(
                &root,
                &transaction,
                &session_id,
                &state,
                &mut cache,
                &seqs,
            )?;
            let terminal = if turn.terminal_seq.is_some() {
                facts.pop()
            } else {
                None
            };
            let accepted = facts
                .pop()
                .ok_or_else(|| StoreError::Corrupt("missing turn acceptance Fact".into()))?;
            let boundary = StoreTurnBoundary::new(turn_id, accepted, terminal, state.durable_seq)?;
            transaction.commit().map_err(sql_error)?;
            Ok(boundary)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Err(StoreError::TurnNotFound {
                    session: lookup_id.to_string(),
                    turn: lookup_turn.to_string(),
                })
            }
            other => other,
        }
    }

    async fn resolve_fork_boundary(
        &self,
        session_id: &SessionId,
        point: &rsi_agent_session_protocol::ForkPoint,
        selection: ForkTurnSelection,
    ) -> Result<StoreForkBoundary> {
        selection
            .validate()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Err(StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: point.turn_id().to_string(),
                })
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let lookup_turn = point.turn_id().clone();
        let session_id = session_id.clone();
        let point = point.clone();
        let invoking_turn_id = point.turn_id().clone();
        let historical = selection != ForkTurnSelection::None;
        if historical {
            self.ensure_not_retired(&session_id).await?;
        }
        let key = ForkBoundaryKey {
            session: session_id.clone(),
            point: point.clone(),
            selection: selection.clone(),
        };
        if historical
            && let Some(boundary) = self
                .inner
                .fork_boundaries
                .lock()
                .ok()
                .and_then(|mut cache| cache.get(&key))
        {
            return Ok(boundary);
        }
        let owner = self.inner.clone();
        let cache_key = key.clone();
        let publisher = owner.clone();
        let resolve = move |transaction: &Transaction<'_>| {
            reference_index::available(transaction, &session_id)?;
            if historical
                && let Some(boundary) = owner
                    .fork_boundaries
                    .lock()
                    .ok()
                    .and_then(|mut cache| cache.get(&key))
            {
                return Ok(boundary);
            }
            let state = session_log::load_any_session_log_state(transaction, &session_id)?;
            let Some((_, invoking)) = find_turn_anywhere(
                transaction,
                &session_id,
                &state.index,
                invoking_turn_id.as_str(),
            )?
            else {
                return Err(StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: invoking_turn_id.to_string(),
                });
            };
            let invoking_accepted_seq = match point {
                rsi_agent_session_protocol::ForkPoint::BeforeTurn { .. } => invoking.accepted_seq,
                rsi_agent_session_protocol::ForkPoint::ThroughTurn { .. } => invoking
                    .terminal_seq
                    .ok_or_else(|| {
                        StoreError::Invalid("through-Turn fork requires a completed source".into())
                    })?
                    .checked_add(1)
                    .ok_or_else(|| StoreError::Invalid("fork source sequence exhausted".into()))?,
            };
            if selection == ForkTurnSelection::None {
                return Ok(StoreForkBoundary {
                    resolved_terminal_control_seq: 0,
                    resolved_after_seq: 0,
                    resolved_terminal_seq: 0,
                    effective_turns: 0,
                });
            }
            #[cfg(test)]
            {
                owner.fork_resolutions.fetch_add(1, Ordering::Relaxed);
                let barrier = owner.fork_barrier.lock().unwrap().take();
                if let Some((entered, release)) = barrier {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
            }
            let merged = load_merged_session_index(transaction, &session_id, state.index)?;
            let mut completed: Vec<&session_log::IndexedTurn> = merged
                .turns
                .iter()
                .filter(|turn| turn.terminal_seq.is_some_and(|t| t < invoking_accepted_seq))
                .collect();
            completed.sort_unstable_by_key(|turn| turn.terminal_seq.unwrap());

            let effective_turns = match selection {
                ForkTurnSelection::None => unreachable!(),
                ForkTurnSelection::All => completed.len() as u64,
                ForkTurnSelection::Last(count) => completed
                    .len()
                    .min(usize::try_from(count).unwrap_or(usize::MAX))
                    as u64,
            };
            let (resolved_after_seq, resolved_terminal_seq, resolved_terminal_control_seq) =
                if effective_turns == 0 {
                    (0, 0, 0)
                } else {
                    let take_from = completed.len() - (effective_turns as usize);
                    let selected_turns = &completed[take_from..];
                    let first_accepted = selected_turns[0].accepted_seq;
                    let resolved_after_seq = first_accepted.checked_sub(1).ok_or_else(|| {
                        StoreError::Corrupt("first inherited acceptance is zero".into())
                    })?;
                    let last_turn = selected_turns.last().expect("nonempty fork slice");
                    let resolved_terminal_seq = last_turn.terminal_seq.expect("completed turn");
                    let control_seq = last_turn.terminal_control_seq.ok_or_else(|| {
                        StoreError::Corrupt("missing terminal control seq".into())
                    })?;

                    let interval_turns = merged
                        .turns
                        .iter()
                        .filter(|turn| {
                            turn.accepted_seq > resolved_after_seq
                                && turn.accepted_seq <= resolved_terminal_seq
                        })
                        .count() as u64;
                    let mut distinct_fact_turns = BTreeSet::new();
                    for seq in (resolved_after_seq + 1)..=resolved_terminal_seq {
                        let (meta, _) = merged.locate_fact(seq)?;
                        if let Some(ord) = meta.turn_ord() {
                            distinct_fact_turns.insert(ord);
                        }
                    }
                    if interval_turns != effective_turns
                        || distinct_fact_turns.len() as u64 != effective_turns
                    {
                        return Err(StoreError::Invalid(
                        "fork selection does not form a balanced contiguous completed-turn interval"
                            .into(),
                    ));
                    }
                    (resolved_after_seq, resolved_terminal_seq, control_seq)
                };
            Ok(StoreForkBoundary {
                resolved_terminal_control_seq,
                resolved_after_seq,
                resolved_terminal_seq,
                effective_turns,
            })
        };
        let result = if historical {
            self.with_validation_publish(resolve, move |boundary| {
                if let Ok(mut cache) = publisher.fork_boundaries.lock() {
                    cache.insert(cache_key, boundary.clone());
                }
                Ok(boundary)
            })
            .await
        } else {
            self.with_reader(move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let result = resolve(&transaction)?;
                transaction.commit().map_err(sql_error)?;
                Ok(result)
            })
            .await
        };
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Err(StoreError::TurnNotFound {
                    session: lookup_id.to_string(),
                    turn: lookup_turn.to_string(),
                })
            }
            other => other,
        }
    }

    async fn list_open_turns(
        &self,
        session_id: &SessionId,
        after_accepted_seq: u64,
        limit: usize,
    ) -> Result<StoreOpenTurnPage> {
        validate_read_limit(limit)?;
        self.ensure_session_validated(session_id).await?;
        let blank_open = |after_accepted_seq: u64| -> Result<StoreOpenTurnPage> {
            if after_accepted_seq > 0 {
                return Err(StoreError::Invalid(
                    "open-turn cursor exceeds the durable tail".into(),
                ));
            }
            Ok(StoreOpenTurnPage {
                after_accepted_seq: 0,
                turns: Vec::new(),
                durable_seq: 0,
                durable_control_seq: 0,
                has_more: false,
            })
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_open(after_accepted_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let watermarks = live_watermarks(&transaction, session_id.clone())?;
            let durable_seq = watermarks.durable_fact_seq;
            let durable_control_seq = watermarks.durable_control_seq;
            if after_accepted_seq > durable_seq {
                return Err(StoreError::Invalid(
                    "open-turn cursor exceeds the durable tail".into(),
                ));
            }
            let sqlite_limit = i64::try_from(limit + 1)
                .map_err(|_| StoreError::Invalid("open-turn limit exceeds SQLite".into()))?;
            let page = {
                let ot_after = catalog_records::ot_key(session_id.as_str(), after_accepted_seq);
                let (_, ot_upper) = catalog_records::session_prefix_bounds(
                    catalog_records::OT_PREFIX,
                    session_id.as_str(),
                );
                let mut statement = transaction
                    .prepare(
                        "SELECT payload, record_key FROM store_records
                         WHERE record_key > ?1 AND record_key < ?2
                         ORDER BY record_key LIMIT ?3",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map(
                        params![ot_after, ot_upper, sqlite_limit],
                        |row| Ok((bounded_text(row, 0, 256)?, bounded_text(row, 1, 520)?)),
                    )
                    .map_err(sql_error)?;
                let mut turns = Vec::with_capacity(limit + 1);
                for row in rows {
                    let (turn_id, key) = row.map_err(sql_error)?;
                    let (key_session, accepted_seq) = catalog_records::parse_ot_key(&key)?;
                    if key_session != session_id.as_str() {
                        return Err(StoreError::Corrupt(
                            "open-turn record key session mismatch".into(),
                        ));
                    }
                    turns.push(StoreOpenTurn {
                        turn_id: TurnId::new(turn_id)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        accepted_seq,
                    });
                }
                let has_more = turns.len() > limit;
                turns.truncate(limit);
                let page = StoreOpenTurnPage {
                    after_accepted_seq,
                    turns,
                    durable_seq,
                    durable_control_seq,
                    has_more,
                };
                page.validate()?;
                page
            };
            transaction.commit().map_err(sql_error)?;
            Ok(page)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_open(after_accepted_seq)
            }
            other => other,
        }
    }

    async fn list_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreSessionPage> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            let mut sessions = self.inner.blanks.matching_session_ids(after);
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            let page = rsi_agent_store_protocol::StoreSessionPage {
                after: after.cloned(),
                sessions,
                has_more,
            };
            page.validate()?;
            return Ok(page);
        }
        let after = after.cloned();
        let owner = Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let sqlite_limit = i64::try_from(limit + 1)
                .map_err(|_| StoreError::Invalid("session read limit exceeds SQLite".into()))?;
            let mut sessions = Vec::with_capacity(limit + 1);
            if let Some(after) = &after {
                let mut statement = connection
                    .prepare(
                        "SELECT session_id FROM sessions
                         WHERE NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id)
                           AND session_id > ?1 ORDER BY session_id LIMIT ?2",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map(params![after.as_str(), sqlite_limit], |row| {
                        bounded_text(row, 0, 256)
                    })
                    .map_err(sql_error)?;
                for row in rows {
                    let value = row.map_err(sql_error)?;
                    sessions.push(
                        SessionId::new(value)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                }
            } else {
                let mut statement = connection
                    .prepare(
                        "SELECT session_id FROM sessions
                         WHERE NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id)
                         ORDER BY session_id LIMIT ?1",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map([sqlite_limit], |row| bounded_text(row, 0, 256))
                    .map_err(sql_error)?;
                for row in rows {
                    let value = row.map_err(sql_error)?;
                    sessions.push(
                        SessionId::new(value)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                }
            }
            let sql_has_more = sessions.len() > limit;
            let blanks = owner.blanks.matching_session_ids(after.as_ref());
            if !blanks.is_empty() {
                let mut seen: BTreeSet<SessionId> = sessions.iter().cloned().collect();
                for id in blanks {
                    if seen.insert(id.clone()) {
                        sessions.push(id);
                    }
                }
                sessions.sort_unstable();
            }
            let has_more = sql_has_more || sessions.len() > limit;
            sessions.truncate(limit);
            let page = rsi_agent_store_protocol::StoreSessionPage {
                after,
                sessions,
                has_more,
            };
            page.validate()?;
            Ok(page)
        })
        .await
    }

    fn history_write_epoch(&self) -> Option<u64> {
        Some(self.inner.history_write_epoch.load(Ordering::Acquire))
    }

    async fn read_history_fact_windows(
        &self,
        requests: &[(SessionId, u64)],
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreHistoryWindow>>> {
        self.history_fact_windows(requests, limit, maximum_bytes)
            .await
    }

    async fn list_history_sources(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreHistorySourcePage> {
        static AFTER_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let projection = validation::header_projection();
            format!(
                "SELECT session_id, {projection} FROM sessions
                 WHERE NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id)
                   AND session_id > ?1
                 ORDER BY session_id LIMIT ?2"
            )
        });
        static FIRST_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let projection = validation::header_projection();
            format!(
                "SELECT session_id, {projection} FROM sessions
                 WHERE NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id)
                 ORDER BY session_id LIMIT ?1"
            )
        });
        rsi_agent_store_protocol::validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(rsi_agent_store_protocol::StoreHistorySourcePage {
                after: after.cloned(),
                last_scanned: None,
                entries: Vec::new(),
                has_more: false,
            });
        }
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sqlite_limit = i64::try_from(limit + 1)
                .map_err(|_| StoreError::Invalid("session read limit exceeds SQLite".into()))?;
            let mut statement = connection
                .prepare_cached(if after.is_some() {
                    &AFTER_SQL
                } else {
                    &FIRST_SQL
                })
                .map_err(sql_error)?;
            let mut rows = if let Some(ref cursor) = after {
                statement.query(params![cursor.as_str(), sqlite_limit])
            } else {
                statement.query([sqlite_limit])
            }
            .map_err(sql_error)?;
            let mut raw_count = 0usize;
            let mut last_scanned = None;
            let mut entries = Vec::with_capacity(limit);
            let mut has_more = false;
            while let Some(row) = rows.next().map_err(sql_error)? {
                raw_count += 1;
                if raw_count > limit {
                    has_more = true;
                    break;
                }
                let id_str = bounded_text(row, 0, 256).map_err(sql_error)?;
                let session_id = SessionId::new(id_str)
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                last_scanned = Some(session_id.clone());
                let projected = validation::read_header_projection(row, 1).map_err(sql_error)?;
                match validation::decode_header_projection(&session_id, projected) {
                    Ok(summary) if !summary.is_blank() => {
                        entries.push((
                            session_id,
                            Ok(rsi_agent_store_protocol::StoreHistorySource {
                                header: summary.header,
                                durable_fact_seq: summary.durable_fact_seq,
                            }),
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => entries.push((session_id, Err(error))),
                }
            }
            Ok(rsi_agent_store_protocol::StoreHistorySourcePage {
                after,
                last_scanned,
                entries,
                has_more,
            })
        })
        .await
    }

    async fn history_sources_by_id(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreHistorySource>>> {
        rsi_agent_store_protocol::validate_access_selection(sessions)?;
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        if self.inner.connections.get().is_none() {
            return Ok(sessions
                .iter()
                .map(|id| Err(StoreError::NotFound(id.to_string())))
                .collect());
        }
        let sessions = sessions.to_vec();
        self.with_reader_named(StoreOperation::AccessBatch, move |connection| {
            let transaction = connection.transaction().map_err(sql_error)?;
            let mut statement = validation::live_headers(&transaction)?;
            let result = sessions
                .iter()
                .map(|id| match validation::read_selected_header(&mut statement, id) {
                    Ok(row) if !row.is_blank() => Ok(rsi_agent_store_protocol::StoreHistorySource {
                        header: row.header,
                        durable_fact_seq: row.durable_fact_seq,
                    }),
                    Ok(_) => Err(StoreError::NotFound(id.to_string())),
                    Err(error) => Err(error),
                })
                .collect();
            drop(statement);
            transaction.commit().map_err(sql_error)?;
            Ok(result)
        })
        .await
    }

    async fn list_edited_domain_sessions(
        &self,
        domain: &str,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreSessionPage> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(rsi_agent_store_protocol::StoreSessionPage {
                after: after.cloned(),
                sessions: Vec::new(),
                has_more: false,
            });
        }
        let domain = domain.to_owned();
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sqlite_limit = i64::try_from(limit + 1)
                .map_err(|_| StoreError::Invalid("session read limit exceeds SQLite".into()))?;
            let lower = match &after {
                Some(after) => format!("{}{}\x02", catalog_records::DH_PREFIX, after.as_str()),
                None => catalog_records::DH_PREFIX.to_owned(),
            };
            let mut stmt = connection
                .prepare_cached(
                    "SELECT substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1)
                     FROM store_records
                     WHERE record_key >= ?1 AND record_key < 'dh;'
                       AND substr(record_key, 4 + instr(substr(record_key, 4), char(1))) = ?2
                       AND json_extract(payload, '$[0]') > 1
                       AND NOT EXISTS (
                           SELECT 1 FROM store_records t
                           WHERE t.record_key = 'st:' || substr(store_records.record_key, 4, instr(substr(store_records.record_key, 4), char(1)) - 1)
                       )
                     ORDER BY record_key LIMIT ?3",
                )
                .map_err(sql_error)?;
            let rows = stmt
                .query_map(params![lower, domain, sqlite_limit], |row| {
                    bounded_text(row, 0, 256)
                })
                .map_err(sql_error)?;
            let mut sessions = Vec::with_capacity(limit + 1);
            for row in rows {
                sessions.push(
                    SessionId::new(row.map_err(sql_error)?)
                        .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                );
            }
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            Ok(rsi_agent_store_protocol::StoreSessionPage {
                after,
                sessions,
                has_more,
            })
        })
        .await
    }

    async fn list_recent_sessions(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        after: Option<&StoreRecentSessionCursor>,
        limit: usize,
        edited_domain: Option<&str>,
    ) -> Result<StoreRecentSessionPage> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            if edited_domain.is_some() {
                return Ok(StoreRecentSessionPage {
                    after: after.cloned(),
                    sessions: Vec::new(),
                    has_more: false,
                });
            }
            let mut sessions = self.inner.blanks.matching_recent_sessions(locations, after);
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            let page = StoreRecentSessionPage {
                after: after.cloned(),
                sessions,
                has_more,
            };
            page.validate()?;
            return Ok(page);
        }
        let locations = locations.clone();
        let after = after.cloned();
        let edited_domain = edited_domain.map(str::to_owned);
        let owner = Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let (sql, parameters) = crate::activity::ordered_query(
                &locations,
                None,
                crate::activity::Ordering::Created {
                    edited_domain: edited_domain.as_deref(),
                },
                after
                    .as_ref()
                    .map(|cursor| (cursor.created_at_ms, &cursor.session_id)),
                limit + 1,
            )?;
            let sql = format!(
                "SELECT session_id, {} FROM sessions WHERE session_id IN (SELECT session_id FROM ({sql})) ORDER BY created_at_ms DESC, session_id DESC",
                crate::validation::header_projection()
            );
            let mut sessions = Vec::with_capacity(limit + 1);
            let mut sql_has_more = false;
            {
                let mut statement = transaction.prepare(&sql).map_err(sql_error)?;
                let mut rows = statement
                    .query(rusqlite::params_from_iter(parameters))
                    .map_err(sql_error)?;
                while let Some(row) = rows.next().map_err(sql_error)? {
                    if sessions.len() == limit {
                        sql_has_more = true;
                        break;
                    }
                    let session_id =
                        SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                    sessions.push(crate::validation::decode_header_projection(
                        &session_id,
                        crate::validation::read_header_projection(row, 1).map_err(sql_error)?,
                    )?);
                }
            }
            if edited_domain.is_none() {
                let blanks = owner
                    .blanks
                    .matching_recent_sessions(&locations, after.as_ref());
                if !blanks.is_empty() {
                    let mut seen: BTreeSet<SessionId> = sessions
                        .iter()
                        .map(|row| row.header.session_id().clone())
                        .collect();
                    for blank in blanks {
                        if seen.insert(blank.header.session_id().clone()) {
                            sessions.push(blank);
                        }
                    }
                    sessions.sort_unstable_by(|left, right| {
                        right
                            .header
                            .created_at_ms()
                            .cmp(&left.header.created_at_ms())
                            .then_with(|| right.header.session_id().cmp(left.header.session_id()))
                    });
                }
            }
            let has_more = sql_has_more || sessions.len() > limit;
            sessions.truncate(limit);
            let page = StoreRecentSessionPage {
                after,
                sessions,
                has_more,
            };
            page.validate()?;
            transaction.commit().map_err(sql_error)?;
            Ok(page)
        })
        .await
    }

    async fn list_open_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreSessionPage> {
        rsi_agent_store_protocol::validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(rsi_agent_store_protocol::StoreSessionPage {
                after: after.cloned(),
                sessions: Vec::new(),
                has_more: false,
            });
        }
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sqlite_limit = i64::try_from(limit + 1)
                .map_err(|_| StoreError::Invalid("session read limit exceeds SQLite".into()))?;
            let mut sessions = Vec::with_capacity(limit + 1);
            if let Some(after) = &after {
                let mut statement = connection
                    .prepare(
                        "SELECT DISTINCT substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1)
                         FROM store_records
                         WHERE substr(record_key, 1, 3) = 'ot:'
                           AND substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1) > ?1
                         ORDER BY substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1)
                         LIMIT ?2",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map(params![after.as_str(), sqlite_limit], |row| {
                        bounded_text(row, 0, 256)
                    })
                    .map_err(sql_error)?;
                for row in rows {
                    sessions.push(
                        SessionId::new(row.map_err(sql_error)?)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                }
            } else {
                let mut statement = connection
                    .prepare(
                        "SELECT DISTINCT substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1)
                         FROM store_records
                         WHERE substr(record_key, 1, 3) = 'ot:'
                         ORDER BY substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1)
                         LIMIT ?1",
                    )
                    .map_err(sql_error)?;
                let rows = statement
                    .query_map([sqlite_limit], |row| bounded_text(row, 0, 256))
                    .map_err(sql_error)?;
                for row in rows {
                    sessions.push(
                        SessionId::new(row.map_err(sql_error)?)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                }
            }
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            let page = rsi_agent_store_protocol::StoreSessionPage {
                after,
                sessions,
                has_more,
            };
            page.validate()?;
            Ok(page)
        })
        .await
    }

    async fn list_ready_messages(
        &self,
        root_session_id: &SessionId,
        after: Option<&StoreReadyMessageCursor>,
        limit: usize,
    ) -> Result<StoreReadyMessagePage> {
        validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(StoreReadyMessagePage {
                messages: Vec::new(),
                has_more: false,
            });
        }
        let root_session_id = root_session_id.clone();
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sql = if after.is_some() {
                LIST_READY_MESSAGES_AFTER_SQL
            } else {
                LIST_READY_MESSAGES_FIRST_SQL
            };
            let mut statement = connection.prepare(sql).map_err(sql_error)?;
            let fetch_limit = limit
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("ready read limit overflowed".into()))?;
            let (after_timestamp, after_session, after_seq) =
                after.as_ref().map_or((None, None, None), |cursor| {
                    (
                        Some(sqlite_u64("ready timestamp", cursor.timestamp_ms)),
                        Some(cursor.session_id.as_str()),
                        Some(sqlite_u64("ready control sequence", cursor.control_seq)),
                    )
                });
            let mut rows = statement
                .query(params![
                    root_session_id.as_str(),
                    after_timestamp.transpose()?,
                    after_session,
                    after_seq.transpose()?,
                    i64::try_from(fetch_limit).map_err(|_| StoreError::Invalid(
                        "ready read limit exceeds SQLite".into()
                    ))?,
                ])
                .map_err(sql_error)?;
            let mut messages = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                let source = crate::text::borrowed_text(row, 4, 12).map_err(sql_error)?;
                messages.push(StoreReadyMessage {
                    session_id: SessionId::new(bounded_text(row, 0, 256).map_err(sql_error)?)
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                    message_id: MessageId::new(bounded_text(row, 1, 256).map_err(sql_error)?)
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?,
                    control_seq: decode_u64(
                        "ready control sequence",
                        row.get(2).map_err(sql_error)?,
                    )?,
                    timestamp_ms: decode_u64("ready timestamp", row.get(3).map_err(sql_error)?)?,
                    source_kind: crate::append::decode_message_source(source.as_bytes())?,
                    target: MessageTarget::NextTurn,
                });
            }
            let has_more = messages.len() > limit;
            messages.truncate(limit);
            Ok(StoreReadyMessagePage { messages, has_more })
        })
        .await
    }

    async fn read_inbox_control_state(
        &self,
        session_id: &SessionId,
        include_pending: bool,
    ) -> Result<rsi_agent_store_protocol::StoreInboxControlState> {
        self.ensure_session_validated(session_id).await?;
        let blank_inbox = || rsi_agent_store_protocol::StoreInboxControlState {
            durable_fact_seq: 0,
            durable_control_seq: 0,
            inbox_paused: false,
            has_open_turn: false,
            has_active_activation: false,
            has_waking_message: false,
            pending_message_ids: Vec::new(),
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_inbox())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let id = session_id.clone();
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let (meta_raw, has_open_turn, has_active_activation, has_ready_message) = transaction
                .query_row(
                    "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END,
                       EXISTS(SELECT 1 FROM store_records WHERE record_key >= 'ot:' || ?1 || char(1) AND record_key < 'ot:' || ?1 || char(2)),
                       EXISTS(SELECT 1 FROM store_records WHERE record_key = 'aa:' || ?1),
                       EXISTS(SELECT 1 FROM store_records WHERE substr(record_key, 1, 3) = 'pm:' AND json_extract(payload, '$.rc') IS NOT NULL AND json_extract(payload, '$.s') = ?1)
                     FROM sessions
                     WHERE session_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                    params![
                        id.as_str(),
                        i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                            .expect("bounded session meta")
                    ],
                    |row| {
                        Ok((
                            optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES)?,
                            row.get::<_, bool>(1)?,
                            row.get::<_, bool>(2)?,
                            row.get::<_, bool>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
            let meta = catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?;
            let inbox_paused = meta.p;
            let has_waking_message = !inbox_paused && has_ready_message;
            let mut pending_message_ids = Vec::new();
            if include_pending {
                let mut statement = transaction
                    .prepare_cached(
                        "SELECT json_extract(payload, '$.m') FROM store_records
                         WHERE substr(record_key, 1, 3) = 'pm:'
                           AND json_extract(payload, '$.s') = ?1
                         ORDER BY json_extract(payload, '$.ac') LIMIT ?2",
                    )
                    .map_err(sql_error)?;
                let mut rows = statement
                    .query(params![
                        id.as_str(),
                        i64::try_from(
                            rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES + 1
                        )
                        .expect("mailbox bound fits SQLite INTEGER")
                    ])
                    .map_err(sql_error)?;
                while let Some(row) = rows.next().map_err(sql_error)? {
                    if pending_message_ids.len()
                        == rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES
                    {
                        return Err(StoreError::Corrupt("pending inbox exceeds its bound".into()));
                    }
                    pending_message_ids.push(
                        MessageId::new(
                            bounded_text(
                                row,
                                0,
                                rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES,
                            )
                            .map_err(sql_error)?,
                        )
                        .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                }
            }
            let state = rsi_agent_store_protocol::StoreInboxControlState {
                durable_fact_seq: meta.fs,
                durable_control_seq: meta.cs,
                inbox_paused,
                has_open_turn,
                has_active_activation,
                has_waking_message,
                pending_message_ids,
            };
            transaction.commit().map_err(sql_error)?;
            Ok(state)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_inbox())
            }
            other => other,
        }
    }

    async fn inspect_session(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::StoreSessionInspection> {
        use rsi_agent_store_protocol::StoreSessionInspection;
        let blank_inspection = |header: SessionHeader| {
            let id = header.session_id().clone();
            StoreSessionInspection {
                header,
                durable_fact_seq: 0,
                durable_control_seq: 0,
                pending: Vec::new(),
                active_turn_id: None,
                activation_phase: None,
                tree: StoreAgentSubtreeSnapshot {
                    session: StoreAgentSessionStatus {
                        session_id: id,
                        durable_control_seq: 0,
                        last_settled_control_seq: 0,
                        inbox_paused: false,
                        has_open_turn: false,
                        has_active_activation: false,
                        has_waking_message: false,
                        has_active_program: false,
                    },
                    descendants: Vec::new(),
                },
            }
        };
        if self.inner.connections.get().is_none() {
            return self
                .inner
                .blanks
                .get(session_id)
                .map(blank_inspection)
                .ok_or_else(|| StoreError::NotFound(session_id.to_string()));
        }
        let lookup_id = session_id.clone();
        let root = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_subtree_reader(
            &root,
            move |transaction, tree| {
                let (header, _) = read_session_header_row(transaction, &session_id)?;
                let watermarks = live_watermarks(transaction, session_id.clone())?;
                let pending = read_pending_metadata(transaction, &session_id)?;
                let (ot_lo, ot_hi) = catalog_records::session_prefix_bounds(
                    catalog_records::OT_PREFIX,
                    session_id.as_str(),
                );
                let active_turn_id = transaction
                    .query_row(
                        "SELECT payload FROM store_records
                         WHERE record_key >= ?1 AND record_key < ?2
                         ORDER BY record_key LIMIT 1",
                        params![ot_lo, ot_hi],
                        |row| bounded_text(row, 0, 256),
                    )
                    .optional()
                    .map_err(sql_error)?
                    .map(TurnId::new)
                    .transpose()
                    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                let active_raw = transaction
                    .query_row(
                        "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
                         FROM store_records WHERE record_key = ?1",
                        params![
                            catalog_records::aa_key(session_id.as_str()),
                            i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
                                .expect("bounded activation payload")
                        ],
                        |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
                    )
                    .optional()
                    .map_err(sql_error)?;
                let activation_phase = active_raw
                    .map(|raw| {
                        let rec = catalog_records::ActiveActivationRecord::decode(raw.as_deref())?;
                        match rec.ph.as_str() {
                            "running" => Ok(StoreActivationPhase::Running),
                            "parked" => Ok(StoreActivationPhase::Parked),
                            "waiting" => Ok(StoreActivationPhase::WaitingForDescendants),
                            _ => Err(StoreError::Corrupt(
                                "invalid inspected activation phase".into(),
                            )),
                        }
                    })
                    .transpose()?;
                let inspection = StoreSessionInspection {
                    header,
                    durable_fact_seq: watermarks.durable_fact_seq,
                    durable_control_seq: watermarks.durable_control_seq,
                    pending,
                    active_turn_id,
                    activation_phase,
                    tree,
                };
                inspection.validate()?;
                Ok(inspection)
            },
            |inspection| &inspection.tree,
        )
        .await;
        match result {
            Err(StoreError::NotFound(_)) => self
                .inner
                .blanks
                .get(&lookup_id)
                .map(blank_inspection)
                .ok_or_else(|| StoreError::NotFound(lookup_id.to_string())),
            other => other,
        }
    }

    async fn agent_message_exists(&self, session: &SessionId, message: &MessageId) -> Result<bool> {
        self.ensure_session_validated(session).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session) {
                Ok(false)
            } else {
                Err(StoreError::NotFound(session.to_string()))
            };
        }
        let lookup_id = session.clone();
        let session = session.clone();
        let message = message.clone();
        let result = self
            .with_reader(move |connection| {
                let state = session_log::load_live_session_log_state(connection, &session)?;
                append::message_exists_in_state(connection, &session, &state.index, &message)
            })
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(false),
            other => other,
        }
    }

    async fn read_mailbox_selection(
        &self,
        session_id: &SessionId,
        selection: rsi_agent_store_protocol::MailboxSelection,
    ) -> Result<rsi_agent_store_protocol::StoreMailboxSelection> {
        use rsi_agent_store_protocol::{
            MailboxSelection, StoreMailboxSelection, StoreSelectedMessage,
        };
        self.ensure_session_validated(session_id).await?;
        let blank_selection = || StoreMailboxSelection {
            inbox_paused: false,
            has_ordinary_pending_turn: false,
            selected: None,
            pending: Vec::new(),
            durable_fact_seq: 0,
            durable_control_seq: 0,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_selection())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
            let transaction = connection.transaction().map_err(sql_error)?;
            let (meta_raw, has_ordinary_pending_turn) = transaction
                .query_row(
                    "SELECT CASE WHEN octet_length(meta_json) <= ?3 THEN meta_json END,
                        CASE WHEN ?2 THEN EXISTS (
                            SELECT 1 FROM store_records m
                            WHERE substr(m.record_key, 1, 3) = 'pm:'
                              AND json_extract(m.payload, '$.s') = s.session_id
                              AND json_extract(m.payload, '$.rc') IS NOT NULL
                              AND json_extract(m.payload, '$.src') != 'continuation'
                        ) ELSE 0 END
                     FROM sessions s
                     WHERE s.session_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || s.session_id)",
                    params![
                        session_id.as_str(),
                        matches!(selection, MailboxSelection::Wake(_) | MailboxSelection::Step),
                        i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                            .expect("bounded session meta"),
                    ],
                    |row| {
                        Ok((
                            optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES)?,
                            row.get::<_, bool>(1)?,
                        ))
                    },
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
            let meta = catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?;
            let inbox_paused = meta.p;
            let state = session_log::load_any_session_log_state(&transaction, &session_id)?;
            let selected = selection
                .message()
                .map(|id| {
                    append::read_message_in_state(&root, &transaction, &session_id, &state, &[], id)
                })
                .transpose()?
                .flatten();
            let mut pending = Vec::new();
            if !matches!(selection, MailboxSelection::Exact(_)) {
                let command_key = match (
                    &selection,
                    selected.as_ref().map(|entry| &entry.message.source),
                ) {
                    (MailboxSelection::Wake(_), Some(AgentMessageSource::Command { source })) => {
                        Some(format!(
                            "{}:{}",
                            source.request_id.as_str(),
                            source.invocation_sha256
                        ))
                    }
                    _ => None,
                };
                let siblings_filter = if command_key.is_some() {
                    " OR (json_extract(m.payload, '$.src') = 'command' AND json_extract(m.payload, '$.cmd') = ?4)"
                } else {
                    ""
                };
                let mut statement = transaction
                    .prepare(&format!(
                        "SELECT json_extract(m.payload, '$.m'),
                                json_extract(m.payload, '$.rc') IS NOT NULL,
                                json_extract(m.payload, '$.ac'),
                                json_extract(m.payload, '$.src')
                         FROM store_records AS m
                         WHERE substr(m.record_key, 1, 3) = 'pm:'
                           AND json_extract(m.payload, '$.s') = ?1
                           AND (?2 OR json_extract(m.payload, '$.rc') IS NULL OR json_extract(m.payload, '$.m') = ?3 {siblings_filter})
                         ORDER BY json_extract(m.payload, '$.ac') LIMIT ?5"
                    ))
                    .map_err(sql_error)?;
                let waking = match &selection {
                    MailboxSelection::Wake(id) => Some(id.as_str()),
                    _ => None,
                };
                let mut rows = if command_key.is_some() {
                    statement.query(params![
                        session_id.as_str(),
                        matches!(selection, MailboxSelection::Submit(_)),
                        waking,
                        command_key,
                        i64::try_from(
                            rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES + 1
                        )
                        .expect("bounded mailbox"),
                    ])
                } else {
                    statement.query(params![
                        session_id.as_str(),
                        matches!(selection, MailboxSelection::Submit(_)),
                        waking,
                        rusqlite::types::Null,
                        i64::try_from(
                            rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES + 1
                        )
                        .expect("bounded mailbox"),
                    ])
                }
                .map_err(sql_error)?;
                while let Some(row) = rows.next().map_err(sql_error)? {
                    let id = bounded_text(row, 0, 256).map_err(sql_error)?;
                    let ready = row.get(1).map_err(sql_error)?;
                    let source = crate::text::borrowed_text(row, 3, 16).map_err(sql_error)?;
                    pending.push(StoreSelectedMessage {
                        message_id: MessageId::new(id)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        target: super::append::mailbox_target(ready),
                        accepted_control_seq: decode_u64(
                            "message acceptance",
                            row.get(2).map_err(sql_error)?,
                        )?,
                        source_kind: crate::append::decode_message_source(source.as_bytes())?,
                    });
                }
            }
            let result = StoreMailboxSelection {
                inbox_paused,
                has_ordinary_pending_turn,
                selected,
                pending,
                durable_fact_seq: meta.fs,
                durable_control_seq: meta.cs,
            };
            result.validate()?;
            transaction.commit().map_err(sql_error)?;
            Ok(result)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_selection())
            }
            other => other,
        }
    }

    async fn read_agent_mailbox(
        &self,
        session_id: &SessionId,
        query: MailboxRead,
    ) -> Result<StoreAgentMailbox> {
        self.ensure_session_validated(session_id).await?;
        let blank_mailbox = || StoreAgentMailbox {
            inbox_paused: false,
            selected: None,
            pending: Vec::new(),
            pending_count: 0,
            durable_control_seq: 0,
            durable_fact_seq: 0,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_mailbox())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let root = Arc::clone(&self.inner.root);
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let meta_raw = transaction
                .query_row(
                    "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END FROM sessions
                     WHERE session_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                    params![
                        session_id.as_str(),
                        i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                            .expect("bounded session meta")
                    ],
                    |row| optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES),
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
            let inbox_paused = catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?.p;
            let state = session_log::load_any_session_log_state(&transaction, &session_id)?;
            let durable_fact_seq = state.durable_seq;
            let durable_control_seq = state.control_seq;
            let selected = match &query {
                MailboxRead::WithMessage(id) => {
                    append::read_message_in_state(&root, &transaction, &session_id, &state, &[], id)?
                }
                MailboxRead::All => None,
            };
            let pending_rows: Vec<append::PendingRowData> = {
                let mut stmt = transaction
                    .prepare(&format!(
                        "SELECT {} FROM store_records
                         WHERE substr(record_key, 1, 3) = 'pm:'
                           AND json_extract(payload, '$.s') = ?1
                         ORDER BY json_extract(payload, '$.ac')",
                        append::PENDING_MESSAGE_PAYLOAD_EXPR
                    ))
                    .map_err(sql_error)?;
                let mut rows = stmt.query([session_id.as_str()]).map_err(sql_error)?;
                let mut collected = Vec::new();
                while let Some(row) = rows.next().map_err(sql_error)? {
                    collected.push(append::read_pending_row_from_sql(row)?);
                }
                collected
            };
            let pending_count = pending_rows.len();
            let mut pending = Vec::new();
            let mut encoded_bytes = 0_usize;
            for row in &pending_rows {
                let entry = append::decode_pending_message_from_row(
                    &root,
                    &transaction,
                    &session_id,
                    &state,
                    &[],
                    row,
                )?;
                let projected = encoded_bytes
                    .checked_add(entry.encoded_message_bytes)
                    .ok_or_else(|| StoreError::Corrupt("mailbox byte count overflowed".into()))?;
                if projected > MAXIMUM_STORE_MAILBOX_PAGE_BYTES {
                    break;
                }
                encoded_bytes = projected;
                pending.push(entry);
            }
            let mailbox = StoreAgentMailbox {
                inbox_paused,
                selected,
                pending,
                pending_count,
                durable_control_seq,
                durable_fact_seq,
            };
            mailbox.validate()?;
            transaction.commit().map_err(sql_error)?;
            Ok(mailbox)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_mailbox())
            }
            other => other,
        }
    }

    async fn read_agent_mailbox_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<StoreAgentMailboxSummary> {
        self.ensure_session_validated(session_id).await?;
        let blank_summary = || StoreAgentMailboxSummary {
            inbox_paused: false,
            injected_commands: 0,
            first_pending_step_source: None,
            pending_count: 0,
            pending_promotable_message_ids: Vec::new(),
            pending_continuation_ids: Vec::new(),
            durable_control_seq: 0,
            durable_fact_seq: 0,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_summary())
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let meta_raw = transaction
                .query_row(
                    "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END
                     FROM sessions
                     WHERE session_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                    params![
                        session_id.as_str(),
                        i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                            .expect("bounded session meta")
                    ],
                    |row| optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES),
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
            let meta = catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?;
            let mut statement = transaction
                .prepare(&format!(
                    "SELECT {} FROM store_records
                     WHERE substr(record_key, 1, 3) = 'pm:'
                       AND json_extract(payload, '$.s') = ?1
                     ORDER BY json_extract(payload, '$.ac') LIMIT ?2",
                    append::PENDING_MESSAGE_PAYLOAD_EXPR
                ))
                .map_err(sql_error)?;
            let rows = statement
                .query_map(
                    params![
                        session_id.as_str(),
                        i64::try_from(
                            rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES + 1
                        )
                        .expect("pending-message overflow probe fits SQLite INTEGER"),
                    ],
                    |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
                )
                .map_err(sql_error)?;
            let mut pending_count = 0_usize;
            let mut injected_commands = 0_usize;
            let mut first_pending_step_source = None;
            let mut pending_promotable_message_ids = Vec::new();
            let mut pending_continuation_ids = Vec::new();
            for row in rows {
                let raw = row.map_err(sql_error)?;
                let rec = catalog_records::PendingMessageRecord::decode(raw.as_deref())?;
                pending_count += 1;
                if rec.rc.is_none() {
                    if first_pending_step_source.is_none() {
                        first_pending_step_source =
                            Some(crate::append::decode_message_source(rec.src.as_bytes())?);
                    }
                    if rec.src == "command" && rec.d == "next_step" {
                        injected_commands += 1;
                    }
                }
                if rec.src == "continuation" {
                    pending_continuation_ids.push(
                        MessageId::new(rec.m)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                } else if rec.rc.is_none()
                    && (matches!(rec.src.as_str(), "completion" | "program")
                        || (rec.d == "steer" && rec.bt.is_some()))
                {
                    pending_promotable_message_ids.push(
                        MessageId::new(rec.m)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                    );
                }
            }
            let summary = StoreAgentMailboxSummary {
                inbox_paused: meta.p,
                injected_commands,
                first_pending_step_source,
                pending_count,
                pending_promotable_message_ids,
                pending_continuation_ids,
                durable_control_seq: meta.cs,
                durable_fact_seq: meta.fs,
            };
            summary.validate()?;
            drop(statement);
            transaction.commit().map_err(sql_error)?;
            Ok(summary)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_summary())
            }
            other => other,
        }
    }

    async fn list_agent_children(
        &self,
        parent_session_id: &SessionId,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreAgentChildPage> {
        validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(StoreAgentChildPage {
                after: after.cloned(),
                children: Vec::new(),
                has_more: false,
            });
        }
        let parent_session_id = parent_session_id.clone();
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sql = if after.is_some() {
                LIST_AGENT_CHILDREN_AFTER_SQL
            } else {
                LIST_AGENT_CHILDREN_FIRST_SQL
            };
            let mut statement = connection.prepare(sql).map_err(sql_error)?;
            let rows = statement
                .query_map(
                    params![
                        parent_session_id.as_str(),
                        after.as_ref().map(SessionId::as_str),
                        i64::try_from(limit + 1).map_err(|_| {
                            StoreError::Invalid("Agent-child read limit exceeds SQLite".into())
                        })?,
                    ],
                    |row| {
                        Ok((
                            bounded_text(row, 0, 256)?,
                            bounded_text(
                                row,
                                1,
                                rsi_agent_session_protocol::AgentPath::MAXIMUM_JSON_BYTES,
                            )?,
                            bounded_text(row, 2, 256)?,
                        ))
                    },
                )
                .map_err(sql_error)?;
            let mut children = rows
                .map(|row| {
                    let (session_id, path, task_name) = row.map_err(sql_error)?;
                    Ok(StoreAgentChild {
                        session_id: SessionId::new(session_id)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        path: decode_json("Agent path", &path)?,
                        task_name,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let has_more = children.len() > limit;
            children.truncate(limit);
            let page = StoreAgentChildPage {
                after,
                children,
                has_more,
            };
            page.validate()?;
            Ok(page)
        })
        .await
    }

    async fn read_agent_subtree_snapshot(
        &self,
        parent_session_id: &SessionId,
    ) -> Result<StoreAgentSubtreeSnapshot> {
        let blank_tree = |id: &SessionId| StoreAgentSubtreeSnapshot {
            session: StoreAgentSessionStatus {
                session_id: id.clone(),
                durable_control_seq: 0,
                last_settled_control_seq: 0,
                inbox_paused: false,
                has_open_turn: false,
                has_active_activation: false,
                has_waking_message: false,
                has_active_program: false,
            },
            descendants: Vec::new(),
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(parent_session_id) {
                Ok(blank_tree(parent_session_id))
            } else {
                Err(StoreError::NotFound(parent_session_id.to_string()))
            };
        }
        let result = self
            .with_subtree_reader(parent_session_id, |_, snapshot| Ok(snapshot), |tree| tree)
            .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(parent_session_id) => {
                Ok(blank_tree(parent_session_id))
            }
            other => other,
        }
    }

    async fn active_activation(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<StoreActiveActivation>> {
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(None)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let result = self
            .with_reader(move |connection| {
            let transaction = connection.transaction().map_err(sql_error)?;
            reference_index::available(&transaction, &session_id)?;
            transaction
                .query_row(
                    "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
                     FROM store_records WHERE record_key = ?1",
                    params![
                        catalog_records::aa_key(session_id.as_str()),
                        i64::try_from(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES)
                            .expect("bounded active activation payload")
                    ],
                    |row| optional_text(row, 0, catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
                )
                .optional()
                .map_err(sql_error)?
                .map(|raw| {
                    let rec = catalog_records::ActiveActivationRecord::decode(raw.as_deref())?;
                    Ok(StoreActiveActivation {
                        activation_id: rsi_agent_session_protocol::ActivationId::new(rec.a)
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        parent_session_id: rec
                            .p
                            .map(SessionId::new)
                            .transpose()
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        turn_id: rec
                            .t
                            .map(TurnId::new)
                            .transpose()
                            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
                        phase: match rec.ph.as_str() {
                            "running" => StoreActivationPhase::Running,
                            "parked" => StoreActivationPhase::Parked,
                            "waiting" => StoreActivationPhase::WaitingForDescendants,
                            _ => {
                                return Err(StoreError::Corrupt(
                                    "active activation phase is invalid".into(),
                                ));
                            }
                        },
                        completion_to_program: rec.prog,
                        completion_reserved_bytes: rec.rb,
                    })
                })
                .transpose()
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    async fn completion_reservation_count(&self, parent_session_id: &SessionId) -> Result<usize> {
        if self.inner.connections.get().is_none() {
            return Ok(0);
        }
        let parent_session_id = parent_session_id.clone();
        self.with_reader(move |connection| {
            let (ap_lo, ap_hi) = catalog_records::session_prefix_bounds(
                catalog_records::AP_PREFIX,
                parent_session_id.as_str(),
            );
            let count = connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM store_records WHERE substr(record_key, 1, 3) = 'aa:' AND json_extract(payload, '$.p') = ?1 AND json_extract(payload, '$.rb') IS NOT NULL)
                          + (SELECT COUNT(*) FROM store_records WHERE record_key >= ?2 AND record_key < ?3)",
                    params![parent_session_id.as_str(), ap_lo, ap_hi],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(sql_error)?;
            usize::try_from(count).map_err(|_| {
                StoreError::Corrupt("completion reservation count exceeds usize".into())
            })
        })
        .await
    }

    async fn list_waiting_activations(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreWaitingActivationPage> {
        validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(StoreWaitingActivationPage {
                after: after.cloned(),
                sessions: Vec::new(),
                has_more: false,
            });
        }
        let after = after.cloned();
        self.with_reader(move |connection| {
            let sql = if after.is_some() {
                LIST_WAITING_ACTIVATIONS_AFTER_SQL
            } else {
                LIST_WAITING_ACTIVATIONS_FIRST_SQL
            };
            let mut statement = connection.prepare(sql).map_err(sql_error)?;
            let rows = statement
                .query_map(
                    params![
                        after.as_ref().map(SessionId::as_str),
                        i64::try_from(limit + 1).map_err(|_| {
                            StoreError::Invalid("waiting-activation limit exceeds SQLite".into())
                        })?,
                    ],
                    |row| bounded_text(row, 0, 256),
                )
                .map_err(sql_error)?;
            let mut sessions = rows
                .map(|row| {
                    SessionId::new(row.map_err(sql_error)?)
                        .map_err(|error| StoreError::Corrupt(error.to_string()))
                })
                .collect::<Result<Vec<_>>>()?;
            let has_more = sessions.len() > limit;
            sessions.truncate(limit);
            let page = StoreWaitingActivationPage {
                after,
                sessions,
                has_more,
            };
            page.validate()?;
            Ok(page)
        })
        .await
    }

    async fn list_ready_roots(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreReadyRootPage> {
        validate_session_read_limit(limit)?;
        if self.inner.connections.get().is_none() {
            return Ok(StoreReadyRootPage {
                after: after.cloned(),
                roots: Vec::new(),
                has_more: false,
            });
        }
        let after = after.cloned();
        self.with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let mut roots = Vec::with_capacity(limit + 1);
            {
                let mut first = transaction
                    .prepare_cached(LIST_READY_ROOTS_FIRST_SQL)
                    .map_err(sql_error)?;
                let mut next = transaction
                    .prepare_cached(LIST_READY_ROOTS_AFTER_SQL)
                    .map_err(sql_error)?;
                let mut cursor = after.clone();
                for _ in 0..=limit {
                    let statement = if cursor.is_some() {
                        &mut next
                    } else {
                        &mut first
                    };
                    let root = statement
                        .query_row(
                            params![cursor.as_ref().map(SessionId::as_str), 1_i64],
                            |row| bounded_text(row, 0, 256),
                        )
                        .optional()
                        .map_err(sql_error)?;
                    let Some(root) = root else {
                        break;
                    };
                    let root = SessionId::new(root)
                        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
                    cursor = Some(root.clone());
                    roots.push(root);
                }
            }
            transaction.commit().map_err(sql_error)?;
            let has_more = roots.len() > limit;
            roots.truncate(limit);
            let page = StoreReadyRootPage {
                after,
                roots,
                has_more,
            };
            page.validate()?;
            Ok(page)
        })
        .await
    }

    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> Result<Option<StoredContextCheckpoint>> {
        self.ensure_session_validated(session_id).await?;
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(None)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let owner = Arc::clone(&self.inner);
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let (meta_raw, header_json) = transaction
                .prepare_cached(
                    "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END,
                            CASE WHEN json_extract(meta_json, '$.ck') IS NOT NULL AND octet_length(header_json) <= ?3
                                 THEN header_json END
                     FROM sessions
                     WHERE session_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                )
                .map_err(sql_error)?
                .query_row(
                    params![
                        session_id.as_str(),
                        i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                            .expect("bounded session meta"),
                        i64::try_from(MAXIMUM_SESSION_HEADER_BYTES)
                            .expect("session header bound fits SQLite INTEGER"),
                    ],
                    |row| {
                        Ok((
                            optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES)?,
                            optional_text(row, 1, MAXIMUM_SESSION_HEADER_BYTES)?,
                        ))
                    },
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
            #[cfg(test)]
            if let Some((entered, release)) = owner.reader_snapshot_barrier.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = release.recv();
            }
            let meta = catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?;
            let checkpoint = if let Some(ck) = meta.ck {
                let encoded_len = u32::try_from(ck.enc).map_err(|_| {
                    StoreError::Corrupt("checkpoint lengths are outside their durable bounds".into())
                })?;
                let uncompressed_len = ck
                    .raw
                    .map(|raw| {
                        u32::try_from(raw).map_err(|_| {
                            StoreError::Corrupt(
                                "checkpoint lengths are outside their durable bounds".into(),
                            )
                        })
                    })
                    .transpose()?;
                let length = uncompressed_len.unwrap_or(encoded_len) as usize;
                if uncompressed_len.is_some_and(|raw| raw <= encoded_len)
                    || length > MAXIMUM_CONTEXT_CHECKPOINT_BYTES
                {
                    return Err(StoreError::Corrupt(
                        "checkpoint lengths are outside their durable bounds".into(),
                    ));
                }
                let reservation = reservation
                    .reserve(length)
                    .map_err(StoreError::read_admission)?;
                let bytes = session_log::read_checkpoint_file(
                    &owner.root,
                    &session_id,
                    ck.generation,
                    encoded_len as usize,
                    uncompressed_len.map(|n| n as usize),
                    reservation,
                )?;
                Some(decode_context_checkpoint(
                    cas::ContextCheckpointProjection {
                        header_fingerprint: ck.fp,
                        through_seq: sqlite_u64("checkpoint sequence", ck.seq)?,
                        header_json,
                        durable_seq: sqlite_u64("durable sequence", meta.fs)?,
                    },
                    bytes,
                )?)
            } else {
                None
            };
            transaction.commit().map_err(sql_error)?;
            Ok(checkpoint)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => Ok(None),
            other => other,
        }
    }

    async fn write_context_checkpoint(&self, write: WriteContextCheckpoint) -> Result<()> {
        write.validate()?;
        self.ensure_session_validated(&write.session_id).await?;
        if self.inner.connections.get().is_none() && self.inner.blanks.contains(&write.session_id) {
            return Err(StoreError::Conflict {
                expected: write.expected_durable_seq,
                actual: 0,
            });
        }
        let owner = Arc::clone(&self.inner);
        let (pending_reclaim, promoted_any) = self
            .with_writer(move |connection| {
                let mut sync = filesystem::SynchronousFullGuard::enter(connection)?;
                let transaction = sync
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sql_error)?;
                let promoted = owner.promote_blanks_in_tx(&transaction, &[write.session_id.clone()])?;
                let (meta_raw, header_json) = transaction
                    .query_row(
                        "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END,
                                CASE WHEN octet_length(header_json) <= ?3 THEN header_json END
                         FROM sessions
                         WHERE session_id = ?1
                           AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                        params![
                            write.session_id.as_str(),
                            i64::try_from(catalog_records::MAXIMUM_SESSION_META_BYTES)
                                .expect("bounded session meta"),
                            i64::try_from(MAXIMUM_SESSION_HEADER_BYTES)
                                .expect("session header bound fits SQLite INTEGER"),
                        ],
                        |row| {
                            Ok((
                                optional_text(row, 0, catalog_records::MAXIMUM_SESSION_META_BYTES)?,
                                optional_text(row, 1, MAXIMUM_SESSION_HEADER_BYTES)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(sql_error)?
                    .ok_or_else(|| StoreError::NotFound(write.session_id.to_string()))?;
                let mut meta = catalog_records::SessionCatalogMeta::decode(meta_raw.as_deref())?;
                let actual = meta.fs;
                let old_gen = meta.ck.as_ref().map_or(0, |ck| ck.generation);
                if actual != write.expected_durable_seq {
                    return Err(StoreError::Conflict {
                        expected: write.expected_durable_seq,
                        actual,
                    });
                }
                let header: SessionHeader = decode_projected_json(
                    "session header",
                    header_json,
                    MAXIMUM_SESSION_HEADER_BYTES,
                )?;
                if write.checkpoint.header_fingerprint
                    != header.fingerprint().map_err(|error| {
                        StoreError::Corrupt(format!("stored session header is invalid: {error}"))
                    })?
                {
                    return Err(StoreError::Invalid(
                        "checkpoint header fingerprint differs from the durable session".into(),
                    ));
                }
                let next_gen = old_gen
                    .checked_add(1)
                    .ok_or_else(|| StoreError::Invalid("checkpoint generation overflow".into()))?;
                let (encoded_len, uncompressed_len) = session_log::write_checkpoint_file(
                    &owner.root,
                    &write.session_id,
                    next_gen,
                    write.checkpoint.bytes.as_ref(),
                )?;
                meta.ck = Some(catalog_records::CatalogCheckpointMeta {
                    generation: next_gen,
                    fp: write.checkpoint.header_fingerprint,
                    seq: write.checkpoint.through_seq,
                    enc: u64::from(encoded_len),
                    raw: uncompressed_len.map(u64::from),
                });
                let catalog_update = || -> Result<()> {
                    catalog_records::write_session_meta(
                        &transaction,
                        write.session_id.as_str(),
                        &meta,
                    )?;
                    if old_gen > 0 {
                        transaction
                            .execute(
                                "INSERT OR IGNORE INTO store_records (record_key, payload)
                                 VALUES (?1, '')",
                                [catalog_records::fr_key(write.session_id.as_str(), old_gen)],
                            )
                            .map_err(sql_error)?;
                    }
                    Ok(())
                };
                if let Err(error) = catalog_update() {
                    session_log::remove_checkpoint_file_best_effort(
                        &owner.root,
                        &write.session_id,
                        next_gen,
                    );
                    return Err(error);
                }
                transaction.commit().map_err(|error| {
                    session_log::remove_checkpoint_file_best_effort(
                        &owner.root,
                        &write.session_id,
                        next_gen,
                    );
                    sql_error(error)
                })?;
                let promoted_any = owner.blanks.mark_promoted_in_memory(&promoted);
                if old_gen > 0 {
                    let target_epoch = owner.advance_catalog_epoch();
                    Ok((Some((write.session_id, old_gen, target_epoch)), promoted_any))
                } else {
                    Ok((None, promoted_any))
                }
            })
            .await?;
        if promoted_any {
            self.inner.blanks.flush_prunes().await;
        }

        if let Some((session_id, old_gen, target_epoch)) = pending_reclaim {
            let reclaim_owner = Arc::clone(&self.inner);
            let session_id = tokio::task::spawn_blocking(move || -> Result<_> {
                reclaim_owner.wait_for_readers_past(target_epoch);
                session_log::reclaim_session_file(&reclaim_owner.root, &session_id, old_gen)?;
                Ok(session_id)
            })
            .await
            .map_err(|error| {
                StoreError::Io(format!("checkpoint reclamation worker failed: {error}"))
            })??;

            self.with_writer(move |connection| {
                connection
                    .execute(
                        "DELETE FROM store_records
                         WHERE record_key = ?1 AND payload = ''",
                        [catalog_records::fr_key(session_id.as_str(), old_gen)],
                    )
                    .map_err(sql_error)?;
                Ok(())
            })
            .await?;
        }
        Ok(())
    }

    async fn put_cas(
        &self,
        bytes: Arc<[u8]>,
    ) -> Result<rsi_agent_store_protocol::PreparedCasObject> {
        if bytes.is_empty() || bytes.len() > MAXIMUM_STORE_CAS_BYTES {
            return Err(StoreError::Invalid(
                "CAS bytes must be nonempty and bounded".into(),
            ));
        }
        let candidate = self
            .with_cas_publication(move || Ok(cas::PreparedCandidate::new(bytes)))
            .await?;
        let hash = candidate.reference().sha256.clone();
        let ownership = self.inner.cas_ownership.acquire(&hash, false)?;
        let retained = ownership.clone();
        self.with_reader(move |connection| {
            let _retained = retained;
            cas_ownership::available(connection, &hash)
        })
        .await?;
        let owner = Arc::clone(&self.inner);
        let reference = self
            .with_cas_publication(move || {
                let reference = install_cas(&owner.cas_dir, candidate, &owner.cas_publication)?;
                rsi_agent_store_protocol::PreparedCasObject::new(reference, ownership)
            })
            .await?;
        self.with_writer(move |connection| {
            if let Some(existing) = connection
                .query_row(
                    "SELECT byte_len FROM cas_objects WHERE sha256 = ?1",
                    [&reference.sha256],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(sql_error)?
            {
                if decode_u64("CAS byte length", existing)? != reference.byte_len {
                    return Err(StoreError::Corrupt(
                        "CAS metadata conflicts with existing digest".into(),
                    ));
                }
            } else {
                connection
                    .execute(
                        "INSERT INTO cas_objects (sha256, byte_len, generation)
                         VALUES (?1, ?2, (
                             SELECT COALESCE(MAX(json_extract(payload, '$.gen')), 0) + 1
                             FROM store_records
                             WHERE substr(record_key, 1, 3) = 'cd:' AND json_extract(payload, '$.sha') = ?1
                         ))",
                        params![
                            &reference.sha256,
                            sqlite_u64("CAS byte length", reference.byte_len)?,
                        ],
                    )
                    .map_err(sql_error)?;
            }
            Ok(reference)
        })
        .await
    }

    async fn retain_cas(
        &self,
        object: &CasObjectRef,
    ) -> Result<rsi_agent_store_protocol::PreparedCasObject> {
        object.validate()?;
        let ownership = self.inner.cas_ownership.acquire(&object.sha256, false)?;
        let descriptor = object.clone();
        let retained = ownership.clone();
        self.with_reader(move |connection| {
            let _retained = retained;
            cas_ownership::available(connection, &descriptor.sha256)?;
            let bytes: Option<i64> = connection
                .query_row(
                    "SELECT byte_len FROM cas_objects WHERE sha256=?1",
                    [&descriptor.sha256],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            let bytes = bytes.ok_or_else(|| StoreError::NotFound(descriptor.sha256.clone()))?;
            if decode_u64("CAS byte length", bytes)? != descriptor.byte_len {
                return Err(StoreError::Corrupt(
                    "CAS reference disagrees with SQLite metadata".into(),
                ));
            }
            Ok(())
        })
        .await?;
        rsi_agent_store_protocol::PreparedCasObject::new(object.clone(), ownership)
    }

    async fn read_cas(
        &self,
        object: &CasObjectRef,
        admission: rsi_api_protocol::ByteAdmission,
    ) -> Result<rsi_api_protocol::RetainedBytes> {
        object.validate()?;
        let ownership = self.inner.cas_ownership.acquire(&object.sha256, false)?;
        let reading_metadata = ownership.clone();
        let object = object.clone();
        let verified = object.clone();
        self.with_reader(move |connection| {
            let _reading_metadata = reading_metadata;
            cas_ownership::available(connection, &object.sha256)?;
            let byte_len = connection
                .query_row(
                    "SELECT byte_len FROM cas_objects WHERE sha256 = ?1",
                    [&object.sha256],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(sql_error)?
                .ok_or_else(|| StoreError::NotFound(object.sha256.clone()))?;
            if decode_u64("CAS byte length", byte_len)? != object.byte_len {
                return Err(StoreError::Corrupt(
                    "CAS reference disagrees with SQLite metadata".into(),
                ));
            }
            Ok(())
        })
        .await?;
        let cas_dir = Arc::clone(&self.inner.cas_dir);
        let verified_cas = Arc::clone(&self.inner.verified_cas);
        self.with_cas(move || {
            let _ownership = ownership;
            let maximum = usize::try_from(verified.byte_len)
                .map_err(|_| StoreError::Corrupt("CAS length exceeds host".into()))?;
            let reservation = admission
                .reserve(maximum)
                .map_err(StoreError::read_admission)?;
            let bytes =
                cas::read_cas_file_cached(&cas_dir, &verified.sha256, maximum, &verified_cas)?;
            if u64::try_from(bytes.len())
                .map_err(|_| StoreError::Corrupt("CAS body length exceeds u64".into()))?
                != verified.byte_len
            {
                return Err(StoreError::Corrupt(
                    "CAS body length disagrees with metadata".into(),
                ));
            }
            match bytes {
                cas::AdmittedCasBytes::Owned(vec) => reservation
                    .retain_vec(vec)
                    .map_err(StoreError::read_admission),
                cas::AdmittedCasBytes::Cached(arc) => {
                    reservation.copy(&arc).map_err(StoreError::read_admission)
                }
            }
        })
        .await
    }
}

impl StoreInner {
    pub(super) fn validate_selected(
        &self,
        connection: &Connection,
        session_id: &SessionId,
    ) -> Result<()> {
        self.validate_selected_with_state(connection, session_id)
            .map(|_| ())
    }

    pub(super) fn validate_selected_with_state(
        &self,
        connection: &Connection,
        session_id: &SessionId,
    ) -> Result<session_log::SessionLogState> {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.validation_runs.fetch_add(1, Ordering::Relaxed);
            if let Some((entered, release)) = self.validation_barrier.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = release.recv();
            }
        }
        cold_validation::check()?;
        #[cfg(any(test, feature = "test-support"))]
        let _observer = validation::ControlObserver::enter(self.control_decodes.clone());
        validation::validate_session_state(&self.root, connection, session_id)
    }

    pub(super) fn touch_validated_session(&self, session_id: &SessionId) -> bool {
        self.session_proof(session_id).is_some()
    }

    pub(super) fn read_validated_agent_subtree(
        &self,
        connection: &Connection,
        root: &SessionId,
    ) -> Result<StoreAgentSubtreeSnapshot> {
        let snapshot = read_agent_subtree(connection, root)?;
        for id in subtree_session_ids(&snapshot) {
            if !self.touch_validated_session(id) {
                self.validate_selected(connection, id)?;
            }
        }
        Ok(snapshot)
    }

    pub(super) fn mark_subtree_validated(&self, snapshot: &StoreAgentSubtreeSnapshot) {
        let Ok(mut validated) = self.validated_sessions.lock() else {
            return;
        };
        for id in subtree_session_ids(snapshot) {
            validated.insert(id.clone());
        }
    }
}

pub(super) fn subtree_session_ids(
    tree: &StoreAgentSubtreeSnapshot,
) -> impl Iterator<Item = &SessionId> {
    std::iter::once(&tree.session.session_id).chain(
        tree.descendants
            .iter()
            .map(|child| &child.status.session_id),
    )
}

#[allow(clippy::too_many_lines)]
pub(super) fn read_agent_subtree(
    connection: &Connection,
    root: &SessionId,
) -> Result<StoreAgentSubtreeSnapshot> {
    let mut statement = connection
        .prepare(
            "WITH RECURSIVE subtree(session_id) AS (
               SELECT session_id FROM sessions
               WHERE NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || sessions.session_id)
                 AND session_id = ?1
               UNION
               SELECT substr(child.record_key, 4) FROM store_records child JOIN subtree parent
                 ON json_extract(child.payload, '$.p') = parent.session_id
               WHERE substr(child.record_key, 1, 3) = 'an:'
                 AND NOT EXISTS (SELECT 1 FROM store_records t WHERE t.record_key = 'st:' || substr(child.record_key, 4))
               LIMIT ?2
             )
             SELECT CASE WHEN length(CAST(subtree.session_id AS BLOB)) <= ?4 THEN subtree.session_id END,
               CASE WHEN length(CAST(json_extract(node.payload, '$.p') AS BLOB)) <= ?4 THEN json_extract(node.payload, '$.p') END,
               CASE WHEN length(CAST(json_extract(node.payload, '$.path') AS BLOB)) <= ?3 THEN json_extract(node.payload, '$.path') END,
               CASE WHEN length(CAST(json_extract(node.payload, '$.t') AS BLOB)) <= ?4 THEN json_extract(node.payload, '$.t') END,
               CASE WHEN session.meta_json IS NOT NULL THEN COALESCE(json_extract(session.meta_json, '$.cs'), 0) END,
               EXISTS(SELECT 1 FROM store_records ot WHERE ot.record_key >= 'ot:' || subtree.session_id || char(1) AND ot.record_key < 'ot:' || subtree.session_id || char(2)),
               EXISTS(SELECT 1 FROM store_records aa WHERE aa.record_key = 'aa:' || subtree.session_id),
               COALESCE(json_extract(session.meta_json, '$.p'), 0) = 0 AND EXISTS(SELECT 1 FROM store_records pm WHERE substr(pm.record_key, 1, 3) = 'pm:' AND json_extract(pm.payload, '$.rc') IS NOT NULL AND json_extract(pm.payload, '$.s') = subtree.session_id),
               CASE WHEN subtree.session_id = ?1 THEN
                 EXISTS(SELECT 1 FROM subtree ancestry WHERE ancestry.session_id = json_extract(node.payload, '$.p'))
                 ELSE 0 END,
               CASE WHEN session.meta_json IS NOT NULL THEN COALESCE(json_extract(session.meta_json, '$.ls'), 0) END,
               EXISTS(SELECT 1 FROM store_records ap WHERE ap.record_key >= 'ap:' || subtree.session_id || char(1) AND ap.record_key < 'ap:' || subtree.session_id || char(2)),
               CASE WHEN octet_length(json_extract(node.payload, '$.o')) <= ?5 THEN json_extract(node.payload, '$.o') END,
               CASE WHEN session.meta_json IS NOT NULL THEN COALESCE(json_extract(session.meta_json, '$.p'), 0) != 0 END
             FROM subtree LEFT JOIN sessions AS session ON session.session_id = subtree.session_id
             LEFT JOIN store_records node ON node.record_key = 'an:' || subtree.session_id
             ORDER BY subtree.session_id",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            root.as_str(),
            i64::try_from(MAXIMUM_DURABLE_AGENT_TREE_NODES + 1)
                .expect("tree bound fits SQLite INTEGER"),
            i64::try_from(rsi_agent_session_protocol::MAXIMUM_AGENT_TREE_DEPTH * 6 + 2)
                .expect("path bound fits SQLite INTEGER"),
            i64::try_from(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES)
                .expect("identifier bound fits SQLite INTEGER"),
            i64::try_from(super::MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES)
                .expect("owner bound fits SQLite INTEGER")
        ])
        .map_err(sql_error)?;
    let mut session = None;
    let mut descendants = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        if descendants.len() >= MAXIMUM_DURABLE_AGENT_TREE_NODES {
            return Err(StoreError::Corrupt(
                "Agent subtree exceeds its node bound".into(),
            ));
        }
        let status = StoreAgentSessionStatus {
            inbox_paused: row
                .get::<_, Option<bool>>(12)
                .map_err(sql_error)?
                .ok_or_else(|| {
                    StoreError::Corrupt("Agent subtree references a missing Session".into())
                })?,
            last_settled_control_seq: decode_u64(
                "last settlement sequence",
                row.get(9).map_err(sql_error)?,
            )?,
            session_id: SessionId::new(
                row.get::<_, Option<String>>(0)
                    .map_err(sql_error)?
                    .ok_or_else(|| {
                        StoreError::Corrupt("indexed Agent identity exceeds its byte bound".into())
                    })?,
            )
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            durable_control_seq: decode_u64("Agent control tail", row.get(4).map_err(sql_error)?)?,
            has_open_turn: row.get(5).map_err(sql_error)?,
            has_active_activation: row.get(6).map_err(sql_error)?,
            has_waking_message: row.get(7).map_err(sql_error)?,
            has_active_program: row.get(10).map_err(sql_error)?,
        };
        if &status.session_id == root {
            if row.get::<_, bool>(8).map_err(sql_error)? {
                return Err(StoreError::Corrupt(
                    "Agent subtree contains a cycle through its root".into(),
                ));
            }
            session = Some(status);
            continue;
        }
        descendants.push(StoreAgentDescendantStatus {
            execution_owner: decode_projected_json(
                "execution owner",
                super::text::optional_borrowed_text(
                    row,
                    11,
                    super::MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES,
                )
                .map_err(sql_error)?,
                super::MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES,
            )?,
            status,
            parent_session_id: SessionId::new(
                row.get::<_, Option<String>>(1)
                    .map_err(sql_error)?
                    .ok_or_else(|| {
                        StoreError::Corrupt(
                            "indexed Agent parent is absent or exceeds its byte bound".into(),
                        )
                    })?,
            )
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            path: decode_json(
                "Agent path",
                &row.get::<_, Option<String>>(2)
                    .map_err(sql_error)?
                    .ok_or_else(|| {
                        StoreError::Corrupt("indexed Agent path exceeds its byte bound".into())
                    })?,
            )?,
            task_name: row
                .get::<_, Option<String>>(3)
                .map_err(sql_error)?
                .ok_or_else(|| {
                    StoreError::Corrupt("indexed Agent task name exceeds its byte bound".into())
                })?,
        });
    }
    let snapshot = StoreAgentSubtreeSnapshot {
        session: session.ok_or_else(|| StoreError::NotFound(root.to_string()))?,
        descendants,
    };
    snapshot.validate()?;
    Ok(snapshot)
}
