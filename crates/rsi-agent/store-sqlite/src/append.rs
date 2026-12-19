use super::catalog_records::{
    ActiveActivationRecord, AgentNodeRecord, MAXIMUM_RECORD_PAYLOAD_BYTES, OT_PREFIX,
    PendingMessageRecord, SessionCatalogMeta, aa_key, an_key, ot_key, pm_key,
    read_active_activation, session_prefix_bounds,
};
use super::session_log::{
    self, FactEntryMeta, IndexedCommandFact, IndexedTurn, RawLogRecord, SessionIndex,
    SessionLogState, SettledMessageEntry,
};
use super::{
    AgentControlRecord, AgentControlRecordBody, AgentMessage, AppendBatch, AtomicAgentCommit,
    AtomicSessionAppend, Connection, MAXIMUM_SESSION_FACT_BYTES, MessageDiscardReason, MessageId,
    MessageTarget, Path, Result, SessionFact, SessionFactBody, SessionHeader, SessionId, StepId,
    StoreActiveActivation, StoreAgentMessage, StoreAgentMessageState, StoreError,
    StoreFactTurnRole, StoreSessionWatermarks, Transaction, TurnId, encode_json, params,
    read_session_header_row, sql_error, sqlite_u64, validate_message_claim_fact,
};
use rsi_agent_session_protocol::{AgentMessageSourceKind, MessageDelivery, QueueSlot};
use std::borrow::Cow;
use std::collections::BTreeMap;

pub(super) fn mailbox_slots(
    connection: &Connection,
    session: &SessionId,
    include_pending: bool,
) -> Result<usize> {
    let occupied: i64 = connection
        .prepare_cached(concat!(
            "SELECT (SELECT COUNT(*) FROM store_records INDEXED BY child_records
                   WHERE ",
            child_record!(),
            " AND json_extract(payload,'$.p') = ?1
                   AND record_key > 'aa:' AND record_key < 'aa;')
              + EXISTS(SELECT 1 FROM store_records WHERE record_key = 'ap:' || ?1)
              + CASE WHEN ?2 THEN (SELECT COUNT(*) FROM store_records
                  WHERE record_key >= 'pm:' || ?1 || char(1)
                  AND record_key < 'pm:' || ?1 || char(2)) ELSE 0 END"
        ))
        .and_then(|mut statement| {
            statement.query_row(params![session.as_str(), include_pending], |row| row.get(0))
        })
        .map_err(sql_error)?;
    usize::try_from(occupied)
        .map_err(|_| StoreError::Corrupt("mailbox occupancy exceeds usize".into()))
}

pub(super) fn require_mailbox_slot(
    connection: &Connection,
    session: &SessionId,
    error: &str,
) -> Result<()> {
    rsi_counters::observe!(Budgets);
    if mailbox_slots(connection, session, true)?
        >= rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES
    {
        return Err(StoreError::Invalid(error.into()));
    }
    Ok(())
}

enum ActivationWrite {
    Unchanged,
    Insert,
    Update,
}

struct ActivationRow {
    value: Option<StoreActiveActivation>,
    write: ActivationWrite,
}

impl ActivationRow {
    fn flush(self, transaction: &Transaction<'_>, id: &SessionId) -> Result<()> {
        let conflict = "activation start follows an unsettled activation";
        let (query, active) = match (self.write, self.value) {
            (ActivationWrite::Unchanged, _) => return Ok(()),
            (ActivationWrite::Insert, None) => {
                // A whole lifetime in this append still requires the slot to have been free.
                if read_active_activation(transaction, id)?.is_some() {
                    return Err(StoreError::Corrupt(conflict.into()));
                }
                return Ok(());
            }
            (ActivationWrite::Update, None) => {
                transaction
                    .prepare_cached("DELETE FROM store_records WHERE record_key = ?1")
                    .map_err(sql_error)?
                    .execute([aa_key(id.as_str())])
                    .map_err(sql_error)?;
                return Ok(());
            }
            (ActivationWrite::Insert, Some(active)) => (
                "INSERT INTO store_records (record_key, payload) VALUES (?1, ?2)
                 ON CONFLICT(record_key) DO NOTHING",
                active,
            ),
            (ActivationWrite::Update, Some(active)) => (
                "UPDATE store_records SET payload = ?2 WHERE record_key = ?1",
                active,
            ),
        };
        let record = ActiveActivationRecord {
            a: active.activation_id,
            p: active.parent_session_id,
            t: active.turn_id,
            ph: active.phase,
            rb: active.completion_reserved_bytes,
            prog: active.completion_to_program,
        };
        let changed = transaction
            .prepare_cached(query)
            .map_err(sql_error)?
            .execute(params![aa_key(id.as_str()), record.encode()?])
            .map_err(sql_error)?;
        ensure_changed(changed, conflict)
    }
}

pub(super) fn validate_sqlite_activation_guards(
    transaction: &Transaction<'_>,
    commit: &AtomicAgentCommit,
) -> Result<()> {
    rsi_counters::observe!(Verification);
    for guard in &commit.required_active_activations {
        let matches = read_active_activation(transaction, &guard.session_id)?
            .is_some_and(|rec| rec.a == guard.activation_id);
        if !matches {
            return Err(StoreError::ActivationGuardConflict {
                session: guard.session_id.to_string(),
            });
        }
    }
    Ok(())
}

