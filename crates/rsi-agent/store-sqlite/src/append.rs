use super::bounded_text;
use super::session_log::{
    self, ControlEntryMeta, FactEntryMeta, IndexedCommandFact, IndexedTurn, RawLogRecord,
    SessionIndex, SessionLogState, SettledMessageEntry,
};
use super::{
    ActivationId, AgentControlRecord, AgentControlRecordBody, AgentMessage, AgentMessageSource,
    AppendBatch, AtomicAgentCommit, AtomicSessionAppend, Connection, EMPTY_FACT_PREFIX_DIGEST,
    MAXIMUM_SESSION_FACT_BYTES, MAXIMUM_STORE_MAILBOX_PAGE_BYTES, MessageDiscardReason, MessageId,
    MessageTarget, OptionalExtension, Path, Result, SessionFact, SessionFactBody, SessionHeader,
    SessionId, StepId, StoreAgentMessage, StoreAgentMessageState, StoreAgentSubtreeSnapshot,
    StoreError, StoreFactTurnRole, StoreReadyMessage, StoreSessionWatermarks, Transaction, TurnId,
    advance_fact_prefix_digest, decode_sha256, decode_u64, encode_json, optional_text, params,
    read_session_header_row, sql_error, sqlite_u64, validate_message_claim_fact,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn validate_sqlite_activation_guards(
    transaction: &Transaction<'_>,
    commit: &AtomicAgentCommit,
) -> Result<()> {
    for guard in &commit.required_active_activations {
        let matches = transaction
            .query_row(
                "SELECT EXISTS(
                   SELECT 1 FROM active_activations
                   WHERE session_id = ?1 AND activation_id = ?2
                 )",
                params![guard.session_id.as_str(), guard.activation_id.as_str()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?;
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
        matches!(
            event,
            rsi_agent_session_protocol::ManualCompactionEvent::Prepared(prepared)
                if &prepared.plan.session == session_id
        ) && !transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM open_turns WHERE session_id=?1)",
                [session_id.as_str()],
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

fn admit_atomic_session_state(
    transaction: &Transaction<'_>,
    append: &AtomicSessionAppend,
    references: &super::reference_index::Writer<'_>,
) -> Result<SessionLogState> {
    let existing = match session_log::load_any_session_log_state(transaction, &append.session_id) {
        Ok(state) => Some(state),
        Err(StoreError::NotFound(_)) => None,
        Err(error) => return Err(error),
    };
    let (actual_fact, actual_control) = existing
        .as_ref()
        .map_or((0, 0), |state| (state.durable_seq, state.control_seq));
    if actual_fact != append.expected_fact_seq {
        return Err(StoreError::Conflict {
            expected: append.expected_fact_seq,
            actual: actual_fact,
        });
    }
    if actual_control != append.expected_control_seq {
        return Err(StoreError::ControlConflict {
            session: append.session_id.to_string(),
            expected: append.expected_control_seq,
            actual: actual_control,
        });
    }
    match (existing, append.header.as_ref()) {
        (None, Some(header)) => {
            let header_json = insert_session(transaction, header, references)?;
            Ok(SessionLogState {
                header_json,
                needs_prompt_title: true,
                durable_seq: 0,
                control_seq: 0,
                fact_prefix_sha256: hex::encode(EMPTY_FACT_PREFIX_DIGEST),
                log_bytes: 0,
                index: SessionIndex::default(),
                tail_frame: None,
            })
        }
        (None, None) => Err(StoreError::NotFound(append.session_id.to_string())),
        (Some(state), header) => {
            admit_existing_header(
                transaction,
                &append.session_id,
                actual_fact == 0 && actual_control == 0,
                header,
            )?;
            Ok(state)
        }
    }
}

enum StagedFactBody<'a> {
    Encoded(String),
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
    let mut state = admit_atomic_session_state(transaction, &append, &references)?;
    let mut fact_digest = decode_sha256("Fact-prefix digest", &state.fact_prefix_sha256)?;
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

        let (body, next_digest) =
            if matches!(fact.body(), SessionFactBody::InputMessageClaimed { .. }) {
                let next = advance_fact_prefix_digest(fact_digest, fact)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?;
                let body = match item {
                    rsi_agent_store_protocol::StoreFactAppend::Inline(caller) => {
                        StagedFactBody::InlineClaim(caller)
                    }
                    rsi_agent_store_protocol::StoreFactAppend::Claimed(_) => {
                        StagedFactBody::Encoded(session_log::claim_json(fact, acceptance)?)
                    }
                };
                (body, next)
            } else {
                let (json, next) =
                    rsi_agent_session_protocol::encode_fact_with_prefix_digest(fact_digest, fact)
                        .map_err(|error| StoreError::Invalid(error.to_string()))?;
                (StagedFactBody::Encoded(json), next)
            };
        fact_digest = next_digest;

        let turn_ord = update_turn_index(
            transaction,
            &append.session_id,
            &mut state.index,
            fact,
            Some(&fact_digest),
        )?;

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

    for (index, record) in append.controls.iter().enumerate() {
        let staged = &append.controls[..index];
        match record.body() {
            AgentControlRecordBody::WorkingDirectoryChanged { cwd } => {
                directory_change = Some((
                    sqlite_u64("working-directory control", record.seq())?,
                    cwd.as_str(),
                ));
            }
            AgentControlRecordBody::ActivationSettled { .. } => {
                settled_seq = Some(sqlite_u64("settlement control sequence", record.seq())?);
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
        let physical_json = match body {
            StagedFactBody::Encoded(json) => json,
            StagedFactBody::InlineClaim(fact) => {
                let acceptance = claimed_acceptances
                    .binary_search_by_key(&seq, |&(seq, _)| seq)
                    .ok()
                    .map(|idx| claimed_acceptances[idx].1);
                meta.2 = acceptance.unwrap_or(0);
                session_log::claim_json(fact, acceptance)?
            }
        };
        all_records.push(RawLogRecord::Fact {
            seq,
            meta,
            physical_json,
        });
    }
    for record in &append.controls {
        let json = encode_json("control record", record)?;
        let bytes = u32::try_from(json.len()).expect("bounded control");
        all_records.push(RawLogRecord::Control {
            seq: record.seq(),
            meta: ControlEntryMeta(durable_fact_seq, bytes),
            json,
        });
    }

    let pending_write = session_log::append_records_to_state(
        &append.session_id,
        &state.header_json,
        &mut state.log_bytes,
        &mut state.index,
        &mut state.tail_frame,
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

    let changed = transaction
        .execute(
            "UPDATE sessions
             SET durable_seq = ?1,
                 fact_prefix_sha256 = ?2,
                 control_seq = ?3,
                 last_settled_control_seq = COALESCE(?7, last_settled_control_seq),
                 directory_control_seq = COALESCE(?8, directory_control_seq),
                 working_directory = COALESCE(?9, working_directory),
                 log_bytes = ?10,
                 session_index = ?11,
                 tail_frame = ?12,
                 prompt_title = COALESCE(?13, prompt_title)
             WHERE session_id = ?4 AND durable_seq = ?5 AND control_seq = ?6",
            params![
                sqlite_u64("durable sequence", durable_fact_seq)?,
                hex::encode(fact_digest),
                sqlite_u64("control sequence", durable_control_seq)?,
                append.session_id.as_str(),
                sqlite_u64("expected sequence", append.expected_fact_seq)?,
                sqlite_u64("expected control sequence", append.expected_control_seq)?,
                settled_seq,
                directory_change.map(|(seq, _)| seq),
                directory_change.map(|(_, cwd)| cwd),
                sqlite_u64("session log bytes", state.log_bytes)?,
                encoded_index,
                state.tail_frame,
                prompt_title,
            ],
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
                let changed = self
                    .transaction
                    .execute(
                        "UPDATE active_activations SET completion_to_program=1
                         WHERE session_id=?1 AND activation_id=?2
                           AND completion_reserved_bytes IS NULL AND completion_to_program=0",
                        params![self.session_id.as_str(), activation_id.as_str()],
                    )
                    .map_err(sql_error)?;
                ensure_changed(changed, "program sink is already reserved or mismatched")?;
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
            AgentControlRecordBody::InboxPaused | AgentControlRecordBody::InboxResumed => {
                self.transaction
                    .execute(
                        "UPDATE sessions SET inbox_paused = ?2 WHERE session_id = ?1",
                        params![
                            self.session_id.as_str(),
                            matches!(self.record.body(), AgentControlRecordBody::InboxPaused)
                        ],
                    )
                    .map_err(sql_error)?;
                Ok(())
            }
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
            let active = self
                .transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM active_activations WHERE session_id = ?1 AND turn_id = ?2 AND phase IN ('running', 'parked'))",
                    params![self.session_id.as_str(), bound.as_str()],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql_error)?;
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
        let pending = self
            .transaction
            .query_row(
                "SELECT COUNT(*) FROM pending_messages WHERE session_id = ?1",
                [self.session_id.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sql_error)?;
        let reservations = self
            .transaction
            .query_row(
                "SELECT (SELECT COUNT(*) FROM active_activations WHERE parent_session_id = ?1 AND completion_reserved_bytes IS NOT NULL)
                      + (SELECT COUNT(*) FROM active_programs WHERE session_id = ?1)",
                [self.session_id.as_str()],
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
        self.transaction
            .execute(
                "INSERT INTO pending_messages
                    (session_id, message_id, accepted_control_seq, root_session_id,
                     message_source, command_key, target,
                     delivery, bound_turn_id, accepted_timestamp_ms, queue_slot_id,
                     queue_timestamp_ms, queue_control_seq, has_turn_options)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    self.session_id.as_str(),
                    message.message_id.as_str(),
                    sqlite_u64("accepted control sequence", self.record.seq())?,
                    root_session_id.as_str(),
                    message_source_name(&message.source),
                    command_key,
                    message_target_name(target),
                    message_delivery_name(delivery),
                    bound_turn_id.map(TurnId::as_str),
                    sqlite_u64("acceptance timestamp", self.record.timestamp_ms())?,
                    slot.id.as_str(),
                    sqlite_u64("queue timestamp", slot.timestamp_ms)?,
                    sqlite_u64("queue control", slot.control_seq)?,
                    message.options != rsi_agent_session_protocol::MessageOptions::default(),
                ],
            )
            .map_err(sql_error)?;
        if target != MessageTarget::NextTurn {
            return Ok(());
        }
        self.transaction
            .execute(
                "INSERT INTO ready_messages
                    (root_session_id, session_id, message_id, ready_control_seq, timestamp_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    root_session_id.as_str(),
                    self.session_id.as_str(),
                    message.message_id.as_str(),
                    sqlite_u64("queue control sequence", slot.control_seq)?,
                    sqlite_u64("queue timestamp", slot.timestamp_ms)?,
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
        let changed = self
            .transaction
            .execute(
                "UPDATE pending_messages SET target = 'next_turn'
                 WHERE session_id = ?1 AND message_id = ?2
                   AND target = 'next_step'",
                params![self.session_id.as_str(), message_id.as_str()],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "message promotion disagrees with the mailbox index",
        )?;
        self.transaction
            .execute(
                "INSERT INTO ready_messages
                    (root_session_id, session_id, message_id, ready_control_seq, timestamp_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    entry.root_session_id.as_str(),
                    self.session_id.as_str(),
                    message_id.as_str(),
                    sqlite_u64("promotion ready control sequence", control_seq)?,
                    sqlite_u64("promotion ready timestamp", timestamp_ms)?,
                ],
            )
            .map_err(sql_error)?;
        Ok(())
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
        self.transaction
            .execute(
                "DELETE FROM ready_messages WHERE session_id = ?1 AND message_id = ?2",
                params![self.session_id.as_str(), message_id.as_str()],
            )
            .map_err(sql_error)?;
        let changed = self
            .transaction
            .execute(
                "DELETE FROM pending_messages WHERE session_id = ?1 AND message_id = ?2",
                params![self.session_id.as_str(), message_id.as_str()],
            )
            .map_err(sql_error)?;
        ensure_changed(changed, "message claim disagrees with the mailbox index")?;
        self.state
            .index
            .settled_messages
            .push(pending_row.into_settled(self.record.seq(), None));
        let changed = self
            .transaction
            .execute(
                "UPDATE active_activations SET turn_id = ?1
                 WHERE session_id = ?2 AND activation_id = ?3
                   AND (turn_id IS NULL OR turn_id = ?1)",
                params![
                    turn_id.as_str(),
                    self.session_id.as_str(),
                    activation_id.as_str()
                ],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "message claim disagrees with its active activation",
        )?;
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
        self.transaction
            .execute(
                "DELETE FROM ready_messages WHERE session_id = ?1 AND message_id = ?2",
                params![self.session_id.as_str(), message_id.as_str()],
            )
            .map_err(sql_error)?;
        let changed = self
            .transaction
            .execute(
                "DELETE FROM pending_messages WHERE session_id = ?1 AND message_id = ?2",
                params![self.session_id.as_str(), message_id.as_str()],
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
                "SELECT EXISTS(SELECT 1 FROM active_activations WHERE session_id = ?1)",
                [self.session_id.as_str()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?;
        if active {
            return Err(StoreError::Corrupt(
                "activation start follows an unsettled activation".into(),
            ));
        }
        self.transaction
            .execute(
                "INSERT INTO active_activations
                    (session_id, activation_id, parent_session_id, turn_id, phase, completion_reserved_bytes)
                 VALUES (?1, ?2, ?3, NULL, 'running', NULL)",
                params![
                    self.session_id.as_str(),
                    activation_id.as_str(),
                    parent_session_id.map(SessionId::as_str),
                ],
            )
            .map_err(sql_error)?;
        Ok(())
    }

    fn insert_activation_waiting(&self, activation_id: &ActivationId) -> Result<()> {
        let changed = self
            .transaction
            .execute(
                "UPDATE active_activations SET phase = 'waiting'
                 WHERE session_id = ?1 AND activation_id = ?2 AND phase = 'running'",
                params![self.session_id.as_str(), activation_id.as_str()],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "activation wait does not match a running activation",
        )
    }

    fn insert_completion_reserved(
        &self,
        activation_id: &ActivationId,
        parent_session_id: &SessionId,
        maximum_bytes: u64,
    ) -> Result<()> {
        let occupied = self
            .transaction
            .query_row(
                "SELECT
                    (SELECT COUNT(*) FROM pending_messages WHERE session_id = ?1) +
                    (SELECT COUNT(*) FROM active_activations WHERE parent_session_id = ?1 AND completion_reserved_bytes IS NOT NULL) +
                    (SELECT COUNT(*) FROM active_programs WHERE session_id = ?1)",
                [parent_session_id.as_str()],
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
        let changed = self
            .transaction
            .execute(
                "UPDATE active_activations SET completion_reserved_bytes = ?1
                 WHERE session_id = ?2 AND activation_id = ?3
                   AND parent_session_id = ?4
                   AND completion_reserved_bytes IS NULL AND completion_to_program = 0",
                params![
                    sqlite_u64("completion reservation bytes", maximum_bytes)?,
                    self.session_id.as_str(),
                    activation_id.as_str(),
                    parent_session_id.as_str(),
                ],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "completion reservation disagrees with its active child",
        )
    }

    fn insert_activation_settled(&self, activation_id: &ActivationId) -> Result<()> {
        let changed = self
            .transaction
            .execute(
                "DELETE FROM active_activations
                 WHERE session_id = ?1 AND activation_id = ?2
                   AND (parent_session_id IS NULL
                        OR completion_reserved_bytes IS NOT NULL OR completion_to_program = 1
                        OR EXISTS (SELECT 1 FROM agent_nodes WHERE session_id = ?1
                                   AND json_extract(execution_owner_json,'$.kind') = 'plugin'))",
                params![self.session_id.as_str(), activation_id.as_str()],
            )
            .map_err(sql_error)?;
        ensure_changed(
            changed,
            "activation settlement disagrees with its active reservation",
        )
    }

    fn insert_wait_parked(&self, activation_id: &ActivationId, turn_id: &TurnId) -> Result<()> {
        let changed = self
            .transaction
            .execute(
                "UPDATE active_activations SET phase = 'parked'
                 WHERE session_id = ?1 AND activation_id = ?2
                   AND turn_id = ?3 AND phase = 'running'",
                params![
                    self.session_id.as_str(),
                    activation_id.as_str(),
                    turn_id.as_str()
                ],
            )
            .map_err(sql_error)?;
        ensure_changed(changed, "parked wait disagrees with its running activation")
    }

    fn insert_wait_resumed(&self, activation_id: &ActivationId, turn_id: &TurnId) -> Result<()> {
        let changed = self
            .transaction
            .execute(
                "UPDATE active_activations SET phase = 'running'
                 WHERE session_id = ?1 AND activation_id = ?2
                   AND turn_id = ?3 AND phase = 'parked'",
                params![
                    self.session_id.as_str(),
                    activation_id.as_str(),
                    turn_id.as_str()
                ],
            )
            .map_err(sql_error)?;
        ensure_changed(changed, "resumed wait disagrees with its parked activation")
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
    pub target: String,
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

pub(super) fn read_pending_row_from_sql(row: &rusqlite::Row<'_>) -> Result<PendingRowData> {
    Ok(PendingRowData {
        message_id: bounded_text(row, 0, 256).map_err(sql_error)?,
        accepted_control_seq: decode_u64(
            "message acceptance control sequence",
            row.get(1).map_err(sql_error)?,
        )?,
        accepted_timestamp_ms: decode_u64("acceptance timestamp", row.get(2).map_err(sql_error)?)?,
        delivery: bounded_text(row, 3, 16).map_err(sql_error)?,
        bound_turn_id: optional_text(row, 4, 256).map_err(sql_error)?,
        queue_slot_id: bounded_text(row, 5, 256).map_err(sql_error)?,
        queue_timestamp_ms: decode_u64("queue timestamp", row.get(6).map_err(sql_error)?)?,
        queue_control_seq: decode_u64("queue control", row.get(7).map_err(sql_error)?)?,
        root_session_id: bounded_text(row, 8, 256).map_err(sql_error)?,
        message_source: bounded_text(row, 9, 32).map_err(sql_error)?,
        has_turn_options: row.get(10).map_err(sql_error)?,
        target: bounded_text(row, 11, 16).map_err(sql_error)?,
    })
}

pub(super) const PENDING_MESSAGE_COLUMNS: &str =
    "message_id, accepted_control_seq, accepted_timestamp_ms, delivery, bound_turn_id,
     queue_slot_id, queue_timestamp_ms, queue_control_seq, root_session_id, message_source,
     has_turn_options, target";

pub(super) fn read_pending_row(
    connection: &Connection,
    session_id: &SessionId,
    message_id: &MessageId,
) -> Result<Option<PendingRowData>> {
    let mut stmt = connection
        .prepare_cached(&format!(
            "SELECT {PENDING_MESSAGE_COLUMNS} FROM pending_messages WHERE session_id = ?1 AND message_id = ?2"
        ))
        .map_err(sql_error)?;
    let mut rows = stmt
        .query(params![session_id.as_str(), message_id.as_str()])
        .map_err(sql_error)?;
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
            "SELECT EXISTS(SELECT 1 FROM pending_messages WHERE session_id = ?1 AND message_id = ?2)",
            params![session_id.as_str(), message_id.as_str()],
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
        &row.target,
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
        &entry.target,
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
    target: &str,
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
    let target = match target {
        "next_turn" => MessageTarget::NextTurn,
        "next_step" => MessageTarget::NextStep,
        _ => return Err(StoreError::Corrupt("mailbox target is invalid".into())),
    };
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

pub(super) const fn message_target_name(target: MessageTarget) -> &'static str {
    match target {
        MessageTarget::NextTurn => "next_turn",
        MessageTarget::NextStep => "next_step",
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

pub(super) fn decode_ready_message(
    row: (String, String, i64, i64, Vec<u8>, bool),
) -> Result<StoreReadyMessage> {
    let source_kind = decode_message_source(&row.4)?;
    if !row.5 {
        return Err(StoreError::Corrupt(
            "ready message differs from pending mailbox routing".into(),
        ));
    }
    Ok(StoreReadyMessage {
        source_kind,
        session_id: SessionId::new(row.0)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        message_id: rsi_agent_session_protocol::MessageId::new(row.1)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?,
        control_seq: decode_u64("ready control sequence", row.2)?,
        timestamp_ms: decode_u64("ready timestamp", row.3)?,
        target: MessageTarget::NextTurn,
    })
}

pub(super) fn admit_append(
    transaction: &Transaction<'_>,
    batch: &AppendBatch,
    references: &super::reference_index::Writer<'_>,
) -> Result<()> {
    let existing = transaction
        .query_row(
            "SELECT durable_seq, control_seq FROM sessions WHERE session_id = ?1",
            [batch.session_id.as_str()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    let actual = existing
        .map(|(value, _)| decode_u64("durable_seq", value))
        .transpose()?
        .unwrap_or(0);
    if actual != batch.expected_seq {
        return Err(StoreError::Conflict {
            expected: batch.expected_seq,
            actual,
        });
    }
    match (existing, batch.header.as_ref()) {
        (None, Some(header)) => insert_session(transaction, header, references).map(|_| ()),
        (None, None) => Err(StoreError::NotFound(batch.session_id.as_str().into())),
        (Some((fact, control)), header) => admit_existing_header(
            transaction,
            &batch.session_id,
            fact == 0 && control == 0,
            header,
        ),
    }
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
) -> Result<String> {
    let header_json = references.header(header)?;
    transaction
        .execute(
            "INSERT INTO sessions
                (session_id, created_at_ms, header_json, durable_seq, fact_prefix_sha256,
                 control_seq, coordinates_key, last_activity_ms)
             VALUES (?1, ?2, ?3, 0, ?4, 0, ?5, ?2)",
            params![
                header.session_id().as_str(),
                sqlite_u64("session creation timestamp", header.created_at_ms())?,
                &header_json,
                hex::encode(EMPTY_FACT_PREFIX_DIGEST),
                super::activity::coordinates_key(header.coordinates())?,
            ],
        )
        .map_err(sql_error)?;
    let Some(origin) = header.fork_origin() else {
        return Ok(header_json);
    };
    let (parent, _) = read_session_header_row(transaction, origin.parent.session_id())?;
    rsi_agent_store_protocol::validate_agent_parent(header, &parent)?;
    let child_count = transaction
        .query_row(
            "SELECT COUNT(*) FROM agent_nodes WHERE root_session_id = ?1",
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
    let inserted = transaction
        .execute(
            "INSERT INTO agent_nodes
                (session_id, root_session_id, parent_session_id, path_json, task_name, execution_owner_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(root_session_id, path_json) DO NOTHING
             ON CONFLICT(parent_session_id, task_name) DO NOTHING",
            params![
                header.session_id().as_str(),
                origin.root_session_id.as_str(),
                origin.parent.session_id().as_str(),
                path_json,
                &origin.task_name,
                encode_json(
                    "execution owner",
                    &header
                        .execution_owner()
                        .ok_or_else(|| StoreError::Invalid("child execution owner is absent".into()))?
                )?,
            ],
        )
        .map_err(sql_error)?;
    if inserted == 1 {
        return Ok(header_json);
    }
    let path_exists: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_nodes WHERE root_session_id=?1 AND path_json=?2)",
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
    terminal_digest: Option<&[u8; 32]>,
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
                    "INSERT OR IGNORE INTO open_turns (session_id, accepted_seq, turn_id)
                     VALUES (?1, ?2, ?3)",
                    params![
                        session_id.as_str(),
                        sqlite_u64("turn acceptance sequence", fact.seq())?,
                        turn_id.as_str(),
                    ],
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
                terminal_prefix_sha256: None,
                terminal_control_seq: None,
                model_effects: BTreeMap::new(),
                has_spilled_effects: false,
            });
            Ok(ord)
        }
        StoreFactTurnRole::Terminal => {
            let changed = transaction
                .execute(
                    "DELETE FROM open_turns WHERE session_id = ?1 AND turn_id = ?2",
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
            entry.terminal_prefix_sha256 = terminal_digest.map(hex::encode);
            Ok(u32::try_from(ord).expect("bounded turn ordinal"))
        }
        StoreFactTurnRole::Event => {
            let open_in_sql: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM open_turns WHERE session_id = ?1 AND turn_id = ?2)",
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
    let mut state = session_log::load_any_session_log_state(transaction, &batch.session_id)?;
    let mut fact_prefix_digest = decode_sha256("Fact-prefix digest", &state.fact_prefix_sha256)?;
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
        let (json, next) =
            rsi_agent_session_protocol::encode_fact_with_prefix_digest(fact_prefix_digest, fact)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
        fact_prefix_digest = next;
        let turn_ord =
            update_turn_index(transaction, &batch.session_id, &mut state.index, fact, None)?;
        let logical_bytes =
            u32::try_from(fact.encoded_len()).expect("bounded Fact logical byte count");
        records.push(RawLogRecord::Fact {
            seq: fact.seq(),
            meta: FactEntryMeta(logical_bytes, turn_ord, 0),
            physical_json: json,
        });
    }

    let pending_write = session_log::append_records_to_state(
        &batch.session_id,
        &state.header_json,
        &mut state.log_bytes,
        &mut state.index,
        &mut state.tail_frame,
        records,
        false,
    )?;
    let encoded_index = super::session_index_pages::spill_and_encode_session_index(
        transaction,
        &batch.session_id,
        &mut state.index,
    )?;
    let changed = transaction
        .execute(
            "UPDATE sessions
             SET durable_seq = ?1,
                 fact_prefix_sha256 = ?2,
                 log_bytes = ?5,
                 session_index = ?6,
                 tail_frame = ?7,
                 prompt_title = COALESCE(?8, prompt_title)
             WHERE session_id = ?3 AND durable_seq = ?4",
            params![
                sqlite_u64("durable sequence", durable_seq)?,
                hex::encode(fact_prefix_digest),
                batch.session_id.as_str(),
                sqlite_u64("expected sequence", batch.expected_seq)?,
                sqlite_u64("session log bytes", state.log_bytes)?,
                encoded_index,
                state.tail_frame,
                prompt_title,
            ],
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
