use super::{
    AgentControlRecord, AgentControlRecordBody, AppendBatch, AppendCommit, Arc, AtomicAgentCommit,
    AtomicAgentCommitResult, AtomicSessionAppend, BTreeMap, BTreeSet, CasObjectRef, Digest,
    EMPTY_FACT_PREFIX_DIGEST, ForkTurnSelection, MAXIMUM_STORE_CAS_BYTES,
    MAXIMUM_STORE_MAILBOX_PAGE_BYTES, MemorySession, MemoryState, MemoryStore, MemoryTurnBoundary,
    MessageId, MessageTarget, Ordering, Result, SessionFact, SessionHeader, SessionId,
    SessionStore, Sha256, StoreActivationPhase, StoreActiveActivation, StoreAgentChild,
    StoreAgentChildPage, StoreAgentDescendantStatus, StoreAgentMailbox, StoreAgentMailboxSummary,
    StoreAgentMessage, StoreAgentMessageState, StoreAgentSessionStatus, StoreAgentSubtreeSnapshot,
    StoreBackwardFactPage, StoreControlPage, StoreError, StoreFactPage, StoreFactTurnRole,
    StoreForkBoundary, StoreOpenTurn, StoreOpenTurnPage, StoreReadyMessage,
    StoreReadyMessageCursor, StoreReadyMessagePage, StoreReadyRootPage, StoreRecentSession,
    StoreRecentSessionCursor, StoreRecentSessionPage, StoreSessionPage, StoreSessionWatermarks,
    StoreTurnBoundary, StoreTurnFactPage, StoreWaitingActivationPage, StoredContextCheckpoint,
    TurnId, WriteContextCheckpoint, advance_fact_prefix_digest, async_trait,
    validate_message_claim_fact, validate_read_limit, validate_session_read_limit,
};
use rsi_agent_session_protocol::AgentMessageSource;
use rsi_agent_session_protocol::SessionFactBody;
use rsi_agent_store_protocol::MailboxRead;
use rsi_agent_store_protocol::admit_page_record;

fn first_prompt_title(facts: &[Arc<SessionFact>]) -> Option<String> {
    facts
        .iter()
        .find_map(|fact| rsi_agent_store_protocol::prompt_title(fact.body()))
}