pub(super) fn validate_sqlite_quiescence_guard(
    transaction: &Transaction<'_>,
    root: Option<&rsi_agent_store_protocol::AgentQuiescenceGuard>,
) -> Result<()> {
    rsi_counters::observe!(Verification);
    if let Some(root) = root {
        let snapshot = super::session_store::read_agent_subtree(transaction, &root.session_id)?;
        if !root.activation_owned_only && snapshot.session.has_active_program {
            return Err(StoreError::SessionNotQuiescent {
                session: root.session_id.to_string(),
            });
        }
        for descendant in snapshot
            .descendants
            .iter()
            .filter(|child| !root.activation_owned_only || snapshot.activation_owns(child))
        {
            let status = &descendant.status;
            if status.has_active_activation
                || status.has_open_turn
                || status.has_waking_message
                || status.has_active_program
            {
                return Err(StoreError::SessionNotQuiescent {
                    session: status.session_id.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn validate_and_record_compaction_fact(
    transaction: &Transaction<'_>,
    session_id: &SessionId,
    index: &mut SessionIndex,
    fact: &SessionFact,
) -> Result<()> {
    rsi_counters::observe!(Verification);
    let SessionFactBody::ManualCompaction {
        command_id,
        effect_id,
        event,
    } = fact.body()
    else {
        return Ok(());
    };
    let stage = event.stage();
    if super::session_index_pages::latest_command_fact_seq(
        transaction,
        session_id,
        index,
        command_id.as_str(),
        Some(stage),
    )?
    .is_some()
    {
        return Err(StoreError::Invalid("duplicate command effect stage".into()));
    }
    let valid = if let Some(pred_stage) = event.predecessor() {
        index.command_facts.last().is_some_and(|entry| {
            entry.seq + 1 == fact.seq()
                && entry.command_id == command_id.as_str()
                && entry.effect_id == effect_id.as_str()
                && entry.stage == pred_stage
        })
    } else {
        let (ot_lower, ot_upper) = session_prefix_bounds(OT_PREFIX, session_id.as_str());
        matches!(
            event,
            rsi_agent_session_protocol::ManualCompactionEvent::Prepared(prepared)
                if &prepared.plan.session == session_id
        ) && !transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key >= ?1 AND record_key < ?2)",
                params![&ot_lower, &ot_upper],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?
    };
    if !valid {
        return Err(StoreError::Invalid(
            "invalid standalone compaction boundary".into(),
        ));
    }
    index.command_facts.push(IndexedCommandFact {
        command_id: command_id.to_string(),
        stage: stage.to_owned(),
        effect_id: effect_id.to_string(),
        seq: fact.seq(),
    });
    Ok(())
}

fn admit_session_append(
    transaction: &Transaction<'_>,
    session_id: &SessionId,
    expected_fact: u64,
    expected_control: Option<u64>,
    header: Option<&SessionHeader>,
    active: Option<session_log::ActiveTail>,
    references: &super::reference_index::Writer<'_>,
) -> Result<SessionLogState> {
    rsi_counters::observe!(Verification);
    let existing = session_log::query_session_log_state(
        transaction,
        session_id,
        false,
        active,
        |fact, control| {
            if fact != expected_fact {
                return Err(StoreError::Conflict {
                    expected: expected_fact,
                    actual: fact,
                });
            }
            if let Some(expected) = expected_control
                && expected != control
            {
                return Err(StoreError::ControlConflict {
                    session: session_id.to_string(),
                    expected,
                    actual: control,
                });
            }
            Ok(())
        },
    )?;
    match (existing, header) {
        (None, Some(header)) => {
            insert_session(transaction, header, references)?;
            Ok(SessionLogState {
                meta: SessionCatalogMeta::default(),
                durable_seq: 0,
                control_seq: 0,
                index: SessionIndex::default(),
                tail_frame: None,
            })
        }
        (None, None) => Err(StoreError::NotFound(session_id.to_string())),
        (Some(state), header) => {
            admit_existing_header(
                transaction,
                session_id,
                state.durable_seq == 0 && state.control_seq == 0,
                header,
            )?;
            Ok(state)
        }
    }
}

struct PendingFact<'a> {
    meta: FactEntryMeta,
    body: StagedFactBody<'a>,
}

enum StagedFactBody<'a> {
    Inline(&'a SessionFact),
    Reference(usize),
}

struct StagedClaim {
    line: Vec<u8>,
    slot: Option<QueueSlot>,
    target: MessageTarget,
}

#[allow(clippy::too_many_lines)]
pub(super) fn apply_atomic_sqlite_append(
    root: &Path,
    transaction: &Transaction<'_>,
    mut append: AtomicSessionAppend,
    order: &rsi_agent_store_protocol::StoreClaimOrder,
    journal: &mut session_log::LogRollbackJournal,
) -> Result<StoreSessionWatermarks> {
    let references = super::reference_index::Writer::new(transaction, &append.session_id)?;
    let mut state = admit_session_append(
        transaction,
        &append.session_id,
        append.expected_fact_seq,
        Some(append.expected_control_seq),
        append.header.as_ref(),
        journal.active.take(),
        &references,
    )?;
    let mut controls = session_log::ControlReader::new(root, transaction, &append.session_id);
    let mut header = append.header.take();
    let suffix = order.facts(&append);
    let durable_fact_seq =
        append.expected_fact_seq + u64::try_from(suffix.len()).expect("bounded Fact suffix");
    let mut domain_facts = if order.reference_count() != 0 {
        rsi_agent_store_protocol::StoreDomainFactCheck::new(&append.controls)
    } else {
        None
    };

    let mut pending_facts = Vec::with_capacity(suffix.len());
    let mut claims = Vec::with_capacity(order.reference_count());

    let mut activity = rsi_agent_store_protocol::ActivityProjection::default();
    for item in suffix {
        let materialized;
        let (fact, acceptance, body) = match item {
            rsi_agent_store_protocol::StoreFactAppend::Inline(fact) => {
                (fact.as_ref(), None, StagedFactBody::Inline(fact))
            }
            rsi_agent_store_protocol::StoreFactAppend::Claimed(claim) => {
                let entry = controls
                    .read_pending(&state, &[], claim.message_id)?
                    .ok_or_else(|| StoreError::Corrupt("claim acceptance is not pending".into()))?;
                let target = if claim.promoted {
                    // The promotion control still enforces eligibility in sequence.
                    MessageTarget::NextTurn
                } else {
                    entry.validate_claim_turn(claim.turn_id)?;
                    entry.target
                };
                let acceptance = entry.accepted_control_seq;
                materialized = claim.materialize(entry.message)?;
                let body = StagedFactBody::Reference(claims.len());
                claims.push(StagedClaim {
                    line: session_log::fact_line(&materialized, Some(acceptance))?,
                    slot: (entry.queue_slot.control_seq != acceptance).then_some(entry.queue_slot),
                    target,
                });
                (&materialized, Some(acceptance), body)
            }
        };

        let meta = index_fact(
            transaction,
            &append.session_id,
            &mut state.index,
            fact,
            acceptance,
        )?;
        activity.observe_fact(fact);
        if state.meta.t.is_none() {
            state.meta.t = rsi_agent_store_protocol::prompt_title(fact.body());
        }
        references.fact(fact)?;

        if let Some(domain_facts) = &mut domain_facts {
            domain_facts.push(fact)?;
        }
        pending_facts.push(PendingFact { meta, body });
    }
    if let Some(domain_facts) = domain_facts {
        domain_facts.finish()?;
    }

    let minimum_claimed_fact_seq = append
        .expected_fact_seq
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Fact sequence is exhausted".into()))?;

    let mut activation = None;
    let mut directory_change = None;
    let mut settled_seq = None;
    let mut inbox_paused_update: Option<bool> = None;

    for (index, record) in append.controls.iter().enumerate() {
        let staged = &append.controls[..index];
        match record.body() {
            AgentControlRecordBody::MessageAccepted {
                root_session_id, ..
            } if !matches!(
                staged.last().map(AgentControlRecord::body),
                Some(AgentControlRecordBody::MessageAccepted { .. })
            ) =>
            {
                admit_messages(
                    transaction,
                    &append.session_id,
                    root_session_id,
                    &state.index,
                    &append.controls[index..],
                )?;
            }
            AgentControlRecordBody::WorkingDirectoryChanged { cwd } => {
                directory_change = Some((record.seq(), cwd.as_str()));
            }
            AgentControlRecordBody::ActivationSettled { .. } => {
                settled_seq = Some(record.seq());
            }
            AgentControlRecordBody::InboxPaused => {
                inbox_paused_update = Some(true);
            }
            AgentControlRecordBody::InboxResumed => {
                inbox_paused_update = Some(false);
            }
            _ => {}
        }
        references.control(record)?;
        ControlIndexer {
            root,
            transaction,
            session_id: &append.session_id,
            state: &mut state,
            control_staged: staged,
            activation: &mut activation,
            header: &mut header,
            facts: &append.facts,
            pending_facts: &mut pending_facts,
            claims: &mut claims,
            controls: &mut controls,
            minimum_claimed_fact_seq,
            after_fact_seq: durable_fact_seq,
            record,
        }
        .insert(&append.controls[index + 1..])?;
        if let AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id,
            terminal_fact_seq,
        } = record.body()
        {
            let Some((_, turn)) = state.index.find_turn_mut(turn_id.as_str()) else {
                return Err(StoreError::Corrupt(
                    "SQLite lost the terminal Fact/control correlation".into(),
                ));
            };
            if turn.terminal_seq != Some(*terminal_fact_seq) || turn.terminal_control_seq.is_some()
            {
                return Err(StoreError::Corrupt(
                    "SQLite lost the terminal Fact/control correlation".into(),
                ));
            }
            turn.terminal_control_seq = Some(record.seq());
        }
    }

    drop(controls);
    if let Some(active) = activation {
        active.flush(transaction, &append.session_id)?;
    }
    let mut all_records = Vec::with_capacity(pending_facts.len() + append.controls.len());
    for (index, PendingFact { meta, body }) in pending_facts.into_iter().enumerate() {
        let seq = minimum_claimed_fact_seq + u64::try_from(index).expect("bounded Fact suffix");
        let line = match body {
            StagedFactBody::Inline(fact) => {
                session_log::fact_line(fact, meta.acceptance_control_seq())?
            }
            StagedFactBody::Reference(at) => std::mem::take(&mut claims[at].line),
        };
        all_records.push(RawLogRecord::fact(seq, meta, line));
    }
    for record in &append.controls {
        activity.observe_control(record);
        all_records.push(RawLogRecord::control(record, durable_fact_seq)?);
    }

    let durable_control_seq = append
        .controls
        .last()
        .map_or(append.expected_control_seq, AgentControlRecord::seq);
    let meta = &mut state.meta;
    meta.fs = durable_fact_seq;
    meta.cs = durable_control_seq;
    if let Some(seq) = settled_seq {
        meta.ls = seq;
    }
    if let Some((seq, cwd)) = directory_change {
        meta.ds = seq;
        meta.wd = Some(cwd.to_owned());
    }
    if let Some(paused) = inbox_paused_update {
        meta.p = paused;
    }
    let pending_write = session_log::stage_session_log(
        transaction,
        &append.session_id,
        state,
        all_records,
        Some(journal),
        activity.latest(),
    )?;
    if let Some(write) = pending_write {
        write.flush_to_disk(root, journal)?;
    }
    Ok(StoreSessionWatermarks {
        session_id: append.session_id,
        durable_fact_seq,
        durable_control_seq,
    })
}

struct ControlIndexer<'a, 'connection, 'fact> {
    root: &'a Path,
    transaction: &'a Transaction<'connection>,
    session_id: &'a SessionId,
    state: &'a mut SessionLogState,
    activation: &'a mut Option<ActivationRow>,
    header: &'a mut Option<SessionHeader>,
    control_staged: &'a [AgentControlRecord],
    facts: &'a [std::sync::Arc<SessionFact>],
    pending_facts: &'a mut [PendingFact<'fact>],
    claims: &'a mut [StagedClaim],
    controls: &'a mut session_log::ControlReader<'fact>,
    minimum_claimed_fact_seq: u64,
    after_fact_seq: u64,
    record: &'a AgentControlRecord,
}

impl ControlIndexer<'_, '_, '_> {
    #[allow(clippy::too_many_lines)]
    fn insert(&mut self, following: &[AgentControlRecord]) -> Result<()> {
        match self.record.body() {
            AgentControlRecordBody::WorkingDirectoryChanged { .. } => {
                let (header, _) = read_session_header_row(self.transaction, self.session_id)?;
                if header.coordinates().location()
                    != &rsi_agent_session_protocol::ExecutionLocation::Local
                {
                    return Err(StoreError::Invalid(
                        "working-directory changes require a local Session".into(),
                    ));
                }
                Ok(())
            }
            AgentControlRecordBody::MessageFeedbackChanged { change } => {
                super::feedback::validate_and_insert(
                    self.root,
                    self.transaction,
                    self.session_id,
                    self.state,
                    self.control_staged,
                    self.facts,
                    change,
                    self.record.seq(),
                    self.after_fact_seq,
                )
            }
            AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } => self
                .insert_message_discarded(
                    predecessor_id,
                    MessageDiscardReason::Replaced,
                    following,
                ),
            AgentControlRecordBody::QueueMutationRecorded { receipt } => super::queue::insert(
                self.transaction,
                self.session_id,
                &mut self.state.index,
                receipt,
            ),
            AgentControlRecordBody::ProgramCompletionReserved { activation_id, .. }
            | AgentControlRecordBody::ActivationSettled { activation_id, .. } => {
                self.project_activation()?;
                self.state
                    .index
                    .activation_controls
                    .entry(activation_id.as_str().to_owned())
                    .or_default()
                    .push(self.record.seq());
                Ok(())
            }
            AgentControlRecordBody::ProgramRun { .. } => super::program::insert(
                self.transaction,
                self.session_id,
                &mut self.state.index,
                self.record,
            ),
            AgentControlRecordBody::DomainStateCommitted { commit } => super::domain::insert(
                self.transaction,
                self.session_id,
                &mut self.state.index,
                self.minimum_claimed_fact_seq,
                self.record,
                commit,
            ),
            AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed
            | AgentControlRecordBody::TurnBoundaryRecorded { .. } => Ok(()),
            AgentControlRecordBody::MessageAccepted {
                message,
                delivery,
                bound_turn_id,
                root_session_id,
                target,
                ..
            } => self.insert_message_accepted(
                message,
                root_session_id,
                *target,
                *delivery,
                bound_turn_id.as_ref(),
            ),
            AgentControlRecordBody::MessagePromoted { message_id } => {
                self.insert_message_promoted(message_id)
            }
            AgentControlRecordBody::MessageClaimed {
                message_id,
                turn_id,
                step_id,
                claimed_fact_seq,
                ..
            } => self.insert_message_claimed(message_id, turn_id, step_id, *claimed_fact_seq),
            AgentControlRecordBody::MessageDiscarded { message_id, reason } => {
                self.insert_message_discarded(message_id, *reason, following)
            }
            AgentControlRecordBody::CompletionReserved {
                parent_session_id, ..
            } => {
                require_mailbox_slot(
                    self.transaction,
                    parent_session_id,
                    "parent mailbox has no completion-reservation capacity",
                )?;
                self.project_activation()
            }
            AgentControlRecordBody::ActivationStarted { .. }
            | AgentControlRecordBody::ActivationWaitingForDescendants { .. }
            | AgentControlRecordBody::WaitParked { .. }
            | AgentControlRecordBody::WaitResumed { .. } => self.project_activation(),
        }
    }

    fn project_activation(&mut self) -> Result<()> {
        let row = match self.activation {
            Some(row) => row,
            None if matches!(
                self.record.body(),
                AgentControlRecordBody::ActivationStarted { .. }
            ) =>
            {
                self.activation.insert(ActivationRow {
                    value: None,
                    write: ActivationWrite::Insert,
                })
            }
            None => self.activation.insert(ActivationRow {
                value: read_active_activation(self.transaction, self.session_id)?.map(Into::into),
                write: ActivationWrite::Unchanged,
            }),
        };
        let header = &mut *self.header;
        let changed = rsi_agent_store_protocol::apply_activation_control(
            &mut row.value,
            self.record,
            || match header {
                Some(value) => Ok(value),
                None => Ok(
                    header.insert(read_session_header_row(self.transaction, self.session_id)?.0)
                ),
            },
        )?;
        if changed && matches!(row.write, ActivationWrite::Unchanged) {
            row.write = ActivationWrite::Update;
        }
        Ok(())
    }

    fn insert_message_accepted(
        &mut self,
        message: &AgentMessage,
        root_session_id: &SessionId,
        target: MessageTarget,
        delivery: rsi_agent_session_protocol::MessageDelivery,
        bound_turn_id: Option<&TurnId>,
    ) -> Result<()> {
        if bound_turn_id.is_some() {
            self.project_activation()?;
        }
        let slot = match self.control_staged.last().map(AgentControlRecord::body) {
            Some(AgentControlRecordBody::MessageSuccessor { slot, .. }) => Some(slot.clone()),
            _ => None,
        };
        let (timestamp, seq) = slot
            .as_ref()
            .map_or((self.record.timestamp_ms(), self.record.seq()), |slot| {
                (slot.timestamp_ms, slot.control_seq)
            });
        let ready = target == MessageTarget::NextTurn;
        let record = PendingMessageRecord {
            ac: self.record.seq(),
            r: Cow::Borrowed(root_session_id.as_str()),
            src: message.source.kind(),
            cmd: PendingMessageRecord::command_request(&message.source).cloned(),
            rc: ready.then_some(seq),
            rt: ready.then_some(timestamp),
            d: (delivery != MessageDelivery::NextTurn).then_some(delivery),
            bt: bound_turn_id.cloned(),
            at: self.record.timestamp_ms(),
            slot,
            o: message.options != rsi_agent_session_protocol::MessageOptions::default(),
        };
        let mut insert = self
            .transaction
            .prepare_cached(
                "INSERT INTO store_records (record_key, payload) VALUES (?1, ?2)
                 ON CONFLICT(record_key) DO NOTHING",
            )
            .map_err(sql_error)?;
        let changed = insert
            .execute(params![
                pm_key(self.session_id.as_str(), message.message_id.as_str()),
                record.encode()?,
            ])
            .map_err(sql_error)?;
        ensure_changed(changed, DUPLICATE_MESSAGE)
    }

    fn insert_message_promoted(&self, message_id: &MessageId) -> Result<()> {
        let key = pm_key(self.session_id.as_str(), message_id.as_str());
        let mut record = read_pending_row(self.transaction, &key)?
            .filter(|row| row.rc.is_none() && row.permits_promotion())
            .ok_or_else(|| {
                StoreError::Corrupt(
                    "mailbox promotion requires eligible pending next-Step input".into(),
                )
            })?;
        let (_, slot_time, slot_seq) = record.queue_slot(message_id.as_str());
        let (timestamp_ms, control_seq) = rsi_agent_store_protocol::message_promotion_order(
            record.delivery(),
            (slot_time, slot_seq),
            (self.record.timestamp_ms(), self.record.seq()),
        );
        record.rt = Some(timestamp_ms);
        record.rc = Some(control_seq);
        let changed = self
            .transaction
            .execute(
                "UPDATE store_records SET payload = ?2 WHERE record_key = ?1",
                params![&key, record.encode()?],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "message promotion disagrees with the mailbox index",
        )
    }

    fn insert_message_claimed(
        &mut self,
        message_id: &MessageId,
        turn_id: &TurnId,
        step_id: &StepId,
        claimed_fact_seq: u64,
    ) -> Result<()> {
        // Store admission proved the claim occupies this contiguous Fact slot.
        let index = usize::try_from(claimed_fact_seq - self.minimum_claimed_fact_seq)
            .expect("bounded Fact suffix");
        let key = pm_key(self.session_id.as_str(), message_id.as_str());
        let pending = &mut self.pending_facts[index];
        let (slot, target) = match pending.body {
            StagedFactBody::Inline(fact) => {
                let row = pending_for_settlement(self.transaction, &key)?;
                let entry = self.controls.pending_message(
                    self.state,
                    self.control_staged,
                    message_id.as_str(),
                    &row,
                )?;
                entry.validate_claim_turn(turn_id)?;
                validate_message_claim_fact(
                    &entry.message,
                    turn_id,
                    step_id,
                    self.minimum_claimed_fact_seq,
                    Some(fact),
                )?;
                pending.meta.2 = entry.accepted_control_seq;
                (row.slot, entry.target)
            }
            StagedFactBody::Reference(at) => {
                let claim = &mut self.claims[at];
                (claim.slot.take(), claim.target)
            }
        };
        let accepted = pending.meta.2;
        self.settle_message(&key, message_id, accepted, slot, target, None)?;
        self.project_activation()
    }

    fn settle_message(
        &mut self,
        key: &str,
        message_id: &MessageId,
        accepted_control_seq: u64,
        slot: Option<QueueSlot>,
        target: MessageTarget,
        discarded_reason: Option<MessageDiscardReason>,
    ) -> Result<()> {
        let removed = self
            .transaction
            .prepare_cached("DELETE FROM store_records WHERE record_key = ?1")
            .map_err(sql_error)?
            .execute([key])
            .map_err(sql_error)?;
        ensure_changed(removed, MISSING_PENDING)?;
        self.state.index.settled_messages.push(SettledMessageEntry {
            message_id: message_id.to_string(),
            accepted_control_seq,
            slot,
            target: (target == MessageTarget::NextStep).then_some(target),
            settled_control_seq: self.record.seq(),
            discarded_reason,
        });
        Ok(())
    }

    fn insert_message_discarded(
        &mut self,
        message_id: &MessageId,
        reason: MessageDiscardReason,
        following: &[AgentControlRecord],
    ) -> Result<()> {
        let key = pm_key(self.session_id.as_str(), message_id.as_str());
        let pending_row = pending_for_settlement(self.transaction, &key)?;
        if reason == MessageDiscardReason::Replaced {
            let predecessor = self.controls.pending_message(
                self.state,
                self.control_staged,
                message_id.as_str(),
                &pending_row,
            )?;
            rsi_agent_store_protocol::validate_queue_successor(
                &predecessor,
                self.record,
                &following[0],
                &following[1],
            )?;
        } else {
            rsi_agent_store_protocol::validate_queue_withdrawal(
                pending_row.queue_slot(message_id.as_str()).0,
                following.first(),
            )?;
        }
        self.settle_message(
            &key,
            message_id,
            pending_row.ac,
            pending_row.slot,
            mailbox_target(pending_row.rc.is_some()),
            Some(reason),
        )
    }
}

