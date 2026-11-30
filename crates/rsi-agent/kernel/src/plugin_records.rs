//! Kernel-serialized `rsi.plugin-records` CAS reads, idle/active appends, and offline fork filtering.

use super::*;
use rsi_agent_session_protocol::{
    AppendPluginRecordsRequest, DomainMutationSource, DomainRevision, DomainSnapshot,
    DomainStateCommit, DomainStateUpdate, MAXIMUM_DOMAIN_CONTROL_BYTES,
    MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES, PLUGIN_RECORD_SEGMENT_TARGET_BYTES,
    PLUGIN_RECORDS_DOMAIN, PluginRecord, PluginRecordSegment, PluginRecordSegmentPage,
    PluginRecordSegmentRequest, PluginRecords, PluginRecordsAppendOutcome, PluginRecordsView,
    decode_plugin_record_segment, encode_plugin_record_segment,
};
use rsi_agent_store_protocol::{CasObjectRef, PreparedCasObject};

impl AgentKernel {
    pub(super) async fn read_plugin_records_view(
        &self,
        id: &SessionId,
    ) -> TurnResult<PluginRecordsView> {
        let pending = lock_state(&self.inner)
            .sessions
            .get(id)
            .is_some_and(|s| !s.pending.is_empty());
        if pending {
            self.flush_resident_admitted(id).await?;
        }
        let page = observation::read_domain_state_page_bounded(
            &self.inner,
            id,
            None,
            Some(PLUGIN_RECORDS_DOMAIN),
        )
        .await
        .map_err(turn_store_error)?;
        view_from_page(&page)
    }

    pub(super) async fn read_plugin_record_segment_page(
        &self,
        id: &SessionId,
        request: PluginRecordSegmentRequest,
    ) -> TurnResult<PluginRecordSegmentPage> {
        let view = self.read_plugin_records_view(id).await?;
        let producer_state = view
            .state
            .producers
            .get(&request.producer)
            .ok_or_else(|| TurnError::SessionNotFound(format!("producer {}", request.producer)))?;
        let segment = producer_state
            .segments
            .iter()
            .find(|seg| seg.first == request.first)
            .cloned()
            .ok_or_else(|| {
                TurnError::Invalid(format!(
                    "plugin-records segment at offset {} does not exist",
                    request.first
                ))
            })?;
        let byte_len_usize = usize::try_from(segment.byte_len)
            .map_err(|_| TurnError::Invalid("segment byte length overflow".into()))?;
        let object = CasObjectRef {
            sha256: segment.sha256.clone(),
            byte_len: segment.byte_len,
        };
        let budget = rsi_api_protocol::ByteBudget::new(MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES)
            .expect("positive plugin-records byte budget");
        let (bytes, _permit, _lease) = store_reads::read(
            &self.inner,
            id,
            byte_len_usize.max(1),
            true,
            move |store, _| async move { store.read_cas(&object, budget.into()).await },
        )
        .await
        .map_err(turn_store_error)?;
        let records = decode_plugin_record_segment(&segment, bytes.as_ref())
            .map_err(TurnError::Invalid)?;
        Ok(PluginRecordSegmentPage {
            producer: request.producer,
            segment,
            records,
        })
    }