impl MemorySession {
    fn blank(header: SessionHeader) -> Self {
        Self {
            prompt_title: None,
            last_activity_ms: header.created_at_ms(),
            header,
            inbox_paused: false,
            working_directory: None,
            checkpoint: None,
            fact_prefix_digest: EMPTY_FACT_PREFIX_DIGEST,
            facts: Vec::new(),
            turns: BTreeMap::new(),
            controls: Vec::new(),
            control_fact_cursors: Vec::new(),
            last_settled_control_seq: 0,
            model_coordinates: BTreeSet::new(),
            programs: BTreeMap::new(),
            domain_versions: BTreeMap::new(),
            domain_removals: BTreeMap::new(),
            generation_selections: BTreeSet::new(),
            queue_mutations: BTreeMap::new(),
            domain_requests: BTreeMap::new(),
            domain_usage: BTreeMap::new(),
        }
    }
    fn is_blank(&self) -> bool {
        self.facts.is_empty() && self.controls.is_empty()
    }
    fn admit_header(&self, supplied: Option<&SessionHeader>) -> Result<()> {
        if supplied == self.is_blank().then_some(&self.header) {
            Ok(())
        } else {
            Err(StoreError::Invalid(
                "creation Header differs from the reserved or published Session".into(),
            ))
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn retention_checks_metadata_while_reads_authenticate_bytes() {
    let store = MemoryStore::default();
    let prepared = store
        .put_cas(Arc::from(b"verified".as_slice()))
        .await
        .unwrap();
    let object = prepared.reference().clone();
    store
        .inner
        .lock()
        .unwrap()
        .cas
        .insert(object.sha256.clone(), Arc::from(b"tampered".as_slice()));
    crate::assert_metadata_only_cas_retention(&store, &object).await;
}

fn feedback_at(
    session: &MemorySession,
    message: std::num::NonZeroU64,
    through: usize,
) -> Option<rsi_agent_session_protocol::SavedMessageFeedback> {
    let (version, value) =
        session.controls[..through]
            .iter()
            .rev()
            .find_map(|record| match record.body() {
                AgentControlRecordBody::MessageFeedbackChanged { change }
                    if change.message_seq == message =>
                {
                    Some((record.seq(), change.value.as_ref()))
                }
                _ => None,
            })?;
    value
        .cloned()
        .map(|value| rsi_agent_session_protocol::SavedMessageFeedback {
            version: std::num::NonZeroU64::new(version).expect("validated control"),
            value,
        })
}

#[async_trait]
impl SessionStore for MemoryStore {
    async fn save_blank(
        &self,
        header: SessionHeader,
        previous_preset: Option<rsi_agent_session_protocol::AgentPresetId>,
    ) -> Result<()> {
        use rsi_agent_store_protocol::BlankWrite;
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = header.session_id().clone();
        let saved = state.sessions.get_mut(&id);
        match BlankWrite::compare(
            saved.as_ref().map(|row| (&row.header, row.is_blank())),
            &header,
            previous_preset.as_ref(),
        )? {
            BlankWrite::Keep => {}
            BlankWrite::SelectPreset => saved.expect("matched blank Session").header = header,
            BlankWrite::Insert => {
                validate_memory_agent_node(&state, &header)?;
                index_agent_child(&mut state, &header);
                state
                    .recent_sessions
                    .insert((header.created_at_ms(), id.clone()));
                state
                    .sessions
                    .insert(id.clone(), MemorySession::blank(header));
                index_activity(&mut state, &id, None);
            }
        }
        Ok(())
    }
    async fn read_message_feedback(
        &self,
        id: &SessionId,
        message: std::num::NonZeroU64,
    ) -> Result<rsi_agent_store_protocol::StoreMessageFeedback> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        Ok(rsi_agent_store_protocol::StoreMessageFeedback {
            current: feedback_at(session, message, session.controls.len()),
            watermarks: StoreSessionWatermarks {
                session_id: id.clone(),
                durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            },
        })
    }

    async fn contains_model_intent(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        effect_id: &rsi_agent_session_protocol::EffectId,
    ) -> Result<bool> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        Ok(session.model_coordinates.contains(&(
            turn_id.clone(),
            effect_id.clone(),
            "model_intent".into(),
        )))
    }
    async fn session_activity_summaries(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Option<rsi_agent_store_protocol::StoreActivityRow>>> {
        rsi_agent_store_protocol::validate_activity_summaries(sessions)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(sessions
            .iter()
            .map(|id| {
                state
                    .sessions
                    .get(id)
                    .map(|session| rsi_agent_store_protocol::StoreActivityRow {
                        prompt_title: session.prompt_title.clone(),
                        working_directory: session.working_directory.clone(),
                        session_id: id.clone(),
                        coordinates: session.header.coordinates().clone(),
                        created_at_ms: session.header.created_at_ms(),
                        last_activity_ms: session.last_activity_ms,
                        durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                        durable_control_seq: session
                            .controls
                            .last()
                            .map_or(0, AgentControlRecord::seq),
                    })
            })
            .collect())
    }
    async fn list_session_activity(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        scope: rsi_agent_store_protocol::ActivityScope<'_>,
        after: Option<&rsi_agent_store_protocol::StoreActivityCursor>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreActivityPage> {
        use rsi_agent_store_protocol::{StoreActivityCursor, StoreActivityPage, StoreActivityRow};
        use std::ops::Bound::{Excluded, Unbounded};
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let empty = BTreeSet::new();
        let coordinates = scope.coordinates();
        let entries = coordinates.map_or(&state.activity_sessions, |coordinates| {
            state.coordinate_activity.get(coordinates).unwrap_or(&empty)
        });
        let eligible = |id: &SessionId| {
            let session = &state.sessions[id];
            locations.contains(session.header.coordinates().location())
                && (!matches!(
                    scope,
                    rsi_agent_store_protocol::ActivityScope::WorkspaceWithoutFacts(_)
                ) || session.facts.is_empty())
        };
        let newest = entries
            .iter()
            .rev()
            .find(|(_, id)| eligible(id))
            .map(|(time, id)| StoreActivityCursor {
                last_activity_ms: *time,
                session_id: id.clone(),
            });
        let end = after.map_or(Unbounded, |cursor| {
            Excluded((cursor.last_activity_ms, cursor.session_id.clone()))
        });
        let mut sessions = entries
            .range((Unbounded, end))
            .rev()
            .filter(|(_, id)| eligible(id))
            .take(limit + 1)
            .map(|(time, id)| {
                let session = &state.sessions[id];
                StoreActivityRow {
                    prompt_title: session.prompt_title.clone(),
                    working_directory: session.working_directory.clone(),
                    session_id: id.clone(),
                    coordinates: session.header.coordinates().clone(),
                    created_at_ms: session.header.created_at_ms(),
                    last_activity_ms: *time,
                    durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                    durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
                }
            })
            .collect::<Vec<_>>();
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        let page = StoreActivityPage {
            after: after.cloned(),
            sessions,
            has_more,
            newest,
        };
        page.validate(coordinates, limit)?;
        Ok(page)
    }
    async fn session_order_seed(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        coordinates: Option<&rsi_agent_session_protocol::ExecutionCoordinates>,
    ) -> Result<rsi_agent_store_protocol::StoreOrderSeed> {
        use rsi_agent_store_protocol::{MAXIMUM_ORDER_MEMBERS, StoreOrderSeed};
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut members = state
            .sessions
            .iter()
            .filter(|(_, session)| {
                coordinates.is_none_or(|coordinates| session.header.coordinates() == coordinates)
                    && locations.contains(session.header.coordinates().location())
            })
            .map(|(id, _)| id.clone())
            .take(MAXIMUM_ORDER_MEMBERS + 1)
            .collect::<Vec<_>>();
        members.sort();
        StoreOrderSeed::from_members(
            members
                .into_iter()
                .map(|id| {
                    let coordinates = state.sessions[&id].header.coordinates().clone();
                    (
                        id.clone(),
                        coordinates,
                        state.sessions[&id].header.created_at_ms(),
                        state.sessions[&id].last_activity_ms,
                    )
                })
                .collect(),
        )
    }
    async fn list_program_notices(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramNotice>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreProgramNoticePage> {
        use rsi_agent_store_protocol::{StoreProgramNotice, StoreProgramNoticePage};
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut notices = state
            .agent_messages
            .iter()
            .filter(|(_, entry)| {
                matches!(entry.state, StoreAgentMessageState::Pending)
                    && matches!(
                        entry.message.source,
                        rsi_agent_session_protocol::AgentMessageSource::Program { .. }
                    )
            })
            .map(|((session_id, message_id), _)| StoreProgramNotice {
                session_id: session_id.clone(),
                message_id: message_id.clone(),
            })
            .filter(|key| after.is_none_or(|after| key > after))
            .take(limit + 1)
            .collect::<Vec<_>>();
        let has_more = notices.len() > limit;
        notices.truncate(limit);
        Ok(StoreProgramNoticePage { notices, has_more })
    }
    async fn program_run_for_creator(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> Result<Option<rsi_agent_session_protocol::ProgramRunId>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session)
            .ok_or_else(|| StoreError::NotFound(session.to_string()))?;
        Ok(session
            .programs
            .values()
            .find(|(head, _)| &head.creator_turn_id == turn)
            .map(|(head, _)| head.run_id.clone()))
    }
    async fn read_program_records(
        &self,
        session_id: &SessionId,
        run_id: &rsi_agent_session_protocol::ProgramRunId,
    ) -> Result<Option<rsi_agent_store_protocol::StoreProgramRecords>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let Some((head, positions)) = session.programs.get(run_id) else {
            return Ok(None);
        };
        let records = positions
            .iter()
            .map(|seq| {
                let index = usize::try_from(*seq - 1).map_err(|_| {
                    StoreError::Corrupt("program index exceeds address space".into())
                })?;
                session
                    .controls
                    .get(index)
                    .cloned()
                    .ok_or_else(|| StoreError::Corrupt("program record index is absent".into()))
            })
            .collect::<Result<Vec<_>>>()?;
        let page = rsi_agent_store_protocol::StoreProgramRecords {
            head: head.clone(),
            records,
        };
        page.validate(session_id, run_id)?;
        Ok(Some(page))
    }
    async fn read_program_records_after(
        &self,
        session_id: &SessionId,
        run_id: &rsi_agent_session_protocol::ProgramRunId,
        after: u64,
    ) -> Result<Option<rsi_agent_store_protocol::StoreProgramRecords>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let Some((head, positions)) = session.programs.get(run_id) else {
            return Ok(None);
        };
        let records = positions[positions.partition_point(|seq| *seq <= after)..]
            .iter()
            .map(|seq| {
                let index = usize::try_from(*seq - 1).map_err(|_| {
                    StoreError::Corrupt("program index exceeds address space".into())
                })?;
                session
                    .controls
                    .get(index)
                    .cloned()
                    .ok_or_else(|| StoreError::Corrupt("program record index is absent".into()))
            })
            .collect::<Result<Vec<_>>>()?;
        let page = rsi_agent_store_protocol::StoreProgramRecords {
            head: head.clone(),
            records,
        };
        if after == 0 {
            page.validate(session_id, run_id)?;
        }
        Ok(Some(page))
    }
    async fn list_program_history(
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
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let selected = state
            .sessions
            .get(session)
            .ok_or_else(|| StoreError::NotFound(session.to_string()))?;
        let mut runs = Vec::with_capacity(limit + 1);
        for (head, _) in selected.programs.values() {
            if head.first_control_seq > seed || before.is_some_and(|n| head.first_control_seq >= n)
            {
                continue;
            }
            let index =
                runs.partition_point(|current: &rsi_agent_store_protocol::StoreProgramHead| {
                    current.first_control_seq > head.first_control_seq
                });
            if index <= limit {
                runs.insert(index, head.clone());
                runs.truncate(limit + 1);
            }
        }
        let has_more = runs.len() > limit;
        runs.truncate(limit);
        Ok(rsi_agent_store_protocol::StoreProgramHistoryPage { runs, has_more })
    }
    async fn list_active_program_runs(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramCursor>,
        limit: usize,
    ) -> Result<rsi_agent_store_protocol::StoreProgramPage> {
        use rsi_agent_store_protocol::{StoreProgramCursor, StoreProgramPage};
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut runs = state
            .sessions
            .iter()
            .flat_map(|(id, session)| {
                session
                    .programs
                    .iter()
                    .filter(|(_, (head, _))| !head.terminal)
                    .map(|(run, _)| StoreProgramCursor {
                        session_id: id.clone(),
                        run_id: run.clone(),
                    })
            })
            .filter(|key| after.is_none_or(|after| key > after))
            .take(limit + 1)
            .collect::<Vec<_>>();
        let has_more = runs.len() > limit;
        runs.truncate(limit);
        Ok(StoreProgramPage { runs, has_more })
    }
    async fn read_fact_window(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<rsi_agent_store_protocol::StoreFactWindow> {
        use rsi_agent_store_protocol::{
            StoreFactOmission, StoreFactWindow, validate_window_limits,
        };
        self.window_reads.fetch_add(1, Ordering::Relaxed);
        validate_window_limits(limit, maximum_bytes)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let durable_seq = session.facts.last().map_or(0, |fact| fact.seq());
        if after_seq > durable_seq {
            return Err(StoreError::Invalid(
                "Fact window cursor exceeds durable horizon".into(),
            ));
        }
        let mut window = StoreFactWindow {
            after_seq,
            through_seq: after_seq,
            durable_seq,
            facts: vec![],
            omitted: vec![],
            encoded_bytes: 0,
        };
        let start = usize::try_from(after_seq)
            .map_err(|_| StoreError::Invalid("Fact cursor exceeds memory".into()))?;
        for fact in session.facts.iter().skip(start).take(limit) {
            let length = fact.encoded_len();
            if length > maximum_bytes {
                window.omitted.push(StoreFactOmission {
                    seq: fact.seq(),
                    encoded_bytes: length,
                });
            } else {
                if length > maximum_bytes - window.encoded_bytes {
                    break;
                }
                window.encoded_bytes += length;
                window.facts.push(fact.as_ref().clone());
            }
            window.through_seq = fact.seq();
        }
        window.validate(limit, maximum_bytes)?;
        Ok(window)
    }
    async fn read_fact_suffix(
        &self,
        session_id: &SessionId,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<rsi_agent_store_protocol::StoreFactSuffix> {
        rsi_agent_store_protocol::validate_suffix_limits(limit, maximum_bytes)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let mut suffix = rsi_agent_store_protocol::StoreFactSuffix {
            through_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            fact_prefix_sha256: hex::encode(session.fact_prefix_digest),
            facts: Vec::new(),
            encoded_bytes: 0,
            byte_limited: false,
        };
        for fact in session.facts.iter().rev().take(limit) {
            let length = fact.encoded_len();
            if length > maximum_bytes - suffix.encoded_bytes {
                suffix.byte_limited = true;
                break;
            }
            suffix.encoded_bytes += length;
            suffix.facts.push(fact.as_ref().clone());
        }
        suffix.facts.reverse();
        suffix.validate(limit, maximum_bytes)?;
        Ok(suffix)
    }
    async fn prepare_session(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::SessionValidationLease> {
        self.preparation_reads.fetch_add(1, Ordering::Relaxed);
        self.validate_session(session_id).await?;
        Ok(rsi_agent_store_protocol::SessionValidationLease::new(
            Arc::clone(&self.inner),
        ))
    }

    async fn read_watermarks(&self, session_id: &SessionId) -> Result<StoreSessionWatermarks> {
        self.watermark_reads.fetch_add(1, Ordering::Relaxed);
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        Ok(StoreSessionWatermarks {
            session_id: session_id.clone(),
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "The append boundary validates and applies one locked in-memory transaction."
    )]
    async fn append(&self, batch: AppendBatch) -> Result<AppendCommit> {
        batch.validate()?;
        let commit = AppendCommit {
            durable_seq: batch
                .facts
                .last()
                .expect("a validated append is nonempty")
                .seq(),
        };
        let activity =
            rsi_agent_store_protocol::appended_activity(batch.header.as_ref(), &batch.facts, &[]);
        if self.should_fail_append() {
            return Err(StoreError::Io("injected append failure".into()));
        }
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        validate_cas_references(&state, &batch.facts, &[])?;
        if let Some(session) = state.sessions.get_mut(&batch.session_id) {
            let actual = session.facts.last().map_or(0, |fact| fact.seq());
            if actual != batch.expected_seq {
                return Err(StoreError::Conflict {
                    expected: batch.expected_seq,
                    actual,
                });
            }
            session.admit_header(batch.header.as_ref())?;
            let (turn_updates, fact_prefix_digest) = index_appended_turns(
                &batch.session_id,
                &session.facts,
                &session.turns,
                &batch.facts,
                session.fact_prefix_digest,
            )?;
            let model_coordinates =
                index_model_coordinates(&session.model_coordinates, &batch.facts)?;
            let previous = session.last_activity_ms;
            session.last_activity_ms = previous.max(activity);
            session.model_coordinates.extend(model_coordinates);
            if session.prompt_title.is_none() {
                session.prompt_title = first_prompt_title(&batch.facts);
            }
            session.facts.extend(batch.facts);
            session.turns.extend(turn_updates);
            session.fact_prefix_digest = fact_prefix_digest;
            index_activity(&mut state, &batch.session_id, Some(previous));
            Ok(commit)
        } else {
            if batch.header.is_none() {
                return Err(StoreError::NotFound(batch.session_id.to_string()));
            }
            if batch.expected_seq != 0 {
                return Err(StoreError::Conflict {
                    expected: batch.expected_seq,
                    actual: 0,
                });
            }
            let header = batch
                .header
                .ok_or_else(|| StoreError::NotFound(batch.session_id.as_str().to_owned()))?;
            validate_memory_agent_node(&state, &header)?;
            let (turns, fact_prefix_digest) = index_appended_turns(
                &batch.session_id,
                &[],
                &BTreeMap::new(),
                &batch.facts,
                EMPTY_FACT_PREFIX_DIGEST,
            )?;
            let model_coordinates = index_model_coordinates(&BTreeSet::new(), &batch.facts)?;
            state
                .recent_sessions
                .insert((header.created_at_ms(), batch.session_id.clone()));
            index_agent_child(&mut state, &header);
            state.sessions.insert(
                batch.session_id.clone(),
                MemorySession {
                    prompt_title: first_prompt_title(&batch.facts),
                    last_activity_ms: activity,
                    model_coordinates,
                    facts: batch.facts,
                    turns,
                    fact_prefix_digest,
                    ..MemorySession::blank(header)
                },
            );
            index_activity(&mut state, &batch.session_id, None);
            Ok(commit)
        }
    }

    async fn commit_agent(&self, commit: AtomicAgentCommit) -> Result<AtomicAgentCommitResult> {
        commit.validate()?;
        if self.should_fail_append() {
            return Err(StoreError::Io("injected append failure".into()));
        }
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        validate_memory_activation_guards(&state, &commit)?;
        let mut candidate = state.clone();
        let graph = rsi_agent_store_protocol::ProgramGraphChecks::capture(&commit.sessions);
        let mut watermarks = Vec::with_capacity(commit.sessions.len());
        for append in commit.sessions {
            watermarks.push(apply_atomic_memory_append(&mut candidate, append)?);
        }
        graph.validate(&super::program_graph::Graph(&candidate))?;
        validate_memory_quiescence_guard(&candidate, commit.quiescent_descendants_of.as_ref())?;
        *state = candidate;
        Ok(AtomicAgentCommitResult {
            sessions: watermarks,
        })
    }

    async fn validate_session(&self, session_id: &SessionId) -> Result<()> {
        // Every mutation validates typed state before installing it under this lock.
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.sessions.contains_key(session_id) {
            Ok(())
        } else {
            Err(StoreError::NotFound(session_id.to_string()))
        }
    }

    async fn session_activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreActivityCut>>> {
        rsi_agent_store_protocol::validate_activity_cut_selection(sessions)?;
        self.activity_cut_reads.fetch_add(1, Ordering::Relaxed);
        let pause = self.activity_cut_pause.lock().unwrap().take();
        if let Some((entered, blocked)) = pause {
            let _ = entered.send(());
            let _ = blocked.await;
        }
        if let Some(error) = self.activity_cut_failure.lock().unwrap().take() {
            return Err(error);
        }
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(sessions
            .iter()
            .map(|id| {
                state
                    .sessions
                    .get(id)
                    .map(|session| rsi_agent_store_protocol::StoreActivityCut {
                        session_id: id.clone(),
                        durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                        has_open_turn: session
                            .turns
                            .values()
                            .any(|turn| turn.terminal_seq.is_none()),
                    })
                    .ok_or_else(|| StoreError::NotFound(id.to_string()))
            })
            .collect())
    }

    async fn session_access(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<Result<rsi_agent_store_protocol::StoreSessionAccess>>> {
        rsi_agent_store_protocol::validate_access_selection(sessions)?;
        self.access_reads.fetch_add(1, Ordering::Relaxed);
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(sessions
            .iter()
            .map(|id| {
                state
                    .sessions
                    .get(id)
                    .map(|session| {
                        rsi_agent_store_protocol::StoreSessionAccess::at(
                            &session.header,
                            session.facts.last().map_or(0, |fact| fact.seq()),
                        )
                    })
                    .ok_or_else(|| StoreError::NotFound(id.to_string()))
            })
            .collect())
    }

    async fn header(&self, session_id: &SessionId) -> Result<SessionHeader> {
        self.header_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get(session_id)
            .filter(|session| !session.is_blank())
            .map(|session| session.header.clone())
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))
    }

    async fn session_summary(&self, session_id: &SessionId) -> Result<StoreRecentSession> {
        self.header_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get(session_id)
            .map(|session| StoreRecentSession {
                prompt_title: session.prompt_title.clone(),
                working_directory: session.working_directory.clone(),
                header: session.header.clone(),
                last_activity_ms: session.last_activity_ms,
                durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            })
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))
    }

    async fn read_domain_watermarks(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::StoreDomainWatermarks> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let control_seq = session.controls.last().map_or(0, AgentControlRecord::seq);
        Ok(rsi_agent_store_protocol::StoreDomainWatermarks {
            fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            control_seq,
            domain_seq: domain_cut(session, control_seq),
        })
    }
    async fn read_domain_admission(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::StoreDomainAdmissionSnapshot> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let control_seq = session.controls.last().map_or(0, AgentControlRecord::seq);
        rsi_agent_store_protocol::StoreDomainAdmissionSnapshot::new(
            rsi_agent_store_protocol::StoreDomainWatermarks {
                fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                control_seq,
                domain_seq: domain_cut(session, control_seq),
            },
            current_domain_heads(session),
        )
    }
    async fn read_domain_states(
        &self,
        session_id: &SessionId,
        at_control_seq: Option<u64>,
        domain: Option<&str>,
    ) -> Result<rsi_agent_store_protocol::StoreDomainStatePage> {
        use rsi_agent_store_protocol::{StoreDomainState, StoreDomainStatePage};
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let durable_control_seq = session.controls.last().map_or(0, AgentControlRecord::seq);
        let selected_control_seq = at_control_seq.unwrap_or(durable_control_seq);
        if selected_control_seq > durable_control_seq {
            return Err(StoreError::Invalid(
                "domain horizon exceeds current control tail".into(),
            ));
        }
        let mut states = Vec::new();
        let generation = session
            .generation_selections
            .range(..=selected_control_seq)
            .next_back()
            .copied();
        let bound = domain.map_or(std::ops::Bound::Unbounded, std::ops::Bound::Included);
        for (_, versions) in session.domain_versions.range::<str, _>((bound, bound)) {
            let Some(index) = versions
                .partition_point(|head| head.control_seq <= selected_control_seq)
                .checked_sub(1)
            else {
                continue;
            };
            let head = &versions[index];
            if session
                .domain_removals
                .get(head.identity.id())
                .is_some_and(|cuts| {
                    cuts.iter()
                        .any(|cut| *cut > head.control_seq && *cut <= selected_control_seq)
                })
            {
                continue;
            }
            let record = domain_control(session, head.control_seq)?;
            states.push(StoreDomainState {
                head: head.clone(),
                snapshot: head.snapshot_from(record)?.clone(),
            });
        }
        let page = StoreDomainStatePage {
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            durable_control_seq,
            selected_control_seq,
            domain_control_seq: domain_cut(session, selected_control_seq),
            generation: generation
                .filter(|_| domain.is_none())
                .map(|seq| {
                    rsi_agent_store_protocol::StoreGenerationSelection::from_record(domain_control(
                        session, seq,
                    )?)
                })
                .transpose()?,
            states,
        };
        page.validate()?;
        Ok(page)
    }

    async fn read_domain_request(
        &self,
        session_id: &SessionId,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> Result<Option<AgentControlRecord>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let Some(seq) = session.domain_requests.get(request_id) else {
            return Ok(None);
        };
        let record = domain_control(session, *seq)?;
        if !matches!(record.body(), AgentControlRecordBody::DomainStateCommitted { commit } if commit.request_id() == Some(request_id))
        {
            return Err(StoreError::Corrupt(
                "domain request index differs from canonical request".into(),
            ));
        }
        Ok(Some(record.clone()))
    }

    async fn read_queue_slot(
        &self,
        session: &SessionId,
        slot: &rsi_agent_session_protocol::QueueSlotId,
    ) -> Result<Option<StoreAgentMessage>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.sessions.contains_key(session) {
            return Err(StoreError::NotFound(session.to_string()));
        }
        Ok(state
            .queue_slots
            .get(&(session.clone(), slot.clone()))
            .and_then(|id| state.agent_messages.get(&(session.clone(), id.clone())))
            .cloned())
    }
    async fn read_queue_mutation(
        &self,
        session: &SessionId,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session)
            .ok_or_else(|| StoreError::NotFound(session.to_string()))?;
        let Some(seq) = session.queue_mutations.get(operation) else {
            return Ok(None);
        };
        match session
            .controls
            .get(
                usize::try_from(
                    seq.checked_sub(1).ok_or_else(|| {
                        StoreError::Corrupt("queue receipt cursor is zero".into())
                    })?,
                )
                .map_err(|_| StoreError::Corrupt("queue receipt cursor overflow".into()))?,
            )
            .map(AgentControlRecord::body)
        {
            Some(AgentControlRecordBody::QueueMutationRecorded { receipt })
                if &receipt.operation_id == operation =>
            {
                Ok(Some(receipt.clone()))
            }
            _ => Err(StoreError::Corrupt("queue receipt index differs".into())),
        }
    }
    async fn queue_mutation_count(&self, session: &SessionId) -> Result<usize> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(state
            .sessions
            .get(session)
            .ok_or_else(|| StoreError::NotFound(session.to_string()))?
            .queue_mutations
            .len())
    }
    async fn read_turn_domain_usage(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<rsi_agent_store_protocol::StoreTurnDomainUsage> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let (records, bytes) = session
            .domain_usage
            .get(turn_id)
            .copied()
            .unwrap_or_default();
        Ok(rsi_agent_store_protocol::StoreTurnDomainUsage {
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            records,
            bytes,
        })
    }

    async fn read_facts(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactPage> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.fact_read_cursors.push(after_seq);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))?;
        let durable_seq = session.facts.last().map_or(0, |fact| fact.seq());
        if after_seq > durable_seq {
            return Err(StoreError::Invalid(
                "Fact cursor exceeds the durable tail".into(),
            ));
        }
        let start = usize::try_from(after_seq)
            .map_err(|_| StoreError::Invalid("Fact cursor does not fit memory".into()))?;
        let mut facts = Vec::new();
        let mut encoded_bytes = 0_usize;
        for fact in session.facts.iter().skip(start).take(limit) {
            let projected = encoded_bytes
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("Fact page size overflow".into()))?;
            if !admit_page_record(projected, maximum_bytes, facts.is_empty())? {
                break;
            }
            encoded_bytes = projected;
            facts.push(fact.as_ref().clone());
        }
        let page = StoreFactPage {
            after_seq,
            facts,
            durable_seq,
        };
        page.validate()?;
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
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let durable_seq = session.controls.last().map_or(0, AgentControlRecord::seq);
        if after_seq > durable_seq {
            return Err(StoreError::Invalid(
                "control cursor exceeds the durable tail".into(),
            ));
        }
        let start = usize::try_from(after_seq)
            .map_err(|_| StoreError::Invalid("control cursor does not fit memory".into()))?;
        let mut records = Vec::new();
        let mut encoded_bytes = 0_usize;
        for record in session.controls.iter().skip(start).take(limit) {
            let projected = encoded_bytes
                .checked_add(record.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("control page size overflow".into()))?;
            if !admit_page_record(projected, maximum_bytes, records.is_empty())? {
                break;
            }
            encoded_bytes = projected;
            records.push(record.clone());
        }
        let page = StoreControlPage {
            after_seq,
            fact_cursors: session.control_fact_cursors[start..start + records.len()].to_vec(),
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            records,
            durable_seq,
        };
        page.validate()?;
        Ok(page)
    }

    async fn read_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreBackwardFactPage> {
        rsi_agent_store_protocol::validate_page_limits(limit, maximum_bytes)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))?;
        let durable_seq = session.facts.last().map_or(0, |fact| fact.seq());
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
        let take = usize::try_from(before_seq - 1)
            .map_err(|_| StoreError::Invalid("Fact cursor does not fit memory".into()))?;
        let mut facts = Vec::new();
        let mut encoded_bytes = 0_usize;
        for fact in session.facts.iter().take(take).rev() {
            let projected = encoded_bytes
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("backward Fact page size overflow".into()))?;
            if facts.len() == limit
                || !admit_page_record(projected, maximum_bytes, facts.is_empty())?
            {
                break;
            }
            encoded_bytes = projected;
            facts.push(fact.as_ref().clone());
        }
        facts.reverse();
        let has_more = facts.first().is_some_and(|fact| fact.seq() > 1);
        let page = StoreBackwardFactPage {
            before_seq,
            facts,
            durable_seq,
            has_more,
        };
        page.validate()?;
        Ok(page)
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
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))?;
        let durable_seq = session.facts.last().map_or(0, |fact| fact.seq());
        if after_seq > durable_seq {
            return Err(StoreError::Invalid(
                "turn Fact cursor exceeds the durable tail".into(),
            ));
        }
        if !session.turns.contains_key(turn_id) {
            return Err(StoreError::TurnNotFound {
                session: session_id.to_string(),
                turn: turn_id.to_string(),
            });
        }
        let mut facts = Vec::new();
        let mut encoded_bytes = 0_usize;
        let mut has_more = false;
        for fact in session
            .facts
            .iter()
            .filter(|fact| fact.seq() > after_seq && fact.body().turn_id() == Some(turn_id))
        {
            let projected = encoded_bytes
                .checked_add(fact.encoded_len())
                .ok_or_else(|| StoreError::Corrupt("turn Fact page size overflow".into()))?;
            if facts.len() == limit
                || !admit_page_record(projected, maximum_bytes, facts.is_empty())?
            {
                has_more = true;
                break;
            }
            encoded_bytes = projected;
            facts.push(fact.as_ref().clone());
        }
        let page = StoreTurnFactPage {
            turn_id: turn_id.clone(),
            after_seq,
            facts,
            durable_seq,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn read_turn_boundary(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<StoreTurnBoundary> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))?;
        let boundary = session
            .turns
            .get(turn_id)
            .ok_or_else(|| StoreError::TurnNotFound {
                session: session_id.to_string(),
                turn: turn_id.to_string(),
            })?;
        let accepted = session
            .facts
            .get(usize::try_from(boundary.accepted_seq - 1).expect("bounded sequence"))
            .expect("turn index acceptance points into Facts");
        let terminal = boundary.terminal_seq.map(|seq| {
            session
                .facts
                .get(usize::try_from(seq - 1).expect("bounded sequence"))
                .expect("turn index terminal points into Facts")
                .as_ref()
                .clone()
        });
        StoreTurnBoundary::new(
            turn_id.clone(),
            accepted.as_ref().clone(),
            terminal,
            session.facts.last().map_or(0, |fact| fact.seq()),
        )
    }

    #[allow(clippy::too_many_lines)] // One selection validates balanced membership and both terminal prefixes.
    async fn resolve_fork_boundary(
        &self,
        session_id: &SessionId,
        point: &rsi_agent_session_protocol::ForkPoint,
        selection: ForkTurnSelection,
    ) -> Result<StoreForkBoundary> {
        selection
            .validate()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.fork_boundary_resolutions
            .fetch_add(1, Ordering::AcqRel);
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let invoking_turn_id = point.turn_id();
        let invoking =
            session
                .turns
                .get(invoking_turn_id)
                .ok_or_else(|| StoreError::TurnNotFound {
                    session: session_id.to_string(),
                    turn: invoking_turn_id.to_string(),
                })?;
        let exclusive_before = match point {
            rsi_agent_session_protocol::ForkPoint::BeforeTurn { .. } => invoking.accepted_seq,
            rsi_agent_session_protocol::ForkPoint::ThroughTurn { .. } => invoking
                .terminal_seq
                .and_then(|seq| seq.checked_add(1))
                .ok_or_else(|| {
                    StoreError::Invalid(
                        "through-Turn fork requires a completed bounded source".into(),
                    )
                })?,
        };
        let mut completed = session
            .turns
            .iter()
            .filter_map(|(turn_id, turn)| {
                turn.terminal_seq
                    .filter(|terminal| *terminal < exclusive_before)
                    .map(|terminal| (terminal, turn.accepted_seq, turn_id))
            })
            .collect::<Vec<_>>();
        completed.sort_unstable();
        let available = u64::try_from(completed.len())
            .map_err(|_| StoreError::Corrupt("completed turn count exceeds u64".into()))?;
        let effective = match selection {
            ForkTurnSelection::None => 0,
            ForkTurnSelection::All => available,
            ForkTurnSelection::Last(count) => available.min(count),
        };
        let selected_count = usize::try_from(effective).map_err(|_| {
            StoreError::Corrupt("effective fork turn count does not fit memory".into())
        })?;
        let selected = &completed[completed.len().saturating_sub(selected_count)..];
        let (resolved_after_seq, resolved_terminal_seq) = selected
            .first()
            .zip(selected.last())
            .map_or((0, 0), |((_, accepted, _), (terminal, _, _))| {
                (accepted.saturating_sub(1), *terminal)
            });
        if effective > 0 {
            let selected_ids = selected
                .iter()
                .map(|(_, _, turn_id)| *turn_id)
                .collect::<BTreeSet<_>>();
            let interval_turns = session
                .turns
                .iter()
                .filter(|(_, turn)| {
                    turn.accepted_seq > resolved_after_seq
                        && turn.accepted_seq <= resolved_terminal_seq
                })
                .map(|(turn_id, _)| turn_id)
                .collect::<BTreeSet<_>>();
            let interval_fact_turns = session
                .facts
                .iter()
                .filter(|fact| {
                    fact.seq() > resolved_after_seq && fact.seq() <= resolved_terminal_seq
                })
                .filter_map(|fact| fact.body().turn_id())
                .collect::<BTreeSet<_>>();
            if interval_turns != selected_ids || interval_fact_turns != selected_ids {
                return Err(StoreError::Invalid(
                    "fork selection does not form a balanced contiguous completed-turn interval"
                        .into(),
                ));
            }
        }
        let terminal_prefix_sha256 = selected.last().map_or_else(
            || Ok(hex::encode(EMPTY_FACT_PREFIX_DIGEST)),
            |(_, _, turn_id)| {
                session
                    .turns
                    .get(*turn_id)
                    .and_then(|turn| turn.terminal_prefix_sha256.clone())
                    .ok_or_else(|| {
                        StoreError::Corrupt(
                            "completed in-memory Turn has no terminal-prefix digest".into(),
                        )
                    })
            },
        )?;
        let resolved_terminal_control_seq = selected.last().map_or_else(
            || Ok(0),
            |(_, _, turn_id)| {
                session
                    .turns
                    .get(*turn_id)
                    .and_then(|turn| turn.terminal_control_seq)
                    .ok_or_else(|| {
                        StoreError::Corrupt(
                            "completed Turn has no terminal control boundary".into(),
                        )
                    })
            },
        )?;
        Ok(StoreForkBoundary {
            resolved_terminal_control_seq,
            resolved_after_seq,
            resolved_terminal_seq,
            terminal_prefix_sha256,
            effective_turns: effective,
        })
    }

    async fn list_open_turns(
        &self,
        session_id: &SessionId,
        after_accepted_seq: u64,
        limit: usize,
    ) -> Result<StoreOpenTurnPage> {
        self.open_turn_reads.fetch_add(1, Ordering::Relaxed);
        validate_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.as_str().into()))?;
        let durable_seq = session.facts.last().map_or(0, |fact| fact.seq());
        if after_accepted_seq > durable_seq {
            return Err(StoreError::Invalid(
                "open-turn cursor exceeds the durable tail".into(),
            ));
        }
        let mut turns = session
            .turns
            .iter()
            .filter_map(|(turn_id, boundary)| {
                (boundary.terminal_seq.is_none() && boundary.accepted_seq > after_accepted_seq)
                    .then_some(StoreOpenTurn {
                        turn_id: turn_id.clone(),
                        accepted_seq: boundary.accepted_seq,
                    })
            })
            .collect::<Vec<_>>();
        turns.sort_by_key(|turn| turn.accepted_seq);
        let has_more = turns.len() > limit;
        turns.truncate(limit);
        let page = StoreOpenTurnPage {
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            after_accepted_seq,
            turns,
            durable_seq,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn list_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage> {
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut sessions = state
            .sessions
            .keys()
            .filter(|session| after.is_none_or(|after| *session > after))
            .take(limit + 1)
            .cloned()
            .collect::<Vec<_>>();
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        let page = StoreSessionPage {
            after: after.cloned(),
            sessions,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn list_recent_sessions(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        after: Option<&StoreRecentSessionCursor>,
        limit: usize,
        edited_domain: Option<&str>,
    ) -> Result<StoreRecentSessionPage> {
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut sessions = state
            .recent_sessions
            .iter()
            .rev()
            .filter(|(created_at_ms, session_id)| {
                after.is_none_or(|after| {
                    (*created_at_ms, session_id) < (after.created_at_ms, &after.session_id)
                })
            })
            .filter(|(_, id)| {
                let session = state.sessions.get(id).expect("indexed Session");
                locations.contains(session.header.coordinates().location())
                    && edited_domain.is_none_or(|id| {
                        session
                            .domain_versions
                            .get(id)
                            .and_then(|v| v.last())
                            .is_some_and(|head| {
                                head.revision.get() > 1
                                    && session
                                        .domain_removals
                                        .get(id)
                                        .and_then(|cuts| cuts.last())
                                        .is_none_or(|cut| *cut < head.control_seq)
                            })
                    })
            })
            .take(limit + 1)
            .map(|(_, session_id)| {
                let session = state
                    .sessions
                    .get(session_id)
                    .expect("recent index references its Session");
                StoreRecentSession {
                    prompt_title: session.prompt_title.clone(),
                    working_directory: session.working_directory.clone(),
                    header: session.header.clone(),
                    last_activity_ms: session.last_activity_ms,
                    durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
                    durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
                }
            })
            .collect::<Vec<_>>();
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        let page = StoreRecentSessionPage {
            after: after.cloned(),
            sessions,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn list_open_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreSessionPage> {
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut sessions = state
            .sessions
            .iter()
            .filter(|(session_id, session)| {
                after.is_none_or(|after| *session_id > after)
                    && session
                        .turns
                        .values()
                        .any(|boundary| boundary.terminal_seq.is_none())
            })
            .map(|(session_id, _)| session_id.clone())
            .take(limit + 1)
            .collect::<Vec<_>>();
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        let page = StoreSessionPage {
            after: after.cloned(),
            sessions,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn list_ready_messages(
        &self,
        root_session_id: &SessionId,
        after: Option<&StoreReadyMessageCursor>,
        limit: usize,
    ) -> Result<StoreReadyMessagePage> {
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = state
            .ready_messages
            .iter()
            .filter(|((root, _, id, _), _)| {
                root == root_session_id && !state.sessions[id].inbox_paused
            })
            .map(|(_, message)| message.clone())
            .filter(|message| {
                after.is_none_or(|after| {
                    (
                        message.timestamp_ms,
                        &message.session_id,
                        message.control_seq,
                    ) > (after.timestamp_ms, &after.session_id, after.control_seq)
                })
            })
            .collect::<Vec<_>>();
        all.sort_by(|left, right| {
            (left.timestamp_ms, &left.session_id, left.control_seq).cmp(&(
                right.timestamp_ms,
                &right.session_id,
                right.control_seq,
            ))
        });
        let has_more = all.len() > limit;
        all.truncate(limit);
        let page = StoreReadyMessagePage {
            after: after.cloned(),
            messages: all,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn read_inbox_control_state(
        &self,
        session_id: &SessionId,
        include_pending: bool,
    ) -> Result<rsi_agent_store_protocol::StoreInboxControlState> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let mut pending = if include_pending {
            state
                .agent_messages
                .iter()
                .filter(|((id, _), entry)| {
                    id == session_id && matches!(entry.state, StoreAgentMessageState::Pending)
                })
                .map(|((_, id), entry)| (entry.accepted_control_seq, id))
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        pending.sort_unstable_by_key(|(seq, _)| *seq);
        if pending.len() > rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES {
            return Err(StoreError::Corrupt(
                "pending inbox exceeds its bound".into(),
            ));
        }
        Ok(rsi_agent_store_protocol::StoreInboxControlState {
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            inbox_paused: session.inbox_paused,
            has_open_turn: session
                .turns
                .values()
                .any(|turn| turn.terminal_seq.is_none()),
            has_active_activation: state.active_activations.contains_key(session_id),
            has_waking_message: !session.inbox_paused
                && state
                    .ready_keys
                    .keys()
                    .any(|(candidate, _)| candidate == session_id),
            pending_message_ids: pending.into_iter().map(|(_, id)| id.clone()).collect(),
        })
    }

    async fn inspect_session(
        &self,
        session_id: &SessionId,
    ) -> Result<rsi_agent_store_protocol::StoreSessionInspection> {
        use rsi_agent_store_protocol::{StorePendingMessage, StoreSessionInspection};
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let mut pending = state
            .agent_messages
            .iter()
            .filter(|((candidate, _), entry)| {
                candidate == session_id && matches!(entry.state, StoreAgentMessageState::Pending)
            })
            .map(|(_, entry)| StorePendingMessage {
                queue_slot: entry.queue_slot.clone(),
                source_kind: entry.message.source.kind(),
                has_turn_options: entry.message.options
                    != rsi_agent_session_protocol::MessageOptions::default(),
                permits_promotion: entry.permits_promotion(),
                message_id: entry.message.message_id.clone(),
                delivery: entry.delivery,
                target: entry.target,
                bound_turn_id: entry.bound_turn_id.clone(),
                accepted_control_seq: entry.accepted_control_seq,
            })
            .collect::<Vec<_>>();
        pending.sort_by_key(|entry| entry.accepted_control_seq);
        let inspection = StoreSessionInspection {
            header: session.header.clone(),
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            pending,
            active_turn_id: session
                .turns
                .iter()
                .filter(|(_, turn)| turn.terminal_seq.is_none())
                .min_by_key(|(_, turn)| turn.accepted_seq)
                .map(|(id, _)| id.clone()),
            activation_phase: state
                .active_activations
                .get(session_id)
                .map(|activation| activation.phase),
            tree: memory_agent_subtree(&state, session_id)?,
        };
        inspection.validate()?;
        Ok(inspection)
    }

    async fn agent_message_exists(&self, session: &SessionId, message: &MessageId) -> Result<bool> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.sessions.contains_key(session) {
            return Err(StoreError::NotFound(session.to_string()));
        }
        Ok(state
            .agent_messages
            .contains_key(&(session.clone(), message.clone())))
    }

    async fn read_mailbox_selection(
        &self,
        session_id: &SessionId,
        selection: rsi_agent_store_protocol::MailboxSelection,
    ) -> Result<rsi_agent_store_protocol::StoreMailboxSelection> {
        use rsi_agent_store_protocol::{
            MailboxSelection, StoreMailboxSelection, StoreSelectedMessage,
        };
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let selected = selection
            .message()
            .and_then(|id| state.agent_messages.get(&(session_id.clone(), id.clone())))
            .cloned();
        let mut pending = Vec::new();
        let mut has_ordinary_pending_turn = false;
        if !matches!(selection, MailboxSelection::Exact(_)) {
            for ((candidate, _), entry) in &state.agent_messages {
                if candidate != session_id || entry.state != StoreAgentMessageState::Pending {
                    continue;
                }
                let source_kind = entry.message.source.kind();
                has_ordinary_pending_turn |= matches!(
                    selection,
                    MailboxSelection::Wake(_) | MailboxSelection::Step
                ) && entry.target == MessageTarget::NextTurn
                    && source_kind
                        != rsi_agent_session_protocol::AgentMessageSourceKind::Continuation;
                let include = matches!(selection, MailboxSelection::Submit(_))
                    || entry.target == MessageTarget::NextStep
                    || selected.as_ref().is_some_and(|waking| {
                        entry.message.message_id == waking.message.message_id
                            || matches!((&entry.message.source, &waking.message.source),
                                (AgentMessageSource::Command { source: candidate }, AgentMessageSource::Command { source })
                                if candidate.request_id == source.request_id && candidate.invocation_sha256 == source.invocation_sha256)
                    });
                if include {
                    pending.push(StoreSelectedMessage {
                        message_id: entry.message.message_id.clone(),
                        target: entry.target,
                        source_kind,
                        accepted_control_seq: entry.accepted_control_seq,
                    });
                }
            }
        }
        pending.sort_unstable_by_key(|entry| entry.accepted_control_seq);
        let result = StoreMailboxSelection {
            inbox_paused: session.inbox_paused,
            has_ordinary_pending_turn,
            selected,
            pending,
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
        };
        result.validate()?;
        Ok(result)
    }

    async fn read_agent_mailbox(
        &self,
        session_id: &SessionId,
        query: MailboxRead,
    ) -> Result<StoreAgentMailbox> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let durable_control_seq = session.controls.last().map_or(0, AgentControlRecord::seq);
        let durable_fact_seq = session.facts.last().map_or(0, |fact| fact.seq());
        let selected = match query {
            MailboxRead::WithMessage(id) => {
                state.agent_messages.get(&(session_id.clone(), id)).cloned()
            }
            MailboxRead::All => None,
        };
        let mut pending = state
            .agent_messages
            .iter()
            .filter_map(|((candidate, _), entry)| {
                (candidate == session_id && matches!(entry.state, StoreAgentMessageState::Pending))
                    .then_some(entry)
            })
            .collect::<Vec<_>>();
        pending.sort_by_key(|entry| entry.accepted_control_seq);
        let pending_count = pending.len();
        let mut encoded_bytes = 0_usize;
        let mut bounded = Vec::new();
        for entry in pending {
            let projected = encoded_bytes
                .checked_add(entry.encoded_message_bytes)
                .ok_or_else(|| StoreError::Corrupt("mailbox byte count overflowed".into()))?;
            if projected > MAXIMUM_STORE_MAILBOX_PAGE_BYTES {
                break;
            }
            encoded_bytes = projected;
            bounded.push(entry.clone());
        }
        let mailbox = StoreAgentMailbox {
            inbox_paused: state.sessions[session_id].inbox_paused,
            selected,
            pending: bounded,
            pending_count,
            durable_control_seq,
            durable_fact_seq,
        };
        mailbox.validate()?;
        Ok(mailbox)
    }

    async fn read_agent_mailbox_summary(
        &self,
        session_id: &SessionId,
    ) -> Result<StoreAgentMailboxSummary> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get(session_id)
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        let mut pending_count = 0;
        let mut first_step: Option<&StoreAgentMessage> = None;
        let mut injected_commands = 0;
        let mut promotable = Vec::new();
        let mut continuations = Vec::new();
        for ((candidate, _), entry) in &state.agent_messages {
            if candidate != session_id || !matches!(entry.state, StoreAgentMessageState::Pending) {
                continue;
            }
            pending_count += 1;
            if matches!(
                entry.message.source,
                AgentMessageSource::Continuation { .. }
            ) {
                continuations.push((entry.accepted_control_seq, entry.message.message_id.clone()));
            }
            if entry.target != MessageTarget::NextStep {
                continue;
            }
            if entry.delivery == rsi_agent_session_protocol::MessageDelivery::NextStep
                && matches!(entry.message.source, AgentMessageSource::Command { .. })
            {
                injected_commands += 1;
            }
            if first_step
                .is_none_or(|first| entry.accepted_control_seq < first.accepted_control_seq)
            {
                first_step = Some(entry);
            }
            if !entry.wake_required && entry.permits_promotion() {
                promotable.push((entry.accepted_control_seq, entry.message.message_id.clone()));
            }
        }
        promotable.sort_by_key(|(control_seq, _)| *control_seq);
        continuations.sort_by_key(|(control_seq, _)| *control_seq);
        let summary = StoreAgentMailboxSummary {
            inbox_paused: session.inbox_paused,
            first_pending_step_source: first_step.map(|entry| entry.message.source.kind()),
            injected_commands,
            pending_count,
            pending_promotable_message_ids: promotable.into_iter().map(|(_, id)| id).collect(),
            pending_continuation_ids: continuations.into_iter().map(|(_, id)| id).collect(),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
        };
        summary.validate()?;
        Ok(summary)
    }

    async fn list_agent_children(
        &self,
        parent_session_id: &SessionId,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreAgentChildPage> {
        validate_session_read_limit(limit)?;
        if self.should_fail_agent_tree_read(parent_session_id) {
            return Err(StoreError::Io("injected Agent tree-read failure".into()));
        }
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut children = state
            .agent_children
            .iter()
            .filter(|((parent, child), _)| {
                parent == parent_session_id && after.is_none_or(|after| child > after)
            })
            .map(|(_, child)| child.clone())
            .take(limit + 1)
            .collect::<Vec<_>>();
        let has_more = children.len() > limit;
        children.truncate(limit);
        let page = StoreAgentChildPage {
            after: after.cloned(),
            children,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn read_agent_subtree_snapshot(
        &self,
        parent_session_id: &SessionId,
    ) -> Result<StoreAgentSubtreeSnapshot> {
        if self.should_fail_agent_tree_read(parent_session_id) {
            return Err(StoreError::Io("injected Agent tree-read failure".into()));
        }
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        memory_agent_subtree(&state, parent_session_id)
    }

    async fn list_ready_roots(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreReadyRootPage> {
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut roots = state
            .ready_messages
            .keys()
            .filter(|(_, _, id, _)| !state.sessions[id].inbox_paused)
            .map(|(root, _, _, _)| root)
            .filter(|root| after.is_none_or(|after| *root > after))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .take(limit + 1)
            .collect::<Vec<_>>();
        let has_more = roots.len() > limit;
        roots.truncate(limit);
        let page = StoreReadyRootPage {
            after: after.cloned(),
            roots,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn active_activation(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<StoreActiveActivation>> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.sessions.contains_key(session_id) {
            return Err(StoreError::NotFound(session_id.to_string()));
        }
        Ok(state.active_activations.get(session_id).cloned())
    }

    async fn completion_reservation_count(&self, parent_session_id: &SessionId) -> Result<usize> {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(memory_completion_reservations(&state, parent_session_id))
    }

    async fn list_waiting_activations(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> Result<StoreWaitingActivationPage> {
        validate_session_read_limit(limit)?;
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut sessions = state
            .active_activations
            .iter()
            .filter(|(session_id, activation)| {
                activation.phase == StoreActivationPhase::WaitingForDescendants
                    && after.is_none_or(|after| *session_id > after)
            })
            .map(|(session_id, _)| session_id.clone())
            .take(limit + 1)
            .collect::<Vec<_>>();
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        let page = StoreWaitingActivationPage {
            after: after.cloned(),
            sessions,
            has_more,
        };
        page.validate()?;
        Ok(page)
    }

    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> Result<Option<StoredContextCheckpoint>> {
        let checkpoint = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get(session_id)
            .map(|session| session.checkpoint.clone())
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        checkpoint
            .map(|mut checkpoint| {
                let admitted = reservation
                    .reserve(checkpoint.bytes.len())
                    .map_err(StoreError::read_admission)?;
                checkpoint.bytes = checkpoint.bytes.with_retention(admitted);
                Ok(checkpoint)
            })
            .transpose()
    }

    async fn write_context_checkpoint(&self, write: WriteContextCheckpoint) -> Result<()> {
        write.validate()?;
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = state
            .sessions
            .get_mut(&write.session_id)
            .ok_or_else(|| StoreError::NotFound(write.session_id.to_string()))?;
        let actual = session.facts.last().map_or(0, |fact| fact.seq());
        if actual != write.expected_durable_seq {
            return Err(StoreError::Conflict {
                expected: write.expected_durable_seq,
                actual,
            });
        }
        if write.checkpoint.header_fingerprint
            != session.header.fingerprint().map_err(|error| {
                StoreError::Corrupt(format!("stored session header is invalid: {error}"))
            })?
        {
            return Err(StoreError::Invalid(
                "checkpoint header fingerprint differs from the durable session".into(),
            ));
        }
        if write.checkpoint.fact_prefix_sha256 != hex::encode(session.fact_prefix_digest) {
            return Err(StoreError::Invalid(
                "checkpoint Fact-prefix digest differs from the durable session".into(),
            ));
        }
        session.checkpoint = Some(write.checkpoint);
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
        let reference = CasObjectRef {
            sha256: hex::encode(Sha256::digest(&bytes)),
            byte_len: bytes.len() as u64,
        };
        reference.validate()?;
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cas
            .entry(reference.sha256.clone())
            .or_insert_with(|| bytes.clone());
        rsi_agent_store_protocol::PreparedCasObject::new(reference, bytes)
    }

    async fn retain_cas(
        &self,
        object: &CasObjectRef,
    ) -> Result<rsi_agent_store_protocol::PreparedCasObject> {
        object.validate()?;
        let bytes = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cas
            .get(&object.sha256)
            .cloned()
            .ok_or_else(|| StoreError::NotFound(object.sha256.clone()))?;
        if bytes.len() as u64 != object.byte_len {
            return Err(StoreError::Corrupt(
                "CAS registration length differs".into(),
            ));
        }
        rsi_agent_store_protocol::PreparedCasObject::new(object.clone(), bytes)
    }

    async fn read_cas(
        &self,
        object: &CasObjectRef,
        admission: rsi_api_protocol::ByteAdmission,
    ) -> Result<rsi_api_protocol::RetainedBytes> {
        let pause = self.cas_read_pause.lock().unwrap().take();
        if let Some((entered, release)) = pause {
            let _ = entered.send(());
            let _ = release.await;
        }
        object.validate()?;
        let bytes = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cas
            .get(&object.sha256)
            .cloned()
            .ok_or_else(|| StoreError::NotFound(object.sha256.clone()))?;
        if bytes.len() as u64 != object.byte_len
            || hex::encode(Sha256::digest(&bytes)) != object.sha256
        {
            return Err(StoreError::Corrupt(
                "CAS bytes do not match their reference".into(),
            ));
        }
        admission
            .reserve(bytes.len())
            .and_then(|reservation| reservation.copy(&bytes))
            .map_err(StoreError::read_admission)
    }
}

fn domain_cut(session: &MemorySession, horizon: u64) -> u64 {
    session
        .domain_versions
        .values()
        .filter_map(|versions| {
            versions
                .partition_point(|head| head.control_seq <= horizon)
                .checked_sub(1)
                .map(|index| versions[index].control_seq)
        })
        .chain(session.domain_removals.values().filter_map(|cuts| {
            cuts.partition_point(|seq| *seq <= horizon)
                .checked_sub(1)
                .map(|index| cuts[index])
        }))
        .max()
        .unwrap_or(0)
}

fn domain_control(session: &MemorySession, seq: u64) -> Result<&AgentControlRecord> {
    let index = seq
        .checked_sub(1)
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(|| StoreError::Corrupt("invalid domain control position".into()))?;
    session
        .controls
        .get(index)
        .filter(|record| record.seq() == seq)
        .ok_or_else(|| StoreError::Corrupt("domain control is absent".into()))
}

fn apply_domain_updates(
    session: &mut MemorySession,
    minimum_fact_seq: u64,
    controls: &[AgentControlRecord],
) -> Result<()> {
    for record in controls {
        let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
            continue;
        };
        if let Some(request) = commit.request_id()
            && session.domain_requests.contains_key(request)
        {
            return Err(StoreError::DomainRequestConflict {
                request_id: request.to_string(),
            });
        }
        if let Some(turn_id) = commit.source().turn_id() {
            let live = session.turns.get(turn_id).is_some_and(|turn| {
                turn.terminal_seq
                    .is_none_or(|terminal| terminal >= minimum_fact_seq)
            });
            if !live {
                return Err(StoreError::Invalid(
                    "domain mutation has no open originating Turn".into(),
                ));
            }
        }
        if let Some(turn_id) = commit
            .source()
            .turn_id()
            .filter(|_| commit.request_id().is_some())
        {
            let usage = session.domain_usage.entry(turn_id.clone()).or_default();
            usage.0 = usage
                .0
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("domain record count overflow".into()))?;
            usage.1 = usage
                .1
                .checked_add(record.encoded_len() as u64)
                .ok_or_else(|| StoreError::Invalid("domain byte count overflow".into()))?;
        }
        let heads = current_domain_heads(session);
        let next = rsi_agent_store_protocol::domain_heads_after(&heads, record.seq(), commit)?;
        if commit.source().is_generation() {
            session.generation_selections.insert(record.seq());
        }
        for removed in commit.removed() {
            session
                .domain_removals
                .entry(removed.id().into())
                .or_default()
                .push(record.seq());
        }
        for head in next
            .into_iter()
            .filter(|head| head.control_seq == record.seq())
        {
            session
                .domain_versions
                .entry(head.identity.id().into())
                .or_default()
                .push(head);
        }
        if let Some(request) = commit.request_id() {
            session
                .domain_requests
                .insert(request.clone(), record.seq());
        }
    }
    Ok(())
}

fn current_domain_heads(session: &MemorySession) -> Vec<rsi_agent_store_protocol::StoreDomainHead> {
    session
        .domain_versions
        .values()
        .filter_map(|versions| versions.last().cloned())
        .filter(|head| {
            session
                .domain_removals
                .get(head.identity.id())
                .is_none_or(|cuts| cuts.last().is_none_or(|cut| *cut < head.control_seq))
        })
        .collect()
}

fn validate_cas_references(
    state: &MemoryState,
    facts: &[Arc<SessionFact>],
    controls: &[AgentControlRecord],
) -> Result<()> {
    let projections = facts
        .iter()
        .map(|fact| rsi_agent_store_protocol::fact_references(fact))
        .chain(
            controls
                .iter()
                .map(rsi_agent_store_protocol::control_references),
        );
    for references in projections {
        for reference in references?.iter() {
            if let rsi_agent_session_protocol::DurableReference::Cas { sha256, byte_len } =
                reference
            {
                let bytes = state
                    .cas
                    .get(sha256)
                    .ok_or_else(|| StoreError::NotFound(sha256.clone()))?;
                if bytes.len() as u64 != *byte_len {
                    return Err(StoreError::Corrupt("canonical CAS length differs".into()));
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // Keep the mechanical atomic-append mirror auditable as one transaction state transition.
fn apply_atomic_memory_append(
    state: &mut MemoryState,
    mut append: AtomicSessionAppend,
) -> Result<StoreSessionWatermarks> {
    // The test Store retains logical Facts. Production SQLite resolves this
    // same suffix one body at a time instead of collecting expanded payloads.
    let mut domain_facts = if append.has_referenced_claims() {
        rsi_agent_store_protocol::StoreDomainFactCheck::new(&append.controls)
    } else {
        None
    };
    let facts = append
        .fact_suffix()?
        .into_iter()
        .map(|item| match item {
            rsi_agent_store_protocol::StoreFactAppend::Inline(fact) => Ok(Arc::clone(fact)),
            rsi_agent_store_protocol::StoreFactAppend::Claimed(claim) => {
                let entry = state
                    .agent_messages
                    .get(&(append.session_id.clone(), claim.message_id.clone()))
                    .ok_or_else(|| StoreError::Corrupt("claim acceptance is absent".into()))?;
                entry.validate_claim_turn(claim.turn_id)?;
                claim.materialize(entry.message.clone()).map(Arc::new)
            }
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(mut domain_facts) = domain_facts.take() {
        for fact in &facts {
            domain_facts.push(fact)?;
        }
        domain_facts.finish()?;
    }
    append.facts = facts;
    validate_cas_references(state, &append.facts, &append.controls)?;
    let activity = rsi_agent_store_protocol::appended_activity(
        append.header.as_ref(),
        &append.facts,
        &append.controls,
    );
    let previous = state
        .sessions
        .get(&append.session_id)
        .map(|session| session.last_activity_ms);
    let session_id = append.session_id.clone();
    let minimum_claimed_fact_seq = append
        .expected_fact_seq
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Fact sequence is exhausted".into()))?;
    if let Some(session) = state.sessions.get_mut(&session_id) {
        session.admit_header(append.header.as_ref())?;
        let actual_fact = session.facts.last().map_or(0, |fact| fact.seq());
        let actual_control = session.controls.last().map_or(0, AgentControlRecord::seq);
        if actual_fact != append.expected_fact_seq {
            return Err(StoreError::Conflict {
                expected: append.expected_fact_seq,
                actual: actual_fact,
            });
        }
        if actual_control != append.expected_control_seq {
            return Err(StoreError::ControlConflict {
                session: session_id.to_string(),
                expected: append.expected_control_seq,
                actual: actual_control,
            });
        }
        let (turn_updates, fact_digest) = index_appended_turns(
            &append.session_id,
            &session.facts,
            &session.turns,
            &append.facts,
            session.fact_prefix_digest,
        )?;
        let model_coordinates = index_model_coordinates(&session.model_coordinates, &append.facts)?;
        session.last_activity_ms = session.last_activity_ms.max(activity);
        session.model_coordinates.extend(model_coordinates);
        if session.prompt_title.is_none() {
            session.prompt_title = first_prompt_title(&append.facts);
        }
        session.facts.extend(append.facts);
        session.turns.extend(turn_updates);
        session.fact_prefix_digest = fact_digest;
        session.controls.extend(append.controls.clone());
        session.control_fact_cursors.extend(std::iter::repeat_n(
            session.facts.last().map_or(0, |fact| fact.seq()),
            append.controls.len(),
        ));
    } else {
        let header = append
            .header
            .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
        validate_memory_agent_node(state, &header)?;
        let (turns, fact_digest) = index_appended_turns(
            &append.session_id,
            &[],
            &BTreeMap::new(),
            &append.facts,
            EMPTY_FACT_PREFIX_DIGEST,
        )?;
        let model_coordinates = index_model_coordinates(&BTreeSet::new(), &append.facts)?;
        state
            .recent_sessions
            .insert((header.created_at_ms(), session_id.clone()));
        index_agent_child(state, &header);
        state.sessions.insert(
            session_id.clone(),
            MemorySession {
                prompt_title: first_prompt_title(&append.facts),
                last_activity_ms: activity,
                model_coordinates,
                control_fact_cursors: vec![
                    append
                        .facts
                        .last()
                        .map_or(append.expected_fact_seq, |fact| fact.seq());
                    append.controls.len()
                ],
                facts: append.facts,
                turns,
                fact_prefix_digest: fact_digest,
                controls: append.controls.clone(),
                ..MemorySession::blank(header)
            },
        );
    }
    for (index, record) in append.controls.iter().enumerate() {
        if let AgentControlRecordBody::MessageDiscarded { message_id, .. } = record.body()
            && let Some(AgentControlRecordBody::QueueMutationRecorded { receipt }) =
                append.controls.get(index + 1).map(AgentControlRecord::body)
            && receipt.outcome == rsi_agent_session_protocol::QueueMutationOutcome::Withdrawn
        {
            let predecessor = state
                .agent_messages
                .get(&(session_id.clone(), message_id.clone()))
                .ok_or_else(|| StoreError::Corrupt("queue predecessor is absent".into()))?;
            rsi_agent_store_protocol::validate_queue_withdrawal(predecessor, receipt)?;
        }
        if let AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } = record.body() {
            let predecessor = state
                .agent_messages
                .get(&(session_id.clone(), predecessor_id.clone()))
                .ok_or_else(|| StoreError::Corrupt("queue predecessor is absent".into()))?;
            rsi_agent_store_protocol::validate_queue_successor(
                predecessor,
                record,
                &append.controls[index + 1],
                &append.controls[index + 2],
            )?;
        }
        let controls = std::slice::from_ref(record);
        apply_program_updates(state, &session_id, controls)?;
        apply_message_updates(state, &session_id, minimum_claimed_fact_seq, controls)?;
        apply_ready_updates(state, &session_id, controls)?;
        apply_activation_updates(state, &session_id, controls)?;
    }
    let session = state
        .sessions
        .get_mut(&session_id)
        .expect("atomic append installed or updated its session");
    apply_domain_updates(session, minimum_claimed_fact_seq, &append.controls)?;
    for record in &append.controls {
        match record.body() {
            AgentControlRecordBody::MessageFeedbackChanged { change } => {
                let previous = usize::try_from(record.seq() - 1).expect("in-memory control index");
                let head = feedback_at(session, change.message_seq, previous);
                rsi_agent_store_protocol::validate_feedback_append(change, head.as_ref(), || {
                    Ok(usize::try_from(change.message_seq.get() - 1)
                        .ok()
                        .and_then(|i| session.facts.get(i))
                        .is_some_and(|fact| fact.body().is_feedback_target()))
                })?;
            }
            AgentControlRecordBody::InboxPaused => session.inbox_paused = true,
            AgentControlRecordBody::WorkingDirectoryChanged { cwd } => {
                session.working_directory =
                    Some(rsi_agent_store_protocol::WorkingDirectoryChange::new(
                        session.header.coordinates().location(),
                        record.seq(),
                        cwd.clone(),
                    )?);
            }
            AgentControlRecordBody::InboxResumed => session.inbox_paused = false,
            _ => {}
        }
    }
    if let Some(record) = append.controls.iter().rev().find(|record| {
        matches!(
            record.body(),
            AgentControlRecordBody::ActivationSettled { .. }
        )
    }) {
        session.last_settled_control_seq = record.seq();
    }
    if let Some(record) = append.controls.last()
        && let AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id,
            terminal_fact_seq,
        } = record.body()
    {
        let boundary = session
            .turns
            .get_mut(turn_id)
            .ok_or_else(|| StoreError::Corrupt("terminal marker lost its Turn".into()))?;
        if boundary.terminal_seq != Some(*terminal_fact_seq)
            || boundary.terminal_control_seq.is_some()
        {
            return Err(StoreError::Corrupt(
                "terminal marker differs from its Fact".into(),
            ));
        }
        boundary.terminal_control_seq = Some(record.seq());
    }
    let result = StoreSessionWatermarks {
        session_id: session_id.clone(),
        durable_fact_seq: session.facts.last().map_or(0, |fact| fact.seq()),
        durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
    };
    index_activity(state, &session_id, previous);
    Ok(result)
}

fn apply_program_updates(
    state: &mut MemoryState,
    session_id: &SessionId,
    controls: &[AgentControlRecord],
) -> Result<()> {
    let occupied = state
        .agent_messages
        .iter()
        .filter(|((id, _), entry)| {
            id == session_id && matches!(entry.state, StoreAgentMessageState::Pending)
        })
        .count()
        + state
            .active_activations
            .values()
            .filter(|active| {
                active.parent_session_id.as_ref() == Some(session_id)
                    && active.completion_reserved_bytes.is_some()
            })
            .count();
    let session = state
        .sessions
        .get_mut(session_id)
        .expect("program update Session");
    for record in controls {
        if let AgentControlRecordBody::ProgramRun { run_id, event } = record.body() {
            if matches!(
                event,
                rsi_agent_session_protocol::ProgramRunEvent::Accepted { .. }
            ) && occupied >= rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES
            {
                return Err(StoreError::Invalid(
                    "program completion notice has no reserved mailbox slot".into(),
                ));
            }
            let previous = session.programs.get(run_id).map(|(head, _)| head);
            let head = rsi_agent_store_protocol::program_head_after(session_id, previous, record)?;
            if matches!(
                event,
                rsi_agent_session_protocol::ProgramRunEvent::Accepted { .. }
            ) && session
                .programs
                .values()
                .any(|(old, _)| !old.terminal || old.creator_turn_id == head.creator_turn_id)
            {
                return Err(StoreError::Invalid(
                    "program acceptance repeats a creator Turn or overlaps an unfinished run"
                        .into(),
                ));
            }
            let entry = session
                .programs
                .entry(run_id.clone())
                .or_insert_with(|| (head.clone(), Vec::new()));
            entry.0 = head;
            entry.1.push(record.seq());
        }
    }
    Ok(())
}

fn index_agent_child(state: &mut MemoryState, header: &SessionHeader) {
    if let Some(origin) = header.fork_origin() {
        state.agent_children.insert(
            (
                origin.parent.session_id().clone(),
                header.session_id().clone(),
            ),
            StoreAgentChild {
                session_id: header.session_id().clone(),
                path: origin.path.clone(),
                task_name: origin.task_name.clone(),
            },
        );
    }
}

fn validate_memory_agent_node(state: &MemoryState, header: &SessionHeader) -> Result<()> {
    let Some(origin) = header.fork_origin() else {
        return Ok(());
    };
    let parent = state
        .sessions
        .get(origin.parent.session_id())
        .ok_or_else(|| StoreError::Invalid("Agent parent session is not durable".into()))?;
    rsi_agent_store_protocol::validate_agent_parent(header, &parent.header)?;
    let child_count = state
        .sessions
        .values()
        .filter(|session| {
            session
                .header
                .fork_origin()
                .is_some_and(|candidate| candidate.root_session_id == origin.root_session_id)
        })
        .count();
    if child_count.saturating_add(1) >= rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES
    {
        return Err(StoreError::Invalid(
            "Agent tree exceeds its durable node bound".into(),
        ));
    }
    for ((parent_session_id, _), child) in &state.agent_children {
        let same_tree = state
            .sessions
            .get(&child.session_id)
            .and_then(|session| session.header.fork_origin())
            .is_some_and(|candidate| candidate.root_session_id == origin.root_session_id);
        if same_tree && child.path == origin.path {
            return Err(StoreError::Invalid(
                "Agent tree path is already present".into(),
            ));
        }
        if parent_session_id == origin.parent.session_id() && child.task_name == origin.task_name {
            return Err(StoreError::Invalid(
                "Agent task name is already present below its parent".into(),
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // Keep one closed atomic mailbox-index transition table auditable in source order.
fn apply_message_updates(
    state: &mut MemoryState,
    session_id: &SessionId,
    minimum_claimed_fact_seq: u64,
    controls: &[AgentControlRecord],
) -> Result<()> {
    for record in controls {
        match record.body() {
            AgentControlRecordBody::MessageSuccessor { predecessor_id, .. } => {
                let entry = state
                    .agent_messages
                    .get_mut(&(session_id.clone(), predecessor_id.clone()))
                    .ok_or_else(|| StoreError::Corrupt("queue predecessor is absent".into()))?;
                entry.state = StoreAgentMessageState::Discarded {
                    reason: rsi_agent_session_protocol::MessageDiscardReason::Replaced,
                    control_seq: record.seq(),
                };
            }
            AgentControlRecordBody::QueueMutationRecorded { receipt } => {
                let session = state
                    .sessions
                    .get_mut(session_id)
                    .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
                if session
                    .queue_mutations
                    .insert(receipt.operation_id.clone(), record.seq())
                    .is_some()
                {
                    return Err(StoreError::Invalid(
                        "queue receipt identity conflict".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageAccepted {
                message,
                delivery,
                bound_turn_id,
                root_session_id,
                target,
                wake_required,
            } => {
                let header = &state
                    .sessions
                    .get(session_id)
                    .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?
                    .header;
                let expected_root = header
                    .fork_origin()
                    .map_or(header.session_id(), |origin| &origin.root_session_id);
                if root_session_id != expected_root {
                    return Err(StoreError::Invalid(
                        "Agent message root differs from its target Session root".into(),
                    ));
                }
                let pending = state
                    .agent_messages
                    .iter()
                    .filter(|((candidate, _), entry)| {
                        candidate == session_id
                            && matches!(entry.state, StoreAgentMessageState::Pending)
                    })
                    .count();
                let reservations = memory_completion_reservations(state, session_id);
                if pending.saturating_add(reservations)
                    >= rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES
                {
                    return Err(StoreError::Invalid(
                        "mailbox exceeds its pending-message bound".into(),
                    ));
                }
                let queue_slot = state
                    .sessions
                    .get(session_id)
                    .and_then(|session| {
                        record
                            .seq()
                            .checked_sub(2)
                            .and_then(|index| usize::try_from(index).ok())
                            .and_then(|index| session.controls.get(index))
                    })
                    .and_then(|previous| match previous.body() {
                        AgentControlRecordBody::MessageSuccessor {
                            slot, successor_id, ..
                        } if successor_id == &message.message_id => Some(slot.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| {
                        rsi_agent_session_protocol::QueueSlot::initial(
                            &message.message_id,
                            record.timestamp_ms(),
                            record.seq(),
                        )
                    });
                state.queue_slots.insert(
                    (session_id.clone(), queue_slot.id.clone()),
                    message.message_id.clone(),
                );
                let key = (session_id.clone(), message.message_id.clone());
                if state
                    .agent_messages
                    .insert(
                        key,
                        StoreAgentMessage {
                            queue_slot,
                            delivery: *delivery,
                            bound_turn_id: bound_turn_id.clone(),
                            accepted_timestamp_ms: record.timestamp_ms(),
                            message: message.clone(),
                            encoded_message_bytes: serde_json::to_vec(message)
                                .map_err(|error| StoreError::Invalid(error.to_string()))?
                                .len(),
                            root_session_id: root_session_id.clone(),
                            target: *target,
                            wake_required: *wake_required,
                            accepted_control_seq: record.seq(),
                            state: StoreAgentMessageState::Pending,
                        },
                    )
                    .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "mailbox index repeats a message identity".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageClaimed {
                message_id,
                activation_id,
                turn_id,
                step_id,
                claimed_fact_seq,
            } => {
                let key = (session_id.clone(), message_id.clone());
                let message = state
                    .agent_messages
                    .get(&key)
                    .ok_or_else(|| {
                        StoreError::Corrupt("mailbox claim has no indexed message".into())
                    })?
                    .clone();
                if !matches!(message.state, StoreAgentMessageState::Pending) {
                    return Err(StoreError::Corrupt(
                        "mailbox claim references a non-pending message".into(),
                    ));
                }
                message.validate_claim_turn(turn_id)?;
                let fact = usize::try_from(*claimed_fact_seq)
                    .ok()
                    .and_then(|sequence| sequence.checked_sub(1))
                    .and_then(|index| {
                        state
                            .sessions
                            .get(session_id)
                            .and_then(|session| session.facts.get(index))
                    });
                validate_message_claim_fact(
                    &message.message,
                    turn_id,
                    step_id,
                    minimum_claimed_fact_seq,
                    fact.map(AsRef::as_ref),
                )?;
                let entry = state
                    .agent_messages
                    .get_mut(&key)
                    .expect("validated mailbox message remains indexed");
                entry.state = StoreAgentMessageState::Claimed {
                    activation_id: activation_id.clone(),
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                    claimed_fact_seq: *claimed_fact_seq,
                };
            }
            AgentControlRecordBody::MessagePromoted { message_id } => {
                let entry = state
                    .agent_messages
                    .get_mut(&(session_id.clone(), message_id.clone()))
                    .ok_or_else(|| {
                        StoreError::Corrupt("mailbox promotion has no indexed message".into())
                    })?;
                if !matches!(entry.state, StoreAgentMessageState::Pending)
                    || entry.target != MessageTarget::NextStep
                    || entry.wake_required
                    || !entry.permits_promotion()
                {
                    return Err(StoreError::Corrupt(
                        "mailbox promotion requires eligible pending next-Step input".into(),
                    ));
                }
                entry.target = MessageTarget::NextTurn;
                entry.wake_required = true;
            }
            AgentControlRecordBody::MessageDiscarded { message_id, reason } => {
                let entry = state
                    .agent_messages
                    .get_mut(&(session_id.clone(), message_id.clone()))
                    .ok_or_else(|| {
                        StoreError::Corrupt("mailbox discard has no indexed message".into())
                    })?;
                if !matches!(entry.state, StoreAgentMessageState::Pending) {
                    return Err(StoreError::Corrupt(
                        "mailbox discard references a non-pending message".into(),
                    ));
                }
                entry.state = StoreAgentMessageState::Discarded {
                    reason: *reason,
                    control_seq: record.seq(),
                };
            }
            AgentControlRecordBody::ActivationStarted { .. }
            | AgentControlRecordBody::ActivationWaitingForDescendants { .. }
            | AgentControlRecordBody::ActivationSettled { .. }
            | AgentControlRecordBody::WaitParked { .. }
            | AgentControlRecordBody::WaitResumed { .. }
            | AgentControlRecordBody::CompletionReserved { .. }
            | AgentControlRecordBody::TurnBoundaryRecorded { .. }
            | AgentControlRecordBody::DomainStateCommitted { .. }
            | AgentControlRecordBody::ProgramRun { .. }
            | AgentControlRecordBody::ProgramCompletionReserved { .. }
            | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::MessageFeedbackChanged { .. }
            | AgentControlRecordBody::WorkingDirectoryChanged { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed => {}
        }
    }
    Ok(())
}

fn validate_memory_activation_guards(
    state: &MemoryState,
    commit: &AtomicAgentCommit,
) -> Result<()> {
    for guard in &commit.required_active_activations {
        if state
            .active_activations
            .get(&guard.session_id)
            .is_none_or(|activation| activation.activation_id != guard.activation_id)
        {
            return Err(StoreError::ActivationGuardConflict {
                session: guard.session_id.to_string(),
            });
        }
    }
    Ok(())
}

fn validate_memory_quiescence_guard(
    state: &MemoryState,
    root: Option<&rsi_agent_store_protocol::AgentQuiescenceGuard>,
) -> Result<()> {
    if let Some(root) = root {
        let snapshot = memory_agent_subtree(state, &root.session_id)?;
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

#[allow(clippy::too_many_lines)] // One closed control vocabulary updates the activation projection in a single scan.
fn apply_activation_updates(
    state: &mut MemoryState,
    session_id: &SessionId,
    controls: &[AgentControlRecord],
) -> Result<()> {
    for record in controls {
        match record.body() {
            AgentControlRecordBody::ProgramCompletionReserved {
                activation_id,
                run_id,
                ordinal,
            } => {
                rsi_agent_store_protocol::validate_program_completion_sink(
                    &state.sessions[session_id].header,
                    run_id,
                    *ordinal,
                )?;
                let active = state
                    .active_activations
                    .get_mut(session_id)
                    .ok_or_else(|| StoreError::Corrupt("program sink has no activation".into()))?;
                if active.activation_id != *activation_id
                    || active.completion_reserved_bytes.is_some()
                    || active.completion_to_program
                {
                    return Err(StoreError::Invalid(
                        "program sink is already reserved or mismatched".into(),
                    ));
                }
                active.completion_to_program = true;
            }

            AgentControlRecordBody::ActivationStarted {
                activation_id,
                parent_session_id,
                root_session_id,
                path,
            } => {
                let header = &state
                    .sessions
                    .get(session_id)
                    .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?
                    .header;
                rsi_agent_store_protocol::validate_activation_lineage(
                    header,
                    root_session_id,
                    parent_session_id.as_ref(),
                    path,
                )?;
                if state.active_activations.contains_key(session_id) {
                    return Err(StoreError::Corrupt(
                        "activation start follows an unsettled activation".into(),
                    ));
                }
                state.active_activations.insert(
                    session_id.clone(),
                    StoreActiveActivation {
                        activation_id: activation_id.clone(),
                        parent_session_id: parent_session_id.clone(),
                        turn_id: None,
                        phase: StoreActivationPhase::Running,
                        completion_reserved_bytes: None,
                        completion_to_program: false,
                    },
                );
            }
            AgentControlRecordBody::ActivationWaitingForDescendants { activation_id } => {
                let activation = state
                    .active_activations
                    .get_mut(session_id)
                    .ok_or_else(|| {
                        StoreError::Corrupt("activation wait has no active activation".into())
                    })?;
                if &activation.activation_id != activation_id
                    || activation.phase != StoreActivationPhase::Running
                {
                    return Err(StoreError::Corrupt(
                        "activation wait does not match a running activation".into(),
                    ));
                }
                activation.phase = StoreActivationPhase::WaitingForDescendants;
            }
            AgentControlRecordBody::CompletionReserved {
                activation_id,
                parent_session_id,
                maximum_bytes,
            } => {
                let pending = state
                    .agent_messages
                    .iter()
                    .filter(|((candidate, _), entry)| {
                        candidate == parent_session_id
                            && matches!(entry.state, StoreAgentMessageState::Pending)
                    })
                    .count();
                let reservations = memory_completion_reservations(state, parent_session_id);
                if pending.saturating_add(reservations)
                    >= rsi_agent_session_protocol::MAXIMUM_PENDING_AGENT_MESSAGES
                {
                    return Err(StoreError::Invalid(
                        "parent mailbox has no completion-reservation capacity".into(),
                    ));
                }
                let activation = state
                    .active_activations
                    .get_mut(session_id)
                    .ok_or_else(|| {
                        StoreError::Corrupt(
                            "completion reservation has no active activation".into(),
                        )
                    })?;
                if &activation.activation_id != activation_id
                    || activation.parent_session_id.as_ref() != Some(parent_session_id)
                    || activation.completion_reserved_bytes.is_some()
                    || activation.completion_to_program
                {
                    return Err(StoreError::Corrupt(
                        "completion reservation disagrees with its active child".into(),
                    ));
                }
                activation.completion_reserved_bytes = Some(*maximum_bytes);
            }
            AgentControlRecordBody::MessageClaimed {
                activation_id,
                turn_id,
                ..
            } => {
                let activation = state
                    .active_activations
                    .get_mut(session_id)
                    .ok_or_else(|| {
                        StoreError::Corrupt("message claim has no active activation".into())
                    })?;
                if &activation.activation_id != activation_id
                    || activation
                        .turn_id
                        .as_ref()
                        .is_some_and(|active_turn| active_turn != turn_id)
                {
                    return Err(StoreError::Corrupt(
                        "message claim disagrees with its active activation".into(),
                    ));
                }
                activation.turn_id.get_or_insert_with(|| turn_id.clone());
            }
            AgentControlRecordBody::ActivationSettled { activation_id, .. } => {
                let activation = state.active_activations.get(session_id).ok_or_else(|| {
                    StoreError::Corrupt("activation settlement has no active activation".into())
                })?;
                if &activation.activation_id != activation_id
                    || activation.parent_session_id.is_some()
                        && activation.completion_reserved_bytes.is_none()
                        && !activation.completion_to_program
                        && state.sessions[session_id]
                            .header
                            .completion_parent()
                            .is_some()
                {
                    return Err(StoreError::Corrupt(
                        "activation settlement disagrees with its active reservation".into(),
                    ));
                }
                state.active_activations.remove(session_id);
            }
            AgentControlRecordBody::WaitParked {
                activation_id,
                turn_id,
                ..
            } => {
                let activation = state
                    .active_activations
                    .get_mut(session_id)
                    .ok_or_else(|| StoreError::Corrupt("parked wait has no activation".into()))?;
                if &activation.activation_id != activation_id
                    || activation.turn_id.as_ref() != Some(turn_id)
                    || activation.phase != StoreActivationPhase::Running
                {
                    return Err(StoreError::Corrupt(
                        "parked wait disagrees with its running activation".into(),
                    ));
                }
                activation.phase = StoreActivationPhase::Parked;
            }
            AgentControlRecordBody::WaitResumed {
                activation_id,
                turn_id,
                ..
            } => {
                let activation = state
                    .active_activations
                    .get_mut(session_id)
                    .ok_or_else(|| StoreError::Corrupt("resumed wait has no activation".into()))?;
                if &activation.activation_id != activation_id
                    || activation.turn_id.as_ref() != Some(turn_id)
                    || activation.phase != StoreActivationPhase::Parked
                {
                    return Err(StoreError::Corrupt(
                        "resumed wait disagrees with its parked activation".into(),
                    ));
                }
                activation.phase = StoreActivationPhase::Running;
            }
            AgentControlRecordBody::MessageAccepted {
                bound_turn_id: Some(bound),
                ..
            } => {
                if !state
                    .active_activations
                    .get(session_id)
                    .is_some_and(|active| {
                        active.turn_id.as_ref() == Some(bound)
                            && matches!(
                                active.phase,
                                StoreActivationPhase::Running | StoreActivationPhase::Parked
                            )
                    })
                {
                    return Err(StoreError::Invalid(
                        "steering binding requires the current activation Turn".into(),
                    ));
                }
            }
            AgentControlRecordBody::MessageAccepted {
                bound_turn_id: None,
                ..
            }
            | AgentControlRecordBody::MessagePromoted { .. }
            | AgentControlRecordBody::MessageDiscarded { .. }
            | AgentControlRecordBody::TurnBoundaryRecorded { .. }
            | AgentControlRecordBody::DomainStateCommitted { .. }
            | AgentControlRecordBody::MessageSuccessor { .. }
            | AgentControlRecordBody::QueueMutationRecorded { .. }
            | AgentControlRecordBody::ProgramRun { .. }
            | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::MessageFeedbackChanged { .. }
            | AgentControlRecordBody::WorkingDirectoryChanged { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed => {}
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "One ordered projection reducer covers every control variant without a second dispatch."
)]
fn apply_ready_updates(
    state: &mut MemoryState,
    session_id: &SessionId,
    controls: &[AgentControlRecord],
) -> Result<()> {
    for record in controls {
        match record.body() {
            AgentControlRecordBody::MessageAccepted {
                message,
                root_session_id,
                target,
                wake_required: true,
                ..
            } => {
                let message_key = (session_id.clone(), message.message_id.clone());
                if state.ready_keys.contains_key(&message_key) {
                    return Err(StoreError::Corrupt(
                        "ready index repeats a message identity".into(),
                    ));
                }
                let slot = &state
                    .agent_messages
                    .get(&message_key)
                    .ok_or_else(|| StoreError::Corrupt("ready message is absent".into()))?
                    .queue_slot;
                let key = (
                    root_session_id.clone(),
                    slot.timestamp_ms,
                    session_id.clone(),
                    slot.control_seq,
                );
                state.ready_messages.insert(
                    key.clone(),
                    StoreReadyMessage {
                        session_id: session_id.clone(),
                        message_id: message.message_id.clone(),
                        source_kind: message.source.kind(),
                        control_seq: slot.control_seq,
                        timestamp_ms: slot.timestamp_ms,
                        target: *target,
                    },
                );
                state.ready_keys.insert(message_key, key);
            }
            AgentControlRecordBody::MessageSuccessor {
                predecessor_id: message_id,
                ..
            }
            | AgentControlRecordBody::MessageClaimed { message_id, .. }
            | AgentControlRecordBody::MessageDiscarded { message_id, .. } => {
                let message_key = (session_id.clone(), message_id.clone());
                if let Some(key) = state.ready_keys.remove(&message_key) {
                    state.ready_messages.remove(&key);
                }
            }
            AgentControlRecordBody::MessagePromoted { message_id } => {
                let message_key = (session_id.clone(), message_id.clone());
                if state.ready_keys.contains_key(&message_key) {
                    return Err(StoreError::Corrupt(
                        "ready index repeats a promoted message identity".into(),
                    ));
                }
                let entry = state.agent_messages.get(&message_key).ok_or_else(|| {
                    StoreError::Corrupt("ready promotion has no indexed message".into())
                })?;
                let (timestamp_ms, control_seq) =
                    entry.promotion_order(record.timestamp_ms(), record.seq());
                let key = (
                    entry.root_session_id.clone(),
                    timestamp_ms,
                    session_id.clone(),
                    control_seq,
                );
                state.ready_messages.insert(
                    key.clone(),
                    StoreReadyMessage {
                        session_id: session_id.clone(),
                        message_id: message_id.clone(),
                        source_kind: entry.message.source.kind(),
                        control_seq,
                        timestamp_ms,
                        target: MessageTarget::NextTurn,
                    },
                );
                state.ready_keys.insert(message_key, key);
            }
            AgentControlRecordBody::MessageAccepted {
                wake_required: false,
                ..
            }
            | AgentControlRecordBody::ActivationStarted { .. }
            | AgentControlRecordBody::ActivationWaitingForDescendants { .. }
            | AgentControlRecordBody::ActivationSettled { .. }
            | AgentControlRecordBody::WaitParked { .. }
            | AgentControlRecordBody::WaitResumed { .. }
            | AgentControlRecordBody::CompletionReserved { .. }
            | AgentControlRecordBody::TurnBoundaryRecorded { .. }
            | AgentControlRecordBody::DomainStateCommitted { .. }
            | AgentControlRecordBody::ProgramRun { .. }
            | AgentControlRecordBody::QueueMutationRecorded { .. }
            | AgentControlRecordBody::ProgramCompletionReserved { .. }
            | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
            | AgentControlRecordBody::MessageFeedbackChanged { .. }
            | AgentControlRecordBody::WorkingDirectoryChanged { .. }
            | AgentControlRecordBody::InboxPaused
            | AgentControlRecordBody::InboxResumed => {}
        }
    }
    Ok(())
}

fn index_appended_turns(
    session_id: &SessionId,
    existing: &[Arc<SessionFact>],
    turns: &BTreeMap<TurnId, MemoryTurnBoundary>,
    facts: &[Arc<SessionFact>],
    mut prefix_digest: [u8; 32],
) -> Result<(BTreeMap<TurnId, MemoryTurnBoundary>, [u8; 32])> {
    let mut updates: BTreeMap<TurnId, MemoryTurnBoundary> = BTreeMap::new();
    for (index, fact) in facts.iter().enumerate() {
        if let SessionFactBody::ManualCompaction {
            command_id,
            effect_id,
            event,
        } = fact.body()
        {
            let previous = facts[..index].last().or_else(|| existing.last());
            let valid = if let Some(stage) = event.predecessor() {
                previous.is_some_and(|f| matches!(f.body(), SessionFactBody::ManualCompaction { command_id: c, effect_id: e, event: prior }
                    if c == command_id && e == effect_id && prior.stage() == stage))
            } else {
                matches!(event, rsi_agent_session_protocol::ManualCompactionEvent::Prepared(prepared) if &prepared.plan.session == session_id)
                    && !turns.iter().any(|(id, turn)| updates.get(id).unwrap_or(turn).terminal_seq.is_none())
                    && !updates.values().any(|turn| turn.terminal_seq.is_none())
                    && !existing.iter().chain(&facts[..index]).any(|f| matches!(f.body(), SessionFactBody::ManualCompaction { command_id: id, .. } if id == command_id))
            };
            if !valid {
                return Err(StoreError::Invalid(
                    "invalid standalone compaction boundary".into(),
                ));
            }
        }
        prefix_digest = advance_fact_prefix_digest(prefix_digest, fact)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let Some((role, turn_id)) = rsi_agent_store_protocol::store_fact_turn_role(fact.body())
        else {
            continue;
        };
        match role {
            StoreFactTurnRole::Acceptance => {
                if turns.contains_key(turn_id) || updates.contains_key(turn_id) {
                    return Err(StoreError::Corrupt(role.rejected_message().into()));
                }
                updates.insert(
                    turn_id.clone(),
                    MemoryTurnBoundary {
                        accepted_seq: fact.seq(),
                        terminal_seq: None,
                        terminal_prefix_sha256: None,
                        terminal_control_seq: None,
                    },
                );
            }
            StoreFactTurnRole::Terminal => {
                if !updates.contains_key(turn_id) {
                    let boundary = turns
                        .get(turn_id)
                        .cloned()
                        .ok_or_else(|| StoreError::Corrupt(role.rejected_message().into()))?;
                    updates.insert(turn_id.clone(), boundary);
                }
                let boundary = updates.get_mut(turn_id).expect("boundary was inserted");
                if boundary.terminal_seq.is_some() {
                    return Err(StoreError::Corrupt(role.rejected_message().into()));
                }
                boundary.terminal_seq = Some(fact.seq());
                boundary.terminal_prefix_sha256 = Some(hex::encode(prefix_digest));
            }
            StoreFactTurnRole::Event => {
                if updates
                    .get(turn_id)
                    .or_else(|| turns.get(turn_id))
                    .is_none_or(|boundary| boundary.terminal_seq.is_some())
                {
                    return Err(StoreError::Corrupt(role.rejected_message().into()));
                }
            }
        }
    }
    Ok((updates, prefix_digest))
}

fn memory_agent_subtree(
    state: &MemoryState,
    root: &SessionId,
) -> Result<StoreAgentSubtreeSnapshot> {
    let status = |id: &SessionId| -> Result<StoreAgentSessionStatus> {
        let session = state
            .sessions
            .get(id)
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        Ok(StoreAgentSessionStatus {
            inbox_paused: session.inbox_paused,
            last_settled_control_seq: session.last_settled_control_seq,
            session_id: id.clone(),
            durable_control_seq: session.controls.last().map_or(0, AgentControlRecord::seq),
            has_open_turn: session
                .turns
                .values()
                .any(|turn| turn.terminal_seq.is_none()),
            has_active_activation: state.active_activations.contains_key(id),
            has_active_program: session.programs.values().any(|(head, _)| !head.terminal),
            has_waking_message: !session.inbox_paused
                && state
                    .ready_keys
                    .keys()
                    .any(|(candidate, _)| candidate == id),
        })
    };
    let session = status(root)?;
    let mut visited = BTreeSet::from([root.clone()]);
    let mut pending = vec![root.clone()];
    let mut descendants = Vec::new();
    while let Some(parent) = pending.pop() {
        for ((candidate, id), child) in &state.agent_children {
            if candidate != &parent {
                continue;
            }
            if visited.len() >= rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES
                || !visited.insert(id.clone())
            {
                return Err(StoreError::Corrupt(
                    "Agent subtree exceeds its node bound or contains a cycle".into(),
                ));
            }
            pending.push(id.clone());
            descendants.push(StoreAgentDescendantStatus {
                execution_owner: state.sessions[id]
                    .header
                    .execution_owner()
                    .cloned()
                    .ok_or_else(|| StoreError::Corrupt("child execution owner is absent".into()))?,
                status: status(id)?,
                parent_session_id: parent.clone(),
                path: child.path.clone(),
                task_name: child.task_name.clone(),
            });
        }
    }
    descendants.sort_by(|left, right| left.status.session_id.cmp(&right.status.session_id));
    let snapshot = StoreAgentSubtreeSnapshot {
        session,
        descendants,
    };
    snapshot.validate()?;
    Ok(snapshot)
}

fn memory_completion_reservations(state: &MemoryState, parent: &SessionId) -> usize {
    state
        .active_activations
        .values()
        .filter(|active| {
            active.parent_session_id.as_ref() == Some(parent)
                && active.completion_reserved_bytes.is_some()
        })
        .count()
        + state.sessions.get(parent).map_or(0, |session| {
            session
                .programs
                .values()
                .filter(|(head, _)| !head.terminal)
                .count()
        })
}

fn index_activity(state: &mut MemoryState, session_id: &SessionId, previous: Option<u64>) {
    let session = &state.sessions[session_id];
    let coordinates = session.header.coordinates().clone();
    let entries = state.coordinate_activity.entry(coordinates).or_default();
    if let Some(previous) = previous {
        state
            .activity_sessions
            .remove(&(previous, session_id.clone()));
        entries.remove(&(previous, session_id.clone()));
    }
    let key = (session.last_activity_ms, session_id.clone());
    state.activity_sessions.insert(key.clone());
    entries.insert(key);
}

fn index_model_coordinates(
    existing: &BTreeSet<(TurnId, rsi_agent_session_protocol::EffectId, String)>,
    facts: &[Arc<SessionFact>],
) -> Result<BTreeSet<(TurnId, rsi_agent_session_protocol::EffectId, String)>> {
    let mut added = BTreeSet::new();
    for fact in facts {
        if let Some((turn_id, effect, role)) =
            rsi_agent_store_protocol::store_fact_model_coordinate(fact.body())
        {
            let coordinate = (turn_id.clone(), effect.clone(), role.to_owned());
            if existing.contains(&coordinate) || !added.insert(coordinate) {
                return Err(StoreError::Invalid(
                    "duplicate model effect coordinate".into(),
                ));
            }
        }
    }
    Ok(added)
}