const MISSING_PENDING: &str = "mailbox settlement has no pending indexed message";

fn pending_for_settlement(db: &Connection, key: &str) -> Result<PendingMessageRecord<'static>> {
    read_pending_row(db, key)?.ok_or_else(|| StoreError::Corrupt(MISSING_PENDING.into()))
}

pub(super) fn read_pending_entry<'a>(
    row: &'a rusqlite::Row<'_>,
) -> Result<(&'a str, PendingMessageRecord<'a>)> {
    use super::catalog_records::{PM_PREFIX, split_session_suffix};
    use rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;

    let key = super::text::borrowed_text(
        row,
        1,
        PM_PREFIX.len() + 2 * MAXIMUM_AGENT_IDENTIFIER_BYTES + 1,
    )
    .map_err(sql_error)?;
    let (_, id) = split_session_suffix(key, PM_PREFIX)?;
    Ok((id, read_pending_row_from_sql(row)?))
}

fn read_pending_row_from_sql<'a>(row: &'a rusqlite::Row<'_>) -> Result<PendingMessageRecord<'a>> {
    let raw = super::text::optional_borrowed_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES)
        .map_err(sql_error)?;
    PendingMessageRecord::decode(raw)
}

pub(super) fn pending_for_slot(
    connection: &Connection,
    session_id: &SessionId,
    slot: &str,
) -> Result<Option<(String, PendingMessageRecord<'static>)>> {
    let mut stmt = connection
        .prepare_cached(concat!(
            "SELECT CASE WHEN octet_length(payload) <= ?3 THEN payload END, record_key
                 FROM store_records
                 WHERE substr(record_key, 1, 3) = 'pm:'
                   AND ",
            pending_session!(),
            " = ?1
                   AND ",
            pending_slot!(),
            " = ?2
                 ORDER BY json_extract(payload, '$.ac') DESC LIMIT 1"
        ))
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            session_id.as_str(),
            slot,
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded pending message payload")
        ])
        .map_err(sql_error)?;
    rows.next()
        .map_err(sql_error)?
        .map(|row| {
            let (id, record) = read_pending_entry(row)?;
            Ok((id.to_owned(), record.into_owned()))
        })
        .transpose()
}