    pub(super) async fn append_plugin_records_serialized(
        &self,
        id: &SessionId,
        request: AppendPluginRecordsRequest,
    ) -> TurnResult<PluginRecordsAppendOutcome> {
        request
            .validate()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let admission = self.inner.submission_admission.acquire(id).await?;
        let pending = lock_state(&self.inner)
            .sessions
            .get(id)
            .is_some_and(|s| !s.pending.is_empty());
        if pending {
            self.flush_resident_admitted(id).await?;
        }

        // Check DomainRequestId idempotency first.
        let req_id_clone = request.request_id.clone();
        let (existing, _permit, _lease) = store_reads::read(
            &self.inner,
            id,
            MAXIMUM_DOMAIN_CONTROL_BYTES,
            true,
            move |store, sid| async move { store.read_domain_request(&sid, &req_id_clone).await },
        )
        .await
        .map_err(turn_store_error)?;
        if let Some(record) = existing {
            let AgentControlRecordBody::DomainStateCommitted { commit } = record.body() else {
                return Err(TurnError::Invariant(
                    "domain request index resolved to non-domain control".into(),
                ));
            };
            if !matches!(
                commit.source(),
                DomainMutationSource::PluginRecords { producer } if producer == &request.producer
            ) {
                return Err(TurnError::Invalid(
                    "domain request_id already belongs to another mutation".into(),
                ));
            }
            let page = observation::read_domain_state_page_bounded(
                &self.inner,
                id,
                Some(record.seq()),
                Some(PLUGIN_RECORDS_DOMAIN),
            )
            .await
            .map_err(turn_store_error)?;
            let view = view_from_page(&page)?;
            return Ok(PluginRecordsAppendOutcome::Committed {
                control_seq: record.seq(),
                view,
            });
        }

        let page = observation::read_domain_state_page_bounded(
            &self.inner,
            id,
            None,
            Some(PLUGIN_RECORDS_DOMAIN),
        )
        .await
        .map_err(turn_store_error)?;
        let current_view = view_from_page(&page)?;
        if let Some(expected) = request.expected_revision
            && expected != current_view.revision
        {
            return Ok(PluginRecordsAppendOutcome::Conflict { view: current_view });
        }

        let durable_fact_seq = page.durable_fact_seq;
        let mut next_state = current_view.state;
        let producer_entry = next_state
            .producers
            .entry(request.producer.clone())
            .or_default();
        let prev_anchor = producer_entry
            .segments
            .last()
            .map_or(0, |seg| seg.last_fact_anchor);

        let mut prepared_cas: Vec<PreparedCasObject> = Vec::new();
        if !request.records.is_empty() {
            let first_anchor = request.records.first().expect("nonempty").fact_anchor;
            let last_anchor = request.records.last().expect("nonempty").fact_anchor;
            if first_anchor < prev_anchor {
                return Err(TurnError::Invalid(format!(
                    "plugin-records fact_anchor {first_anchor} precedes producer tail {prev_anchor}"
                )));
            }
            if last_anchor > durable_fact_seq {
                return Err(TurnError::Invalid(format!(
                    "plugin-records fact_anchor {last_anchor} exceeds durable Fact watermark {durable_fact_seq}"
                )));
            }
            let mut next_first = producer_entry.record_count();
            for chunk in pack_records(&request.records)? {
                let first_fa = chunk.first().expect("nonempty chunk").fact_anchor;
                let last_fa = chunk.last().expect("nonempty chunk").fact_anchor;
                let count = chunk.len() as u64;
                let (bytes, sha256) =
                    encode_plugin_record_segment(&chunk).map_err(TurnError::Invalid)?;
                let byte_len = bytes.len() as u64;
                let cas_obj = self
                    .inner
                    .store
                    .put_cas(Arc::from(bytes))
                    .await
                    .map_err(turn_store_error)?;
                if cas_obj.sha256 != sha256 || cas_obj.byte_len != byte_len {
                    return Err(TurnError::Invariant(
                        "Store CAS digest or length differed from encoded plugin-records segment"
                            .into(),
                    ));
                }
                prepared_cas.push(cas_obj);
                producer_entry.segments.push(PluginRecordSegment {
                    first: next_first,
                    count,
                    first_fact_anchor: first_fa,
                    last_fact_anchor: last_fa,
                    sha256,
                    byte_len,
                });
                next_first = next_first
                    .checked_add(count)
                    .ok_or_else(|| TurnError::Capacity)?;
            }
        }

        for session_ref in request.sessions {
            if !producer_entry.sessions.contains(&session_ref) {
                producer_entry.sessions.push(session_ref);
            }
        }
        if let Some(cp) = request.checkpoint {
            producer_entry.checkpoint = Some(cp);
        }

        // Retain existing segment CAS objects across commit if concurrent GC is active.
        for seg in next_state
            .producers
            .values()
            .flat_map(|p| p.segments.iter())
        {
            if !prepared_cas
                .iter()
                .any(|c| c.sha256 == seg.sha256 && c.byte_len == seg.byte_len)
            {
                let retained = self
                    .inner
                    .store
                    .retain_cas(&CasObjectRef {
                        sha256: seg.sha256.clone(),
                        byte_len: seg.byte_len,
                    })
                    .await
                    .map_err(turn_store_error)?;
                prepared_cas.push(retained);
            }
        }

        let snapshot = next_state
            .to_snapshot()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let update = DomainStateUpdate::new(current_view.revision, snapshot)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let next_revision = update.revision();
        let commit = DomainStateCommit::new(
            Some(request.request_id),
            DomainMutationSource::PluginRecords {
                producer: request.producer,
            },
            vec![update],
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?;

        let cut = rsi_agent_store_protocol::StoreSessionWatermarks {
            session_id: id.clone(),
            durable_fact_seq: page.durable_fact_seq,
            durable_control_seq: page.durable_control_seq,
        };
        let committed_seq = self
            .append_session_control(
                admission,
                cut,
                AgentControlRecordBody::DomainStateCommitted { commit },
            )
            .await?;
        drop(prepared_cas);

        Ok(PluginRecordsAppendOutcome::Committed {
            control_seq: committed_seq.get(),
            view: PluginRecordsView {
                revision: next_revision,
                durable_fact_seq,
                state: next_state,
            },
        })
    }

    /// Offline-safe fork prefix filter (`fact_anchor <= through_fact_seq`) when no online
    /// `ForkTransform` has replaced `rsi.plugin-records`.
    pub(super) async fn filter_plugin_records_for_fork(
        &self,
        source_session: &SessionId,
        snapshot: &DomainSnapshot,
        through_fact_seq: u64,
    ) -> TurnResult<(DomainSnapshot, Vec<PreparedCasObject>)> {
        let mut records = PluginRecords::from_snapshot(snapshot)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let mut retained_cas: Vec<PreparedCasObject> = Vec::new();
        let mut trimmed_producers = BTreeMap::new();

        for (producer, mut state) in std::mem::take(&mut records.producers) {
            let mut kept_segments = Vec::new();
            let mut truncated_any = false;
            for seg in state.segments {
                if seg.last_fact_anchor <= through_fact_seq {
                    let lease = self
                        .inner
                        .store
                        .retain_cas(&CasObjectRef {
                            sha256: seg.sha256.clone(),
                            byte_len: seg.byte_len,
                        })
                        .await
                        .map_err(turn_store_error)?;
                    retained_cas.push(lease);
                    kept_segments.push(seg);
                } else if seg.first_fact_anchor <= through_fact_seq {
                    truncated_any = true;
                    let byte_len_usize = usize::try_from(seg.byte_len)
                        .map_err(|_| TurnError::Invalid("segment byte length overflow".into()))?;
                    let object = CasObjectRef {
                        sha256: seg.sha256.clone(),
                        byte_len: seg.byte_len,
                    };
                    let budget =
                        rsi_api_protocol::ByteBudget::new(MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES)
                            .expect("positive plugin-records byte budget");
                    let (bytes, _permit, _lease) = store_reads::read(
                        &self.inner,
                        source_session,
                        byte_len_usize.max(1),
                        true,
                        move |store, _| async move { store.read_cas(&object, budget.into()).await },
                    )
                    .await
                    .map_err(turn_store_error)?;
                    let decoded = decode_plugin_record_segment(&seg, bytes.as_ref())
                        .map_err(TurnError::Invalid)?;
                    let prefix: Vec<PluginRecord> = decoded
                        .into_iter()
                        .filter(|r| r.fact_anchor <= through_fact_seq)
                        .collect();
                    if !prefix.is_empty() {
                        let first_fa = prefix.first().expect("nonempty").fact_anchor;
                        let last_fa = prefix.last().expect("nonempty").fact_anchor;
                        let count = prefix.len() as u64;
                        let (enc_bytes, sha256) =
                            encode_plugin_record_segment(&prefix).map_err(TurnError::Invalid)?;
                        let byte_len = enc_bytes.len() as u64;
                        let cas_obj = self
                            .inner
                            .store
                            .put_cas(Arc::from(enc_bytes))
                            .await
                            .map_err(turn_store_error)?;
                        retained_cas.push(cas_obj);
                        kept_segments.push(PluginRecordSegment {
                            first: seg.first,
                            count,
                            first_fact_anchor: first_fa,
                            last_fact_anchor: last_fa,
                            sha256,
                            byte_len,
                        });
                    }
                } else {
                    truncated_any = true;
                }
            }
            if truncated_any {
                state.checkpoint = None;
            }
            state.segments = kept_segments;
            if !state.segments.is_empty()
                || !state.sessions.is_empty()
                || state.checkpoint.is_some()
            {
                trimmed_producers.insert(producer, state);
            }
        }

        let filtered = PluginRecords {
            producers: trimmed_producers,
        };
        let next_snapshot = filtered
            .to_snapshot()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        Ok((next_snapshot, retained_cas))
    }
}

fn view_from_page(
    page: &rsi_agent_store_protocol::StoreDomainStatePage,
) -> TurnResult<PluginRecordsView> {
    if let Some(entry) = page
        .states
        .iter()
        .find(|s| s.head.identity.id() == PLUGIN_RECORDS_DOMAIN)
    {
        let state = PluginRecords::from_snapshot(&entry.snapshot)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        Ok(PluginRecordsView {
            revision: entry.head.revision,
            durable_fact_seq: page.durable_fact_seq,
            state,
        })
    } else {
        Ok(PluginRecordsView {
            revision: DomainRevision::new(0),
            durable_fact_seq: page.durable_fact_seq,
            state: PluginRecords::default(),
        })
    }
}

fn pack_records(records: &[PluginRecord]) -> TurnResult<Vec<Vec<PluginRecord>>> {
    let mut batches: Vec<Vec<PluginRecord>> = Vec::new();
    let mut current: Vec<PluginRecord> = Vec::new();
    let mut current_bytes = 2_usize; // `[]`

    for record in records {
        let item_bytes = serde_json::to_vec(record)
            .map_err(|error| TurnError::Invalid(error.to_string()))?
            .len();
        if item_bytes + 2 > PLUGIN_RECORD_SEGMENT_TARGET_BYTES {
            if !current.is_empty() {
                batches.push(std::mem::take(&mut current));
                current_bytes = 2;
            }
            batches.push(vec![record.clone()]);
            continue;
        }
        let sep = usize::from(!current.is_empty());
        if current_bytes + sep + item_bytes > PLUGIN_RECORD_SEGMENT_TARGET_BYTES
            || current.len() as u64 >= rsi_agent_session_protocol::MAXIMUM_PLUGIN_SEGMENT_RECORDS
        {
            batches.push(std::mem::take(&mut current));
            current_bytes = 2;
        }
        current_bytes += usize::from(!current.is_empty()) + item_bytes;
        current.push(record.clone());
    }
    if !current.is_empty() {
        batches.push(current);
    }
    Ok(batches)
}
