//! Kernel-serialized `rsi.plugin-records` CAS reads, idle/active appends, and offline fork filtering.

use super::*;
use rsi_agent_composition_protocol::DomainBaseline;
use rsi_agent_session_protocol::{
    AppendPluginRecordsRequest, DomainMutationSource, DomainRevision, DomainSnapshot,
    DomainStateCommit, DomainStateUpdate, MAXIMUM_DOMAIN_CONTROL_BYTES,
    PLUGIN_RECORD_SEGMENT_TARGET_BYTES, PLUGIN_RECORDS_DOMAIN, PluginRecord, PluginRecordSegment,
    PluginRecordSegmentPage, PluginRecordSegmentRequest, PluginRecords, PluginRecordsAppendOutcome,
    PluginRecordsView, decode_plugin_record_segment, pack_plugin_record_segments,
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
        draft: Option<DomainBaseline>,
    ) -> TurnResult<PluginRecordSegmentPage> {
        let mut view = match &draft {
            Some(baseline) => baseline
                .plugin_records()
                .map_err(|error| TurnError::Invalid(error.to_string()))?,
            None => self.read_plugin_records_view(id).await?,
        };
        let producer_state = view
            .state
            .producers
            .remove(&request.producer)
            .ok_or_else(|| TurnError::SessionNotFound(format!("producer {}", request.producer)))?;
        let segment = producer_state
            .segments
            .into_iter()
            .find(|seg| seg.first == request.first)
            .ok_or_else(|| {
                TurnError::Invalid(format!(
                    "plugin-records segment at offset {} does not exist",
                    request.first
                ))
            })?;
        let records = self.read_plugin_segment(id, &segment, draft).await?;
        Ok(PluginRecordSegmentPage {
            producer: request.producer,
            segment,
            records,
        })
    }

    async fn read_plugin_segment(
        &self,
        id: &SessionId,
        segment: &PluginRecordSegment,
        draft: Option<DomainBaseline>,
    ) -> TurnResult<Vec<PluginRecord>> {
        let byte_len_usize = usize::try_from(segment.byte_len)
            .map_err(|_| TurnError::Invalid("segment byte length overflow".into()))?;
        let object = CasObjectRef {
            sha256: segment.sha256.clone(),
            byte_len: segment.byte_len,
        };
        let lease = if draft.is_none() {
            Some(
                self.inner
                    .store
                    .prepare_session(id)
                    .await
                    .map_err(turn_store_error)?,
            )
        } else {
            None
        };
        let permit = observation::acquire_store_read_bytes(&self.inner, byte_len_usize.max(1))
            .await
            .map_err(turn_store_error)?;
        let admission = rsi_api_protocol::ByteAdmission::new(move |_| {
            rsi_api_protocol::ByteReservation::from_retention(
                byte_len_usize,
                (permit, lease, draft),
            )
        });
        let bytes = self
            .inner
            .store
            .read_cas(&object, admission)
            .await
            .map_err(turn_store_error)?;
        decode_plugin_record_segment(segment, bytes.as_ref()).map_err(TurnError::Invalid)
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn append_plugin_records_serialized(
        &self,
        id: &SessionId,
        request: AppendPluginRecordsRequest,
    ) -> TurnResult<PluginRecordsAppendOutcome> {
        request
            .validate()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let incoming_sha256 = request
            .request_sha256()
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
            let matches_original = matches!(
                commit.source(),
                DomainMutationSource::PluginRecords {
                    producer,
                    request_sha256,
                } if producer == &request.producer && request_sha256 == &incoming_sha256
            );
            if !matches_original {
                return Err(TurnError::DomainRequestConflict {
                    request_id: request.request_id.to_string(),
                });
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

        let mut packed_segments = Vec::new();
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
            packed_segments =
                pack_plugin_record_segments(&request.records).map_err(TurnError::Invalid)?;
            let mut next_first = producer_entry.record_count();
            for seg in &packed_segments {
                let byte_len = seg.bytes.len() as u64;
                producer_entry.segments.push(PluginRecordSegment {
                    first: next_first,
                    count: seg.count,
                    first_fact_anchor: seg.first_fact_anchor,
                    last_fact_anchor: seg.last_fact_anchor,
                    sha256: seg.sha256.clone(),
                    byte_len,
                });
                next_first = next_first
                    .checked_add(seg.count)
                    .ok_or(TurnError::Capacity)?;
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

        // Preflight all aggregate segment, producer, byte, session-edge, and control limits
        // BEFORE writing any CAS object so rejected appends leave zero orphaned CAS bytes.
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
                request_sha256: incoming_sha256,
            },
            vec![update],
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?;

        // Write only newly encoded segments; historical segments in `current_view` are
        // already anchored in `reference_edges` of this live Session.
        let mut prepared_cas: Vec<PreparedCasObject> = Vec::with_capacity(packed_segments.len());
        for seg in packed_segments {
            let expected_len = seg.bytes.len() as u64;
            let expected_sha = seg.sha256;
            let cas_obj = self
                .inner
                .store
                .put_cas(Arc::from(seg.bytes))
                .await
                .map_err(turn_store_error)?;
            if cas_obj.sha256 != expected_sha || cas_obj.byte_len != expected_len {
                return Err(TurnError::Invariant(
                    "Store CAS digest or length differed from encoded plugin-records segment"
                        .into(),
                ));
            }
            prepared_cas.push(cas_obj);
        }

        let cut = rsi_agent_store_protocol::StoreSessionWatermarks {
            session_id: id.clone(),
            durable_fact_seq: page.durable_fact_seq,
            durable_control_seq: page.durable_control_seq,
        };
        let committed_seq = self
            .append_session_control_retaining_cas(
                admission,
                cut,
                AgentControlRecordBody::DomainStateCommitted { commit },
                prepared_cas,
            )
            .await?;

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
    ) -> TurnResult<(Option<DomainSnapshot>, Vec<PreparedCasObject>)> {
        let mut records = PluginRecords::from_snapshot(snapshot)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let mut retained = Vec::new();
        let mut trimmed = false;
        for state in records.producers.values_mut() {
            let whole = state
                .segments
                .partition_point(|seg| seg.last_fact_anchor <= through_fact_seq);
            for seg in &state.segments[..whole] {
                retained.push(
                    self.inner
                        .store
                        .retain_cas(&CasObjectRef {
                            sha256: seg.sha256.clone(),
                            byte_len: seg.byte_len,
                        })
                        .await
                        .map_err(turn_store_error)?,
                );
            }
            let Some(boundary) = state.segments.get_mut(whole) else {
                continue;
            };
            let partial = boundary.first_fact_anchor <= through_fact_seq;
            if partial {
                let decoded = self
                    .read_plugin_segment(source_session, boundary, None)
                    .await?;
                let count =
                    decoded.partition_point(|record| record.fact_anchor <= through_fact_seq);
                // The decoded endpoints straddle the cut. Each record already satisfies its own byte limit.
                let prefix = &decoded[..count];
                let bytes = rsi_counters::observe!(Serialization, serde_json::to_vec(prefix))
                    .map_err(|error| TurnError::Invalid(error.to_string()))?;
                if count > 1 && bytes.len() > PLUGIN_RECORD_SEGMENT_TARGET_BYTES {
                    return Err(TurnError::Invalid(
                        "multi-record plugin segment exceeds 256 KiB packing target".into(),
                    ));
                }
                let object = self
                    .inner
                    .store
                    .put_cas(Arc::from(bytes))
                    .await
                    .map_err(turn_store_error)?;
                boundary.count = count as u64;
                boundary.last_fact_anchor = prefix[count - 1].fact_anchor;
                boundary.sha256.clone_from(&object.sha256);
                boundary.byte_len = object.byte_len;
                retained.push(object);
            }
            state.segments.truncate(whole + usize::from(partial));
            state.checkpoint = None;
            trimmed = true;
        }
        let producers = records.producers.len();
        records.producers.retain(|_, state| {
            !state.segments.is_empty() || !state.sessions.is_empty() || state.checkpoint.is_some()
        });
        let replacement = if trimmed || producers != records.producers.len() {
            Some(
                records
                    .to_snapshot()
                    .map_err(|error| TurnError::Invalid(error.to_string()))?,
            )
        } else {
            None
        };
        Ok((replacement, retained))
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
