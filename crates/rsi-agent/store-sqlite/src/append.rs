use super::catalog_records::{
    AP_PREFIX, ActiveActivationRecord, AgentNodeRecord, MAXIMUM_RECORD_PAYLOAD_BYTES, OT_PREFIX,
    PM_PREFIX, PendingMessageRecord, SessionCatalogMeta, aa_key, an_key, encode_log_blob, ot_key,
    pm_key, session_prefix_bounds,
};
use super::session_log::{
    self, FactEntryMeta, IndexedCommandFact, IndexedTurn, RawLogRecord, SessionIndex,
    SessionLogState, SettledMessageEntry,
};
use super::{
    ActivationId, AgentControlRecord, AgentControlRecordBody, AgentMessage, AgentMessageSource,
    AppendBatch, AtomicAgentCommit, AtomicSessionAppend, Connection, MAXIMUM_SESSION_FACT_BYTES,
    MAXIMUM_STORE_MAILBOX_PAGE_BYTES, MessageDiscardReason, MessageId, MessageTarget,
    OptionalExtension, Path, Result, SessionFact, SessionFactBody, SessionHeader, SessionId,
    StepId, StoreAgentMessage, StoreAgentMessageState, StoreAgentSubtreeSnapshot, StoreError,
    StoreFactTurnRole, StoreSessionWatermarks, Transaction, TurnId, encode_json, optional_text,
    params, read_session_header_row, sql_error, sqlite_u64, validate_message_claim_fact,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

fn read_active_activation(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<Option<ActiveActivationRecord>> {
    let key = aa_key(session_id.as_str());
    connection
        .query_row(
            "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records WHERE record_key = ?1",
            params![
                &key,
                i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded activation")
            ],
            |row| optional_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES),
        )
        .optional()
        .map_err(sql_error)?
        .map(|raw| ActiveActivationRecord::decode(raw.as_deref()))
        .transpose()
}

fn write_active_activation(
    connection: &Connection,
    session_id: &SessionId,
    record: &ActiveActivationRecord,
) -> Result<()> {
    connection
        .execute(
            "INSERT INTO store_records (record_key, payload) VALUES (?1, ?2)
             ON CONFLICT(record_key) DO UPDATE SET payload = excluded.payload",
            params![aa_key(session_id.as_str()), record.encode()?],
        )
        .map_err(sql_error)?;
    Ok(())
}

pub(super) fn validate_sqlite_activation_guards(
    transaction: &Transaction<'_>,
    commit: &AtomicAgentCommit,
) -> Result<()> {
    for guard in &commit.required_active_activations {
        let matches = read_active_activation(transaction, &guard.session_id)?
            .is_some_and(|rec| rec.a == guard.activation_id.as_str());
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
) -> Result<Option<StoreAgentSubtreeSnapshot>> {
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
        return Ok(Some(snapshot));
    }
    Ok(None)
}

fn validate_and_record_model_effect_and_intent(
    transaction: &Transaction<'_>,
    session_id: &SessionId,
    index: &mut SessionIndex,
    seen_unopened: &mut BTreeSet<(String, String, u8)>,
    fact: &SessionFact,
) -> Result<()> {
    if let Some((bit, effect_id)) = session_log::model_effect_bit(fact.body())
        && let Some(turn_id) = fact.body().turn_id()
    {
        if let Some((global_ord, turn)) = index.find_turn(turn_id.as_str()) {
            if super::session_index_pages::turn_contains_model_effect(
                transaction,
                session_id,
                index,
                global_ord,
                turn,
                effect_id,
                bit,
            )? {
                return Err(StoreError::Invalid(
                    "duplicate model effect coordinate".into(),
                ));
            }
            let (_, turn_mut) = index
                .find_turn_mut(turn_id.as_str())
                .expect("located hot turn");
            *turn_mut
                .model_effects
                .entry(effect_id.to_owned())
                .or_insert(0) |= bit;
        } else if let Some((global_ord, turn)) = super::session_index_pages::find_turn_anywhere(
            transaction,
            session_id,
            index,
            turn_id.as_str(),
        )? {
            if super::session_index_pages::turn_contains_model_effect(
                transaction,
                session_id,
                index,
                global_ord,
                &turn,
                effect_id,
                bit,
            )? || !seen_unopened.insert((turn_id.to_string(), effect_id.to_owned(), bit))
            {
                return Err(StoreError::Invalid(
                    "duplicate model effect coordinate".into(),
                ));
            }
        } else if !seen_unopened.insert((turn_id.to_string(), effect_id.to_owned(), bit)) {
            return Err(StoreError::Invalid(
                "duplicate model effect coordinate".into(),
            ));
        }
    }
    match session_log::intent_purpose(fact.body()) {
        Some("conversation") => index.conversation_intents.push(fact.seq()),
        Some("context_compaction") => index.compaction_intents.push(fact.seq()),
        _ => {}
    }
    Ok(())
}

fn validate_and_record_compaction_fact(
    transaction: &Transaction<'_>,
    session_id: &SessionId,
    index: &mut SessionIndex,
    fact: &SessionFact,
) -> Result<()> {
    let SessionFactBody::ManualCompaction {
        command_id,
        effect_id,
        event,
    } = fact.body()
    else {
        return Ok(());
    };
    let stage = event.stage();
    if super::session_index_pages::command_stage_exists(
        transaction,
        session_id,
        index,
        command_id.as_str(),
        stage,
    )? {
        return Err(StoreError::Invalid("duplicate command effect stage".into()));
    }
    let valid = if let Some(pred_stage) = event.predecessor() {
        index.command_facts.iter().any(|entry| {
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
    references: &super::reference_index::Writer<'_>,
) -> Result<SessionLogState> {
    let existing =
        session_log::query_session_log_state(transaction, session_id, false, |fact, control| {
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
        })?;
    match (existing, header) {
        (None, Some(header)) => {
            insert_session(transaction, header, references)?;
            Ok(SessionLogState {
                meta: SessionCatalogMeta::default(),
                needs_prompt_title: true,
                durable_seq: 0,
                control_seq: 0,
                log_bytes: 0,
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

enum StagedFactBody<'a> {
    Encoded(Vec<u8>),
    InlineClaim(&'a SessionFact),
}

#[allow(clippy::too_many_lines)]
pub(super) fn apply_atomic_sqlite_append(
    root: &Path,
    transaction: &Transaction<'_>,
    append: AtomicSessionAppend,
    journal: &mut session_log::LogRollbackJournal,
) -> Result<StoreSessionWatermarks> {
    let references = super::reference_index::Writer::new(transaction, &append.session_id)?;
    let mut state = admit_session_append(
        transaction,
        &append.session_id,
        append.expected_fact_seq,
        Some(append.expected_control_seq),
        append.header.as_ref(),
        &references,
    )?;
    let suffix = append.fact_suffix()?;
    let durable_fact_seq = suffix.last().map_or(
        append.expected_fact_seq,
        rsi_agent_store_protocol::StoreFactAppend::seq,
    );
    let mut resolved_claims = BTreeMap::new();
    let mut domain_facts = if append.has_referenced_claims() {
        rsi_agent_store_protocol::StoreDomainFactCheck::new(&append.controls)
    } else {
        None
    };

    let mut seen_unopened_effects = BTreeSet::new();
    let mut pending_facts = Vec::with_capacity(suffix.len());

    let mut prompt_title = None;
    for item in suffix {
        let materialized;
        let (fact, acceptance) = match item {
            rsi_agent_store_protocol::StoreFactAppend::Inline(fact) => (fact.as_ref(), None),
            rsi_agent_store_protocol::StoreFactAppend::Claimed(ref claim) => {
                let entry = read_pending_message_in_state(
                    root,
                    transaction,
                    &append.session_id,
                    &state,
                    &[],
                    claim.message_id,
                )?
                .ok_or_else(|| {
                    if message_exists_in_state(
                        transaction,
                        &append.session_id,
                        &state.index,
                        claim.message_id,
                    )
                    .unwrap_or(false)
                    {
                        StoreError::Corrupt("claim acceptance is not pending".into())
                    } else {
                        StoreError::Corrupt(
                            "canonical mailbox control has no indexed message".into(),
                        )
                    }
                })?;
                entry.validate_claim_turn(claim.turn_id)?;
                let acceptance = entry.accepted_control_seq;
                materialized = claim.materialize(entry.message)?;
                resolved_claims.insert(claim.seq, acceptance);
                (&materialized, Some(acceptance))
            }
        };

        validate_and_record_model_effect_and_intent(
            transaction,
            &append.session_id,
            &mut state.index,
            &mut seen_unopened_effects,
            fact,
        )?;
        validate_and_record_compaction_fact(
            transaction,
            &append.session_id,
            &mut state.index,
            fact,
        )?;
        if state.needs_prompt_title && prompt_title.is_none() {
            prompt_title = rsi_agent_store_protocol::prompt_title(fact.body());
        }
        references.fact(fact)?;

        let body = match item {
            rsi_agent_store_protocol::StoreFactAppend::Inline(caller)
                if matches!(fact.body(), SessionFactBody::InputMessageClaimed { .. }) =>
            {
                StagedFactBody::InlineClaim(caller)
            }
            _ => StagedFactBody::Encoded(session_log::fact_line(fact, acceptance)?),
        };

        let turn_ord = update_turn_index(transaction, &append.session_id, &mut state.index, fact)?;

        if let Some(domain_facts) = &mut domain_facts {
            domain_facts.push(fact)?;
        }
        let logical_bytes =
            u32::try_from(fact.encoded_len()).expect("bounded Fact logical byte count");
        pending_facts.push((
            fact.seq(),
            FactEntryMeta(logical_bytes, turn_ord, acceptance.unwrap_or(0)),
            body,
        ));
    }
    if let Some(domain_facts) = domain_facts {
        domain_facts.finish()?;
    }

    let minimum_claimed_fact_seq = append
        .expected_fact_seq
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Fact sequence is exhausted".into()))?;

    let mut claimed_acceptances = Vec::new();
    let mut directory_change = None;
    let mut settled_seq = None;
    let mut inbox_paused_update: Option<bool> = None;

    for (index, record) in append.controls.iter().enumerate() {
        let staged = &append.controls[..index];
        match record.body() {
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
        if let AgentControlRecordBody::MessageDiscarded { message_id, .. } = record.body()
            && let Some(AgentControlRecordBody::QueueMutationRecorded { receipt }) =
                append.controls.get(index + 1).map(AgentControlRecord::body)
            && receipt.outcome == rsi_agent_session_protocol::QueueMutationOutcome::Withdrawn
        {
            let predecessor = read_message_in_state(
                root,
                transaction,
                &append.session_id,
                &state,
                staged,
                message_id,
            )?
            .ok_or_else(|| {
                StoreError::Corrupt("canonical mailbox control has no indexed message".into())
            })?;
            rsi_agent_store_protocol::validate_queue_withdrawal(&predecessor, receipt)?;
        }
        if let AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } = record.body() {
            let predecessor = read_message_in_state(
                root,
                transaction,
                &append.session_id,
                &state,
                staged,
                predecessor_id,
            )?
            .ok_or_else(|| {
                StoreError::Corrupt("canonical mailbox control has no indexed message".into())
            })?;
            rsi_agent_store_protocol::validate_queue_successor(
                &predecessor,
                record,
                &append.controls[index + 1],
                &append.controls[index + 2],
            )?;
        }
        references.control(record)?;
        if let Some(claim) = (ControlIndexer {
            root,
            transaction,
            session_id: &append.session_id,
            state: &mut state,
            control_staged: staged,
            facts: &append.facts,
            resolved_claims: &resolved_claims,
            minimum_claimed_fact_seq,
            after_fact_seq: durable_fact_seq,
            record,
        })
        .insert()?
        {
            claimed_acceptances.push(claim);
        }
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

    claimed_acceptances.sort_unstable_by_key(|&(seq, _)| seq);
    let mut all_records = Vec::with_capacity(pending_facts.len() + append.controls.len());
    for (seq, mut meta, body) in pending_facts {
        let line = match body {
            StagedFactBody::Encoded(json) => json,
            StagedFactBody::InlineClaim(fact) => {
                let acceptance = claimed_acceptances
                    .binary_search_by_key(&seq, |&(seq, _)| seq)
                    .ok()
                    .map(|idx| claimed_acceptances[idx].1);
                meta.2 = acceptance.unwrap_or(0);
                session_log::fact_line(fact, acceptance)?
            }
        };
        all_records.push(RawLogRecord::fact(seq, meta, line));
    }
    for record in &append.controls {
        all_records.push(RawLogRecord::control(record, durable_fact_seq)?);
    }

    let pending_write = session_log::append_records_to_state(
        transaction,
        &append.session_id,
        &mut state,
        all_records,
        false,
    )?;

    let durable_control_seq = append
        .controls
        .last()
        .map_or(append.expected_control_seq, AgentControlRecord::seq);
    let encoded_index = super::session_index_pages::spill_and_encode_session_index(
        transaction,
        &append.session_id,
        &mut state.index,
    )?;
    let mut meta = state.meta;
    if meta.fs != append.expected_fact_seq || meta.cs != append.expected_control_seq {
        return Err(StoreError::Corrupt(
            "SQLite lost an atomic Agent commit predicate".into(),
        ));
    }
    meta.fs = durable_fact_seq;
    meta.cs = durable_control_seq;
    meta.lb = state.log_bytes;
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
    if meta.t.is_none()
        && let Some(title) = prompt_title
    {
        meta.t = Some(title);
    }
    let encoded_meta = meta.encode()?;
    let log_blob = encode_log_blob(state.tail_frame.as_deref(), &encoded_index)?;

    let changed = transaction
        .execute(
            "UPDATE sessions
             SET meta_json = ?1,
                 log_blob = ?2
             WHERE session_id = ?3",
            params![encoded_meta, log_blob, append.session_id.as_str()],
        )
        .map_err(sql_error)?;
    if changed != 1 {
        return Err(StoreError::Corrupt(
            "SQLite lost an atomic Agent commit predicate".into(),
        ));
    }
    super::activity::advance_activity(
        transaction,
        &append.session_id,
        rsi_agent_store_protocol::appended_activity(
            append.header.as_ref(),
            &append.facts,
            &append.controls,
        ),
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

struct ControlIndexer<'a, 'connection> {
    root: &'a Path,
    transaction: &'a Transaction<'connection>,
    session_id: &'a SessionId,
    state: &'a mut SessionLogState,
    control_staged: &'a [AgentControlRecord],
    facts: &'a [std::sync::Arc<SessionFact>],
    resolved_claims: &'a BTreeMap<u64, u64>,
    minimum_claimed_fact_seq: u64,
    after_fact_seq: u64,
    record: &'a AgentControlRecord,
}

impl ControlIndexer<'_, '_> {
    #[allow(clippy::too_many_lines)]
    fn insert(&mut self) -> Result<Option<(u64, u64)>> {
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
            AgentControlRecordBody::WorkspaceChangesRecorded { .. } => Ok(()),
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
            AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } => {
                self.insert_message_discarded(predecessor_id, MessageDiscardReason::Replaced)
            }
            AgentControlRecordBody::QueueMutationRecorded { receipt } => super::queue::insert(
                self.transaction,
                self.session_id,
                &mut self.state.index,
                receipt,
            ),
            AgentControlRecordBody::ProgramCompletionReserved {
                activation_id,
                run_id,
                ordinal,
            } => {
                let (header, _) = read_session_header_row(self.transaction, self.session_id)?;
                rsi_agent_store_protocol::validate_program_completion_sink(
                    &header, run_id, *ordinal,
                )?;
                let mut active = read_active_activation(self.transaction, self.session_id)?
                    .ok_or_else(|| {
                        StoreError::Corrupt("program sink is already reserved or mismatched".into())
                    })?;
                if active.a != activation_id.as_str() || active.rb.is_some() || active.prog {
                    return Err(StoreError::Corrupt(
                        "program sink is already reserved or mismatched".into(),
                    ));
                }
                active.prog = true;
                write_active_activation(self.transaction, self.session_id, &active)?;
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
            AgentControlRecordBody::InboxPaused | AgentControlRecordBody::InboxResumed => Ok(()),
            AgentControlRecordBody::TurnBoundaryRecorded { .. } => Ok(()),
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
                activation_id,
                turn_id,
                step_id,
                claimed_fact_seq,
            } => {
                return self
                    .insert_message_claimed(
                        message_id,
                        activation_id,
                        turn_id,
                        step_id,
                        *claimed_fact_seq,
                    )
                    .map(Some);
            }
            AgentControlRecordBody::MessageDiscarded { message_id, reason } => {
                self.insert_message_discarded(message_id, *reason)
            }
            AgentControlRecordBody::ActivationStarted {
                activation_id,
                parent_session_id,
                root_session_id,
                path,
            } => {
                let (header, _) = read_session_header_row(self.transaction, self.session_id)?;
                rsi_agent_store_protocol::validate_activation_lineage(
                    &header,
                    root_session_id,
                    parent_session_id.as_ref(),
                    path,
                )?;
                self.insert_activation_started(activation_id, parent_session_id.as_ref())
            }
            AgentControlRecordBody::ActivationWaitingForDescendants { activation_id } => {
                self.insert_activation_waiting(activation_id)
            }
            AgentControlRecordBody::CompletionReserved {
                activation_id,
                parent_session_id,
                maximum_bytes,
            } => self.insert_completion_reserved(activation_id, parent_session_id, *maximum_bytes),
            AgentControlRecordBody::ActivationSettled { activation_id, .. } => {
                self.insert_activation_settled(activation_id)?;
                self.state
                    .index
                    .activation_controls
                    .entry(activation_id.as_str().to_owned())
                    .or_default()
                    .push(self.record.seq());
                Ok(())
            }
            AgentControlRecordBody::WaitParked {
                activation_id,
                turn_id,
                ..
            } => self.insert_wait_parked(activation_id, turn_id),
            AgentControlRecordBody::WaitResumed {
                activation_id,
                turn_id,
                ..
            } => self.insert_wait_resumed(activation_id, turn_id),
        }
        .map(|()| None)
    }

    #[allow(clippy::too_many_lines)]
    fn insert_message_accepted(
        &self,
        message: &AgentMessage,
        root_session_id: &SessionId,
        target: MessageTarget,
        delivery: rsi_agent_session_protocol::MessageDelivery,
        bound_turn_id: Option<&TurnId>,
    ) -> Result<()> {
        let expected_root = derived_session_root(self.transaction, self.session_id)?;
        if let Some(bound) = bound_turn_id {
            let active = read_active_activation(self.transaction, self.session_id)?.is_some_and(
                |rec| {
                    rec.t.as_deref() == Some(bound.as_str())
                        && matches!(rec.ph.as_str(), "running" | "parked")
                },
            );
            if !active {
                return Err(StoreError::Invalid(
                    "steering binding requires the current activation Turn".into(),
                ));
            }
        }
        if root_session_id != &expected_root {
            return Err(StoreError::Invalid(
                "Agent message root differs from its target Session root".into(),
            ));
        }
        if message_exists_in_state(
            self.transaction,
            self.session_id,
            &self.state.index,
            &message.message_id,
        )? {
            return Err(StoreError::Corrupt(
                "mailbox index repeats a message identity".into(),
            ));
        }
        let (pm_lower, pm_upper) = session_prefix_bounds(PM_PREFIX, self.session_id.as_str());
        let pending = self
            .transaction
            .query_row(
                "SELECT COUNT(*) FROM store_records WHERE record_key >= ?1 AND record_key < ?2",
                params![&pm_lower, &pm_upper],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql_error)?;
        let (ap_lower, ap_upper) = session_prefix_bounds(AP_PREFIX, self.session_id.as_str());
        let reservations = self
            .transaction
            .query_row(
                "SELECT (SELECT COUNT(*) FROM store_records WHERE substr(record_key, 1, 3) = 'aa:' AND json_extract(payload, '$.p') = ?1 AND json_extract(payload, '$.rb') IS NOT NULL)
                      + (SELECT COUNT(*) FROM store_records WHERE record_key >= ?2 AND record_key < ?3)",
                params![self.session_id.as_str(), &ap_lower, &ap_upper],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql_error)?;
        if pending.saturating_add(reservations)
            >= i64::try_from(rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES)
                .expect("pending-message bound fits SQLite INTEGER")
        {
            return Err(StoreError::Invalid(
                "mailbox exceeds its pending-message bound".into(),
            ));
        }
        let slot = super::queue::acceptance_slot(
            self.root,
            self.transaction,
            self.session_id,
            self.state,
            self.control_staged,
            self.record,
        )?;
        let command_key = match &message.source {
            AgentMessageSource::Command { source } => Some(format!(
                "{}:{}",
                source.request_id.as_str(),
                source.invocation_sha256
            )),
            _ => None,
        };
        let ready = target == MessageTarget::NextTurn;
        let record = PendingMessageRecord {
            s: self.session_id.to_string(),
            m: message.message_id.to_string(),
            ac: self.record.seq(),
            r: root_session_id.to_string(),
            src: message_source_name(&message.source).to_owned(),
            cmd: command_key,
            rc: ready.then_some(slot.control_seq),
            rt: ready.then_some(slot.timestamp_ms),
            d: message_delivery_name(delivery).to_owned(),
            bt: bound_turn_id.map(ToString::to_string),
            at: self.record.timestamp_ms(),
            qs: slot.id.to_string(),
            qt: slot.timestamp_ms,
            qc: slot.control_seq,
            o: message.options != rsi_agent_session_protocol::MessageOptions::default(),
        };
        self.transaction
            .execute(
                "INSERT INTO store_records (record_key, payload) VALUES (?1, ?2)",
                params![
                    pm_key(self.session_id.as_str(), message.message_id.as_str()),
                    record.encode()?,
                ],
            )
            .map_err(sql_error)?;
        Ok(())
    }

    fn insert_message_promoted(&self, message_id: &MessageId) -> Result<()> {
        let entry = read_pending_message_in_state(
            self.root,
            self.transaction,
            self.session_id,
            self.state,
            self.control_staged,
            message_id,
        )?
        .ok_or_else(|| {
            StoreError::Corrupt(
                "mailbox promotion requires eligible pending next-Step input".into(),
            )
        })?;
        let (timestamp_ms, control_seq) =
            entry.promotion_order(self.record.timestamp_ms(), self.record.seq());
        if entry.target != MessageTarget::NextStep || !entry.permits_promotion() {
            return Err(StoreError::Corrupt(
                "mailbox promotion requires eligible pending next-Step input".into(),
            ));
        }
        let key = pm_key(self.session_id.as_str(), message_id.as_str());
        let raw = self
            .transaction
            .query_row(
                "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
                 FROM store_records WHERE record_key = ?1",
                params![
                    &key,
                    i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded pending message")
                ],
                |row| optional_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| {
                StoreError::Corrupt("message promotion disagrees with the mailbox index".into())
            })?;
        let mut record = PendingMessageRecord::decode(raw.as_deref())?;
        if record.rc.is_some() {
            return Err(StoreError::Corrupt(
                "message promotion disagrees with the mailbox index".into(),
            ));
        }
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
        activation_id: &ActivationId,
        turn_id: &TurnId,
        step_id: &StepId,
        claimed_fact_seq: u64,
    ) -> Result<(u64, u64)> {
        let pending_row = read_pending_row(self.transaction, self.session_id, message_id)?
            .ok_or_else(|| {
                StoreError::Corrupt("mailbox claim has no pending indexed message".into())
            })?;
        let accepted_control_seq =
            if let Some(acceptance) = self.resolved_claims.get(&claimed_fact_seq) {
                *acceptance
            } else {
                let entry = decode_pending_message_from_row(
                    self.root,
                    self.transaction,
                    self.session_id,
                    self.state,
                    self.control_staged,
                    &pending_row,
                )?;
                entry.validate_claim_turn(turn_id)?;
                let message = entry.message;
                let fact = self
                    .facts
                    .binary_search_by_key(&claimed_fact_seq, |fact| fact.seq())
                    .ok()
                    .map(|index| self.facts[index].as_ref());
                validate_message_claim_fact(
                    &message,
                    turn_id,
                    step_id,
                    self.minimum_claimed_fact_seq,
                    fact,
                )?;
                entry.accepted_control_seq
            };
        let changed = self
            .transaction
            .execute(
                "DELETE FROM store_records WHERE record_key = ?1",
                [pm_key(self.session_id.as_str(), message_id.as_str())],
            )
            .map_err(sql_error)?;
        ensure_changed(changed, "message claim disagrees with the mailbox index")?;
        self.state
            .index
            .settled_messages
            .push(pending_row.into_settled(self.record.seq(), None));
        let mut active =
            read_active_activation(self.transaction, self.session_id)?.ok_or_else(|| {
                StoreError::Corrupt("message claim disagrees with its active activation".into())
            })?;
        if active.a != activation_id.as_str()
            || active.t.as_deref().is_some_and(|t| t != turn_id.as_str())
        {
            return Err(StoreError::Corrupt(
                "message claim disagrees with its active activation".into(),
            ));
        }
        active.t = Some(turn_id.to_string());
        write_active_activation(self.transaction, self.session_id, &active)?;
        Ok((claimed_fact_seq, accepted_control_seq))
    }

    fn insert_message_discarded(
        &mut self,
        message_id: &MessageId,
        reason: MessageDiscardReason,
    ) -> Result<()> {
        let pending_row = read_pending_row(self.transaction, self.session_id, message_id)?
            .ok_or_else(|| {
                StoreError::Corrupt("message discard disagrees with the mailbox index".into())
            })?;
        let changed = self
            .transaction
            .execute(
                "DELETE FROM store_records WHERE record_key = ?1",
                [pm_key(self.session_id.as_str(), message_id.as_str())],
            )
            .map_err(sql_error)?;
        ensure_changed(changed, "message discard disagrees with the mailbox index")?;
        self.state
            .index
            .settled_messages
            .push(pending_row.into_settled(self.record.seq(), Some(reason)));
        Ok(())
    }

    fn insert_activation_started(
        &self,
        activation_id: &ActivationId,
        parent_session_id: Option<&SessionId>,
    ) -> Result<()> {
        let active = self
            .transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = ?1)",
                [aa_key(self.session_id.as_str())],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?;
        if active {
            return Err(StoreError::Corrupt(
                "activation start follows an unsettled activation".into(),
            ));
        }
        write_active_activation(
            self.transaction,
            self.session_id,
            &ActiveActivationRecord {
                a: activation_id.to_string(),
                p: parent_session_id.map(ToString::to_string),
                t: None,
                ph: "running".into(),
                rb: None,
                prog: false,
            },
        )
    }

    fn insert_activation_waiting(&self, activation_id: &ActivationId) -> Result<()> {
        let mut active =
            read_active_activation(self.transaction, self.session_id)?.ok_or_else(|| {
                StoreError::Corrupt("activation wait does not match a running activation".into())
            })?;
        if active.a != activation_id.as_str() || active.ph != "running" {
            return Err(StoreError::Corrupt(
                "activation wait does not match a running activation".into(),
            ));
        }
        active.ph = "waiting".into();
        write_active_activation(self.transaction, self.session_id, &active)
    }

    fn insert_completion_reserved(
        &self,
        activation_id: &ActivationId,
        parent_session_id: &SessionId,
        maximum_bytes: u64,
    ) -> Result<()> {
        let (pm_lower, pm_upper) = session_prefix_bounds(PM_PREFIX, parent_session_id.as_str());
        let (ap_lower, ap_upper) = session_prefix_bounds(AP_PREFIX, parent_session_id.as_str());
        let occupied = self
            .transaction
            .query_row(
                "SELECT
                    (SELECT COUNT(*) FROM store_records WHERE record_key >= ?1 AND record_key < ?2) +
                    (SELECT COUNT(*) FROM store_records WHERE substr(record_key, 1, 3) = 'aa:' AND json_extract(payload, '$.p') = ?3 AND json_extract(payload, '$.rb') IS NOT NULL) +
                    (SELECT COUNT(*) FROM store_records WHERE record_key >= ?4 AND record_key < ?5)",
                params![&pm_lower, &pm_upper, parent_session_id.as_str(), &ap_lower, &ap_upper],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql_error)?;
        if occupied
            >= i64::try_from(rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES)
                .expect("pending-message bound fits SQLite INTEGER")
        {
            return Err(StoreError::Invalid(
                "parent mailbox has no completion-reservation capacity".into(),
            ));
        }
        let mut active =
            read_active_activation(self.transaction, self.session_id)?.ok_or_else(|| {
                StoreError::Corrupt("completion reservation disagrees with its active child".into())
            })?;
        if active.a != activation_id.as_str()
            || active.p.as_deref() != Some(parent_session_id.as_str())
            || active.rb.is_some()
            || active.prog
            || maximum_bytes == 0
        {
            return Err(StoreError::Corrupt(
                "completion reservation disagrees with its active child".into(),
            ));
        }
        active.rb = Some(maximum_bytes);
        write_active_activation(self.transaction, self.session_id, &active)
    }

    fn insert_activation_settled(&self, activation_id: &ActivationId) -> Result<()> {
        let active =
            read_active_activation(self.transaction, self.session_id)?.ok_or_else(|| {
                StoreError::Corrupt(
                    "activation settlement disagrees with its active reservation".into(),
                )
            })?;
        if active.a != activation_id.as_str() {
            return Err(StoreError::Corrupt(
                "activation settlement disagrees with its active reservation".into(),
            ));
        }
        let allowed = active.p.is_none() || active.rb.is_some() || active.prog || {
            let node_key = an_key(self.session_id.as_str());
            self.transaction
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM store_records
                        WHERE record_key = ?1
                          AND json_extract(json_extract(payload, '$.o'), '$.kind') = 'plugin'
                     )",
                    [&node_key],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql_error)?
        };
        if !allowed {
            return Err(StoreError::Corrupt(
                "activation settlement disagrees with its active reservation".into(),
            ));
        }
        let changed = self
            .transaction
            .execute(
                "DELETE FROM store_records WHERE record_key = ?1",
                [aa_key(self.session_id.as_str())],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "activation settlement disagrees with its active reservation",
        )
    }

    fn insert_wait_parked(&self, activation_id: &ActivationId, turn_id: &TurnId) -> Result<()> {
        let mut active =
            read_active_activation(self.transaction, self.session_id)?.ok_or_else(|| {
                StoreError::Corrupt("parked wait disagrees with its running activation".into())
            })?;
        if active.a != activation_id.as_str()
            || active.t.as_deref() != Some(turn_id.as_str())
            || active.ph != "running"
        {
            return Err(StoreError::Corrupt(
                "parked wait disagrees with its running activation".into(),
            ));
        }
        active.ph = "parked".into();
        write_active_activation(self.transaction, self.session_id, &active)
    }

    fn insert_wait_resumed(&self, activation_id: &ActivationId, turn_id: &TurnId) -> Result<()> {
        let mut active =
            read_active_activation(self.transaction, self.session_id)?.ok_or_else(|| {
                StoreError::Corrupt("resumed wait disagrees with its parked activation".into())
            })?;
        if active.a != activation_id.as_str()
            || active.t.as_deref() != Some(turn_id.as_str())
            || active.ph != "parked"
        {
            return Err(StoreError::Corrupt(
                "resumed wait disagrees with its parked activation".into(),
            ));
        }
        active.ph = "running".into();
        write_active_activation(self.transaction, self.session_id, &active)
    }
}

pub(super) struct PendingRowData {
    pub message_id: String,
    pub accepted_control_seq: u64,
    pub accepted_timestamp_ms: u64,
    pub delivery: String,
    pub bound_turn_id: Option<String>,
    pub queue_slot_id: String,
    pub queue_timestamp_ms: u64,
    pub queue_control_seq: u64,
    pub root_session_id: String,
    pub message_source: String,
    pub has_turn_options: bool,
    pub target: MessageTarget,
}

impl PendingRowData {
    fn into_settled(
        self,
        settled_control_seq: u64,
        discarded_reason: Option<MessageDiscardReason>,
    ) -> SettledMessageEntry {
        SettledMessageEntry {
            message_id: self.message_id,
            accepted_control_seq: self.accepted_control_seq,
            accepted_timestamp_ms: self.accepted_timestamp_ms,
            delivery: self.delivery,
            bound_turn_id: self.bound_turn_id,
            queue_slot_id: self.queue_slot_id,
            queue_timestamp_ms: self.queue_timestamp_ms,
            queue_control_seq: self.queue_control_seq,
            root_session_id: self.root_session_id,
            message_source: self.message_source,
            has_turn_options: self.has_turn_options,
            target: self.target,
            settled_control_seq,
            discarded_reason,
        }
    }
}

pub(super) fn read_pending_row_from_record(record: PendingMessageRecord) -> PendingRowData {
    PendingRowData {
        message_id: record.m,
        accepted_control_seq: record.ac,
        accepted_timestamp_ms: record.at,
        delivery: record.d,
        bound_turn_id: record.bt,
        queue_slot_id: record.qs,
        queue_timestamp_ms: record.qt,
        queue_control_seq: record.qc,
        root_session_id: record.r,
        message_source: record.src,
        has_turn_options: record.o,
        target: mailbox_target(record.rc.is_some()),
    }
}

pub(super) fn read_pending_row_from_sql(row: &rusqlite::Row<'_>) -> Result<PendingRowData> {
    let raw = optional_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES).map_err(sql_error)?;
    let record = PendingMessageRecord::decode(raw.as_deref())?;
    Ok(read_pending_row_from_record(record))
}

pub(super) const PENDING_MESSAGE_PAYLOAD_EXPR: &str =
    "CASE WHEN octet_length(payload) <= 16384 THEN payload END";

pub(super) fn read_pending_row(
    connection: &Connection,
    session_id: &SessionId,
    message_id: &MessageId,
) -> Result<Option<PendingRowData>> {
    let key = pm_key(session_id.as_str(), message_id.as_str());
    let mut stmt = connection
        .prepare_cached(&format!(
            "SELECT {PENDING_MESSAGE_PAYLOAD_EXPR} FROM store_records WHERE record_key = ?1"
        ))
        .map_err(sql_error)?;
    let mut rows = stmt.query([&key]).map_err(sql_error)?;
    rows.next()
        .map_err(sql_error)?
        .map(read_pending_row_from_sql)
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
    Ok(super::session_index_pages::find_settled_message(
        connection,
        session_id,
        index,
        message_id.as_str(),
    )?
    .is_some())
}

pub(super) fn read_control_from_state_or_staged<'a>(
    root: &Path,
    connection: &Connection,
    session: &SessionId,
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
    session_log::read_control(root, connection, session, state, target_seq, maximum).map(Cow::Owned)
}

pub(super) fn decode_pending_message_from_row(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    staged: &[AgentControlRecord],
    row: &PendingRowData,
) -> Result<StoreAgentMessage> {
    let acceptance = read_control_from_state_or_staged(
        root,
        connection,
        session_id,
        state,
        staged,
        row.accepted_control_seq,
        MAXIMUM_SESSION_FACT_BYTES,
    )?;
    build_store_agent_message(
        acceptance.into_owned(),
        &row.message_id,
        row.accepted_control_seq,
        row.accepted_timestamp_ms,
        &row.delivery,
        row.bound_turn_id.as_deref(),
        &row.queue_slot_id,
        row.queue_timestamp_ms,
        row.queue_control_seq,
        &row.root_session_id,
        &row.message_source,
        row.has_turn_options,
        row.target,
        StoreAgentMessageState::Pending,
    )
}

pub(super) fn decode_settled_message(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    staged: &[AgentControlRecord],
    entry: &SettledMessageEntry,
) -> Result<StoreAgentMessage> {
    let acceptance = read_control_from_state_or_staged(
        root,
        connection,
        session_id,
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
        let settled = read_control_from_state_or_staged(
            root,
            connection,
            session_id,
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
        entry.accepted_timestamp_ms,
        &entry.delivery,
        entry.bound_turn_id.as_deref(),
        &entry.queue_slot_id,
        entry.queue_timestamp_ms,
        entry.queue_control_seq,
        &entry.root_session_id,
        &entry.message_source,
        entry.has_turn_options,
        entry.target,
        msg_state,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_store_agent_message(
    acceptance: AgentControlRecord,
    message_id: &str,
    accepted_control_seq: u64,
    accepted_timestamp_ms: u64,
    delivery: &str,
    bound_turn_id: Option<&str>,
    queue_slot_id: &str,
    queue_timestamp_ms: u64,
    queue_control_seq: u64,
    root_session_id: &str,
    message_source: &str,
    has_turn_options: bool,
    target: MessageTarget,
    state: StoreAgentMessageState,
) -> Result<StoreAgentMessage> {
    if acceptance.seq() != accepted_control_seq
        || acceptance.timestamp_ms() != accepted_timestamp_ms
    {
        return Err(StoreError::Corrupt(
            "mailbox acceptance coordinates differ from its control".into(),
        ));
    }
    let AgentControlRecordBody::MessageAccepted { message, .. } = acceptance.into_body() else {
        return Err(StoreError::Corrupt(
            "mailbox acceptance is not a message control".into(),
        ));
    };
    if message_id != message.message_id.as_str() {
        return Err(StoreError::Corrupt(
            "mailbox identity differs from its acceptance".into(),
        ));
    }
    let encoded_message_bytes = message
        .encoded_len()
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    if encoded_message_bytes > MAXIMUM_STORE_MAILBOX_PAGE_BYTES {
        return Err(StoreError::Corrupt(
            "Agent message exceeds mailbox byte capacity".into(),
        ));
    }
    if message_source != message_source_name(&message.source) {
        return Err(StoreError::Corrupt(
            "mailbox source discriminator differs from its typed message".into(),
        ));
    }
    if has_turn_options
        != (message.options != rsi_agent_session_protocol::MessageOptions::default())
    {
        return Err(StoreError::Corrupt(
            "mailbox option presence differs from its typed message".into(),
        ));
    }
    Ok(StoreAgentMessage {
        queue_slot: rsi_agent_session_protocol::QueueSlot {
            id: rsi_agent_session_protocol::QueueSlotId::new(queue_slot_id)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?,
            timestamp_ms: queue_timestamp_ms,
            control_seq: queue_control_seq,
        },
        delivery: match delivery {
            "next_turn" => rsi_agent_session_protocol::MessageDelivery::NextTurn,
            "next_step" => rsi_agent_session_protocol::MessageDelivery::NextStep,
            "steer" => rsi_agent_session_protocol::MessageDelivery::Steer,
            _ => return Err(StoreError::Corrupt("invalid message delivery".into())),
        },
        bound_turn_id: bound_turn_id
            .map(TurnId::new)
            .transpose()
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        accepted_timestamp_ms,
        message,
        encoded_message_bytes,
        root_session_id: SessionId::new(root_session_id)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        target,
        wake_required: target == MessageTarget::NextTurn,
        accepted_control_seq,
        state,
    })
}

pub(super) fn read_pending_message_in_state(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    staged: &[AgentControlRecord],
    message_id: &MessageId,
) -> Result<Option<StoreAgentMessage>> {
    let Some(row) = read_pending_row(connection, session_id, message_id)? else {
        return Ok(None);
    };
    decode_pending_message_from_row(root, connection, session_id, state, staged, &row).map(Some)
}

pub(super) fn read_message_in_state(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    state: &SessionLogState,
    staged: &[AgentControlRecord],
    message_id: &MessageId,
) -> Result<Option<StoreAgentMessage>> {
    if let Some(pending) =
        read_pending_message_in_state(root, connection, session_id, state, staged, message_id)?
    {
        return Ok(Some(pending));
    }
    let Some(settled) = super::session_index_pages::find_settled_message(
        connection,
        session_id,
        &state.index,
        message_id.as_str(),
    )?
    else {
        return Ok(None);
    };
    decode_settled_message(root, connection, session_id, state, staged, &settled).map(Some)
}

pub(super) fn ensure_changed(changed: usize, mismatch: &str) -> Result<()> {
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

pub(super) const fn message_delivery_name(
    delivery: rsi_agent_session_protocol::MessageDelivery,
) -> &'static str {
    use rsi_agent_session_protocol::MessageDelivery;
    match delivery {
        MessageDelivery::NextTurn => "next_turn",
        MessageDelivery::NextStep => "next_step",
        MessageDelivery::Steer => "steer",
    }
}

pub(super) const fn message_source_name(source: &AgentMessageSource) -> &'static str {
    use rsi_agent_session_protocol::AgentMessageSourceKind;
    match source.kind() {
        AgentMessageSourceKind::Command => "command",
        AgentMessageSourceKind::Program => "program",
        AgentMessageSourceKind::Continuation => "continuation",
        AgentMessageSourceKind::Human => "human",
        AgentMessageSourceKind::Application => "application",
        AgentMessageSourceKind::Agent => "agent",
        AgentMessageSourceKind::Completion => "completion",
    }
}

pub(super) fn decode_message_source(
    bytes: &[u8],
) -> Result<rsi_agent_session_protocol::AgentMessageSourceKind> {
    use rsi_agent_session_protocol::AgentMessageSourceKind;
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

pub(super) fn derived_session_root(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<SessionId> {
    let (header, _) = read_session_header_row(connection, session_id)?;
    Ok(header.fork_origin().map_or_else(
        || session_id.clone(),
        |origin| origin.root_session_id.clone(),
    ))
}

pub(super) fn update_turn_index(
    transaction: &Transaction<'_>,
    session_id: &SessionId,
    index: &mut SessionIndex,
    fact: &SessionFact,
) -> Result<u32> {
    let Some((role, turn_id)) = rsi_agent_store_protocol::store_fact_turn_role(fact.body()) else {
        return Ok(FactEntryMeta::NO_TURN);
    };
    match role {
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
            Ok(ord)
        }
        StoreFactTurnRole::Terminal => {
            let changed = transaction
                .execute(
                    "DELETE FROM store_records
                     WHERE substr(record_key, 1, 3) = 'ot:'
                       AND substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1) = ?1
                       AND payload = ?2",
                    params![session_id.as_str(), turn_id.as_str()],
                )
                .map_err(sql_error)?;
            let Some((ord, entry)) = index.find_turn_mut(turn_id.as_str()) else {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            };
            if changed != 1 || entry.terminal_seq.is_some() || fact.seq() <= entry.accepted_seq {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            }
            entry.terminal_seq = Some(fact.seq());
            Ok(u32::try_from(ord).expect("bounded turn ordinal"))
        }
        StoreFactTurnRole::Event => {
            let open_in_sql: bool = transaction
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM store_records
                        WHERE substr(record_key, 1, 3) = 'ot:'
                          AND substr(record_key, 4, instr(substr(record_key, 4), char(1)) - 1) = ?1
                          AND payload = ?2
                     )",
                    params![session_id.as_str(), turn_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            let Some((ord, entry)) = index.find_turn(turn_id.as_str()) else {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            };
            if !open_in_sql || entry.terminal_seq.is_some() || fact.seq() <= entry.accepted_seq {
                return Err(StoreError::Corrupt(role.rejected_message().into()));
            }
            Ok(u32::try_from(ord).expect("bounded turn ordinal"))
        }
    }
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
        references,
    )?;
    let mut seen_unopened_effects = BTreeSet::new();
    let mut records = Vec::with_capacity(batch.facts.len());

    let mut prompt_title = None;
    for fact in &batch.facts {
        validate_and_record_model_effect_and_intent(
            transaction,
            &batch.session_id,
            &mut state.index,
            &mut seen_unopened_effects,
            fact,
        )?;
        validate_and_record_compaction_fact(
            transaction,
            &batch.session_id,
            &mut state.index,
            fact,
        )?;
        if state.needs_prompt_title && prompt_title.is_none() {
            prompt_title = rsi_agent_store_protocol::prompt_title(fact.body());
        }
        references.fact(fact)?;
        let json = session_log::fact_line(fact, None)?;
        let turn_ord = update_turn_index(transaction, &batch.session_id, &mut state.index, fact)?;
        let logical_bytes =
            u32::try_from(fact.encoded_len()).expect("bounded Fact logical byte count");
        records.push(RawLogRecord::fact(
            fact.seq(),
            FactEntryMeta(logical_bytes, turn_ord, 0),
            json,
        ));
    }

    let pending_write = session_log::append_records_to_state(
        transaction,
        &batch.session_id,
        &mut state,
        records,
        false,
    )?;
    let encoded_index = super::session_index_pages::spill_and_encode_session_index(
        transaction,
        &batch.session_id,
        &mut state.index,
    )?;
    let mut meta = state.meta;
    if meta.fs != batch.expected_seq {
        return Err(StoreError::Corrupt(
            "SQLite lost a transaction-local append predicate".into(),
        ));
    }
    meta.fs = durable_seq;
    meta.lb = state.log_bytes;
    if meta.t.is_none()
        && let Some(title) = prompt_title
    {
        meta.t = Some(title);
    }
    let encoded_meta = meta.encode()?;
    let log_blob = encode_log_blob(state.tail_frame.as_deref(), &encoded_index)?;
    let changed = transaction
        .execute(
            "UPDATE sessions
             SET meta_json = ?1,
                 log_blob = ?2
             WHERE session_id = ?3",
            params![encoded_meta, log_blob, batch.session_id.as_str()],
        )
        .map_err(sql_error)?;
    if changed != 1 {
        return Err(StoreError::Corrupt(
            "SQLite lost a transaction-local append predicate".into(),
        ));
    }
    if let Some(write) = pending_write {
        write.flush_to_disk(root, journal)?;
    }
    Ok(durable_seq)
}