pub(super) fn read_pending_row(
    connection: &Connection,
    key: &str,
) -> Result<Option<PendingMessageRecord<'static>>> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records WHERE record_key = ?1",
        )
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![
            key,
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded pending message payload")
        ])
        .map_err(sql_error)?;
    rows.next()
        .map_err(sql_error)?
        .map(|row| read_pending_row_from_sql(row).map(PendingMessageRecord::into_owned))
        .transpose()
}

pub(super) fn message_exists_in_state(
    connection: &Connection,
    session_id: &SessionId,
    index: &SessionIndex,
    message_id: &MessageId,
) -> Result<bool> {
    let pending: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = ?1)",
            [pm_key(session_id.as_str(), message_id.as_str())],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if pending {
        return Ok(true);
    }
    Ok(
        super::session_index_pages::find_settled_message(connection, session_id, index, |id| {
            id == message_id.as_str()
        })?
        .is_some(),
    )
}

impl session_log::ControlReader<'_> {
    pub(super) fn read_or_staged<'a>(
        &mut self,
        state: &SessionLogState,
        staged: &'a [AgentControlRecord],
        target_seq: u64,
        maximum: usize,
    ) -> Result<Cow<'a, AgentControlRecord>> {
        if let Some(first) = staged.first()
            && let Some(offset) = target_seq.checked_sub(first.seq())
            && let Some(record) = usize::try_from(offset).ok().and_then(|i| staged.get(i))
        {
            if record.encoded_len() > maximum {
                return Err(StoreError::Corrupt(format!(
                    "Agent control exceeds {maximum} encoded bytes"
                )));
            }
            return Ok(Cow::Borrowed(record));
        }
        self.read(state, target_seq, maximum).map(Cow::Owned)
    }

    pub(super) fn pending_message(
        &mut self,
        state: &SessionLogState,
        staged: &[AgentControlRecord],
        id: &str,
        row: &PendingMessageRecord<'_>,
    ) -> Result<StoreAgentMessage> {
        let acceptance = self.read_or_staged(state, staged, row.ac, MAXIMUM_SESSION_FACT_BYTES)?;
        let entry = build_store_agent_message(
            acceptance.into_owned(),
            id,
            row.ac,
            row.slot.as_ref(),
            mailbox_target(row.rc.is_some()),
            StoreAgentMessageState::Pending,
        )?;
        if rsi_counters::observe!(Verification, entry.accepted_timestamp_ms != row.at)
            || entry.message.source.kind() != row.src
            || (entry.message.options != rsi_agent_session_protocol::MessageOptions::default())
                != row.o
        {
            return Err(StoreError::Corrupt(
                "pending mailbox metadata differs from its acceptance".into(),
            ));
        }
        Ok(entry)
    }

    pub(super) fn settled_message(
        &mut self,
        state: &SessionLogState,
        staged: &[AgentControlRecord],
        entry: &SettledMessageEntry,
    ) -> Result<StoreAgentMessage> {
        let acceptance = self.read_or_staged(
            state,
            staged,
            entry.accepted_control_seq,
            MAXIMUM_SESSION_FACT_BYTES,
        )?;
        let msg_state = if let Some(reason) = entry.discarded_reason {
            StoreAgentMessageState::Discarded {
                reason,
                control_seq: entry.settled_control_seq,
            }
        } else {
            let settled = self.read_or_staged(
                state,
                staged,
                entry.settled_control_seq,
                MAXIMUM_SESSION_FACT_BYTES,
            )?;
            let AgentControlRecordBody::MessageClaimed {
                message_id,
                activation_id,
                turn_id,
                step_id,
                claimed_fact_seq,
            } = settled.into_owned().into_body()
            else {
                return Err(StoreError::Corrupt(
                    "settled claim message does not point to a MessageClaimed control".into(),
                ));
            };
            if message_id.as_str() != entry.message_id {
                return Err(StoreError::Corrupt(
                    "settled claim identity disagrees with its control".into(),
                ));
            }
            StoreAgentMessageState::Claimed {
                activation_id,
                turn_id,
                step_id,
                claimed_fact_seq,
            }
        };
        build_store_agent_message(
            acceptance.into_owned(),
            &entry.message_id,
            entry.accepted_control_seq,
            entry.slot.as_ref(),
            entry.target(),
            msg_state,
        )
    }

    pub(super) fn read_pending(
        &mut self,
        state: &SessionLogState,
        staged: &[AgentControlRecord],
        message_id: &MessageId,
    ) -> Result<Option<StoreAgentMessage>> {
        let key = pm_key(self.session_id.as_str(), message_id.as_str());
        let Some(row) = read_pending_row(self.connection, &key)? else {
            return Ok(None);
        };
        self.pending_message(state, staged, message_id.as_str(), &row)
            .map(Some)
    }

    pub(super) fn read_message(
        &mut self,
        state: &SessionLogState,
        staged: &[AgentControlRecord],
        message_id: &MessageId,
    ) -> Result<Option<StoreAgentMessage>> {
        if let Some(pending) = self.read_pending(state, staged, message_id)? {
            return Ok(Some(pending));
        }
        self.read_settled(state, staged, message_id)
    }

    pub(super) fn read_settled(
        &mut self,
        state: &SessionLogState,
        staged: &[AgentControlRecord],
        message_id: &MessageId,
    ) -> Result<Option<StoreAgentMessage>> {
        super::session_index_pages::find_settled_message(
            self.connection,
            self.session_id,
            &state.index,
            |id| id == message_id.as_str(),
        )?
        .map(|settled| self.settled_message(state, staged, &settled))
        .transpose()
    }
}

fn build_store_agent_message(
    acceptance: AgentControlRecord,
    message_id: &str,
    accepted_control_seq: u64,
    slot: Option<&QueueSlot>,
    target: MessageTarget,
    state: StoreAgentMessageState,
) -> Result<StoreAgentMessage> {
    if acceptance.seq() != accepted_control_seq {
        return Err(StoreError::Corrupt(
            "mailbox acceptance sequence differs from its control".into(),
        ));
    }
    let mut entry = StoreAgentMessage::from_acceptance(acceptance, slot.cloned())?;
    if message_id != entry.message.message_id.as_str() {
        return Err(StoreError::Corrupt(
            "mailbox identity differs from its acceptance".into(),
        ));
    }
    entry.target = target;
    entry.wake_required = target == MessageTarget::NextTurn;
    entry.state = state;
    Ok(entry)
}

pub(super) fn ensure_changed(changed: usize, mismatch: &str) -> Result<()> {
    rsi_counters::observe!(Verification);
    if changed != 1 {
        return Err(StoreError::Corrupt(mismatch.into()));
    }
    Ok(())
}

pub(super) const fn mailbox_target(ready: bool) -> MessageTarget {
    if ready {
        MessageTarget::NextTurn
    } else {
        MessageTarget::NextStep
    }
}

pub(super) fn decode_message_source(bytes: &[u8]) -> Result<AgentMessageSourceKind> {
    Ok(match bytes {
        b"command" => AgentMessageSourceKind::Command,
        b"program" => AgentMessageSourceKind::Program,
        b"human" => AgentMessageSourceKind::Human,
        b"application" => AgentMessageSourceKind::Application,
        b"agent" => AgentMessageSourceKind::Agent,
        b"completion" => AgentMessageSourceKind::Completion,
        b"continuation" => AgentMessageSourceKind::Continuation,
        _ => {
            return Err(StoreError::Corrupt("invalid mailbox message source".into()));
        }
    })
}

fn admit_existing_header(
    transaction: &Transaction<'_>,
    id: &SessionId,
    blank: bool,
    header: Option<&SessionHeader>,
) -> Result<()> {
    rsi_counters::observe!(Verification);
    match (blank, header) {
        (false, None) => Ok(()),
        (true, Some(header)) if read_session_header_row(transaction, id)?.0 == *header => Ok(()),
        _ => Err(StoreError::Invalid(
            "creation Header differs from the reserved or published Session".into(),
        )),
    }
}

pub(super) fn insert_session(
    transaction: &Transaction<'_>,
    header: &SessionHeader,
    references: &super::reference_index::Writer<'_>,
) -> Result<()> {
    let header_json = references.header(header)?;
    let meta_json = SessionCatalogMeta::default().encode()?;
    transaction
        .execute(
            "INSERT INTO sessions
                (session_id, coordinates_key, created_at_ms, last_activity_ms,
                 header_json, meta_json, log_blob)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, X'')",
            params![
                header.session_id().as_str(),
                super::activity::coordinates_key(header.coordinates())?,
                sqlite_u64("session creation timestamp", header.created_at_ms())?,
                &header_json,
                &meta_json,
            ],
        )
        .map_err(sql_error)?;
    let Some(origin) = header.fork_origin() else {
        return Ok(());
    };
    let (parent, _) = read_session_header_row(transaction, origin.parent.session_id())?;
    rsi_agent_store_protocol::validate_agent_parent(header, &parent)?;
    let child_count = transaction
        .query_row(
            "SELECT COUNT(*) FROM store_records
             WHERE substr(record_key, 1, 3) = 'an:' AND json_extract(payload, '$.r') = ?1",
            [origin.root_session_id.as_str()],
            |row| row.get::<_, i64>(0),
        )
        .map_err(sql_error)?;
    rsi_counters::observe!(Budgets);
    if child_count.saturating_add(1)
        >= i64::try_from(rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES)
            .expect("Agent tree bound fits SQLite INTEGER")
    {
        return Err(StoreError::Invalid(
            "Agent tree exceeds its durable node bound".into(),
        ));
    }
    let path_json = encode_json("Agent path", &origin.path)?;
    let owner_json = encode_json(
        "execution owner",
        &header
            .execution_owner()
            .ok_or_else(|| StoreError::Invalid("child execution owner is absent".into()))?,
    )?;
    let node_record = AgentNodeRecord {
        r: origin.root_session_id.to_string(),
        p: origin.parent.session_id().to_string(),
        path: path_json.clone(),
        t: origin.task_name.clone(),
        o: owner_json,
    };
    let inserted = transaction
        .execute(
            "INSERT OR IGNORE INTO store_records (record_key, payload) VALUES (?1, ?2)",
            params![an_key(header.session_id().as_str()), node_record.encode()?],
        )
        .map_err(sql_error)?;
    if inserted == 1 {
        return Ok(());
    }
    let path_exists: bool = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM store_records
                WHERE substr(record_key, 1, 3) = 'an:'
                  AND json_extract(payload, '$.r') = ?1
                  AND json_extract(payload, '$.path') = ?2
             )",
            params![origin.root_session_id.as_str(), path_json],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    Err(StoreError::Invalid(if path_exists {
        "Agent tree path is already present".into()
    } else {
        "Agent task name is already present below its parent".into()
    }))
}

const DUPLICATE_MESSAGE: &str = "mailbox index repeats a message identity";

/// Nothing between adjacent acceptances can change the settled set or reservations.
fn admit_messages(
    connection: &Connection,
    session: &SessionId,
    root: &SessionId,
    index: &SessionIndex,
    controls: &[AgentControlRecord],
) -> Result<()> {
    rsi_counters::observe!(Verification);
    const WRONG_ROOT: &str = "Agent message root differs from its target Session root";
    let correct_root: bool = connection
        .prepare_cached(
            "SELECT COALESCE((SELECT json_extract(payload, '$.r') FROM store_records
                              WHERE record_key = 'an:' || ?1), ?1) = ?2",
        )
        .and_then(|mut statement| {
            statement.query_row(params![session.as_str(), root.as_str()], |row| row.get(0))
        })
        .map_err(sql_error)?;
    if !correct_root {
        return Err(StoreError::Invalid(WRONG_ROOT.into()));
    }
    let occupied = mailbox_slots(connection, session, true)?;
    let batch = controls.iter().map_while(|record| match record.body() {
        AgentControlRecordBody::MessageAccepted {
            root_session_id,
            message,
            ..
        } => Some((root_session_id, message.message_id.as_str())),
        _ => None,
    });
    for (offset, (target, _)) in batch.clone().enumerate() {
        if target != root {
            return Err(StoreError::Invalid(WRONG_ROOT.into()));
        }
        rsi_counters::observe!(Budgets);
        if occupied + offset >= rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES {
            return Err(StoreError::Invalid(
                "mailbox exceeds its pending-message bound".into(),
            ));
        }
    }
    if super::session_index_pages::find_settled_message(connection, session, index, |id| {
        batch.clone().any(|(_, candidate)| id == candidate)
    })?
    .is_some()
    {
        return Err(StoreError::Corrupt(DUPLICATE_MESSAGE.into()));
    }
    Ok(())
}

fn index_fact(
    transaction: &Transaction<'_>,
    session_id: &SessionId,
    index: &mut SessionIndex,
    fact: &SessionFact,
    acceptance: Option<u64>,
) -> Result<FactEntryMeta> {
    use rsi_agent_session_protocol::{LanguageAttemptStage, ModelEventPurpose};

    let bytes = u32::try_from(fact.encoded_len()).expect("bounded Fact logical byte count");
    let attempt = fact.body().language_attempt();
    if let Some(LanguageAttemptStage::Prepared(_, purpose, _)) = attempt.map(|a| a.stage) {
        match purpose {
            ModelEventPurpose::Conversation => index.conversation_intents.push(fact.seq()),
            ModelEventPurpose::ContextCompaction => index.compaction_intents.push(fact.seq()),
        }
    }
    let Some((role, turn_id)) = rsi_agent_store_protocol::store_fact_turn_role(fact.body()) else {
        validate_and_record_compaction_fact(transaction, session_id, index, fact)?;
        return Ok(FactEntryMeta(bytes, FactEntryMeta::NO_TURN, 0));
    };
    let turn_ord = match role {
        StoreFactTurnRole::Acceptance => {
            if super::session_index_pages::find_turn_anywhere(
                transaction,
                session_id,
                index,
                turn_id.as_str(),
            )?
            .is_some()
            {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            }
            let changed = transaction
                .execute(
                    "INSERT OR IGNORE INTO store_records (record_key, payload)
                     VALUES (?1, ?2)",
                    params![ot_key(session_id.as_str(), fact.seq()), turn_id.as_str()],
                )
                .map_err(sql_error)?;
            if changed != 1 {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            }
            let ord = index.next_turn_ord()?;
            index.turns.push(IndexedTurn {
                turn_id: turn_id.to_string(),
                accepted_seq: fact.seq(),
                terminal_seq: None,
                terminal_control_seq: None,
                model_effects: BTreeMap::new(),
                has_spilled_effects: false,
            });
            ord
        }
        StoreFactTurnRole::Terminal | StoreFactTurnRole::Event => {
            // Only a completed prefix can spill. Every open Turn is still hot.
            let page_count = index.page_count;
            let Some((ord, turn)) = index.find_turn_mut(turn_id.as_str()) else {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            };
            if turn.terminal_seq.is_some() || fact.seq() <= turn.accepted_seq {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            }
            if role == StoreFactTurnRole::Terminal {
                let changed = transaction
                    .execute(
                        "DELETE FROM store_records WHERE record_key = ?1 AND payload = ?2",
                        params![
                            ot_key(session_id.as_str(), turn.accepted_seq),
                            turn_id.as_str()
                        ],
                    )
                    .map_err(sql_error)?;
                if changed != 1 {
                    return Err(StoreError::Corrupt(role.rejected_message().into()));
                }
                turn.terminal_seq = Some(fact.seq());
            } else if let Some(attempt) = attempt {
                let bit = session_log::model_effect_bit(attempt.stage);
                let effect_id = attempt.effect.as_str();
                if super::session_index_pages::turn_contains_model_effect(
                    transaction,
                    session_id,
                    page_count,
                    ord,
                    turn,
                    effect_id,
                    bit,
                )? {
                    return Err(StoreError::Invalid(
                        "duplicate model effect coordinate".into(),
                    ));
                }
                *turn.model_effects.entry(effect_id.to_owned()).or_insert(0) |= bit;
            }
            u32::try_from(ord).expect("bounded turn ordinal")
        }
    };
    Ok(FactEntryMeta(bytes, turn_ord, acceptance.unwrap_or(0)))
}

pub(super) fn append_facts(
    root: &Path,
    transaction: &Transaction<'_>,
    batch: &AppendBatch,
    references: &super::reference_index::Writer<'_>,
    journal: &mut session_log::LogRollbackJournal,
) -> Result<u64> {
    let durable_seq = batch
        .facts
        .last()
        .expect("validated append is nonempty")
        .seq();
    let mut state = admit_session_append(
        transaction,
        &batch.session_id,
        batch.expected_seq,
        None,
        batch.header.as_ref(),
        journal.active.take(),
        references,
    )?;
    let mut records = Vec::with_capacity(batch.facts.len());

    let mut activity = rsi_agent_store_protocol::ActivityProjection::default();
    for fact in &batch.facts {
        let meta = index_fact(transaction, &batch.session_id, &mut state.index, fact, None)?;
        activity.observe_fact(fact);
        if state.meta.t.is_none() {
            state.meta.t = rsi_agent_store_protocol::prompt_title(fact.body());
        }
        references.fact(fact)?;
        let json = session_log::fact_line(fact, None)?;
        records.push(RawLogRecord::fact(fact.seq(), meta, json));
    }

    state.meta.fs = durable_seq;
    let pending_write = session_log::stage_session_log(
        transaction,
        &batch.session_id,
        state,
        records,
        Some(journal),
        activity.latest(),
    )?;
    if let Some(write) = pending_write {
        write.flush_to_disk(root, journal)?;
    }
    Ok(durable_seq)
}
