use super::session_index_pages::{PagedIndexCache, visit_fact_slices_forward};
use super::session_log::{self, FactEntryMeta, FactPosition, SegmentSource};
use super::{Result, SessionId, SqliteStore, StoreError, sql_error};
use rsi_agent_store_protocol::{
    StoreFactOmission, StoreFactWindow, StoreHistoryWindow, validate_history_window_limits,
    validate_window_limits,
};
use std::ops::ControlFlow;
use std::sync::Arc;

fn blank_window(after_seq: u64) -> Result<StoreFactWindow> {
    if after_seq > 0 {
        return Err(StoreError::Invalid(
            "Fact window cursor exceeds durable horizon".into(),
        ));
    }
    Ok(StoreFactWindow {
        after_seq,
        through_seq: after_seq,
        durable_seq: 0,
        facts: Vec::new(),
        omitted: Vec::new(),
        encoded_bytes: 0,
    })
}

struct WindowRequest {
    after_seq: u64,
    facts: usize,
    original_bytes: usize,
    available_bytes: usize,
}

impl WindowRequest {
    fn admit(
        &self,
        window: &mut StoreHistoryWindow,
        positions: &mut Vec<FactPosition>,
        first: u64,
        facts: &[FactEntryMeta],
        source: SegmentSource,
    ) -> ControlFlow<()> {
        // A window has at most 256 lengths, each stored as a u32.
        let total = facts
            .iter()
            .map(|meta| u64::from(meta.0.get()))
            .sum::<u64>();
        let remaining = self.available_bytes - window.encoded_bytes;
        let slice = facts.iter().enumerate().map(|(i, &meta)| FactPosition {
            seq: first + i as u64,
            meta,
            source,
        });
        if rsi_counters::observe!(Budgets, total <= remaining as u64) {
            window.encoded_bytes += usize::try_from(total).expect("admitted bytes fit usize");
            window.through_seq = first + facts.len() as u64 - 1;
            positions.extend(slice);
            return ControlFlow::Continue(());
        }
        for position in slice {
            let seq = position.seq;
            let length = position.meta.logical_bytes();
            if rsi_counters::observe!(
                Budgets,
                length <= self.available_bytes - window.encoded_bytes
            ) {
                window.encoded_bytes += length;
                positions.push(position);
            } else if rsi_counters::observe!(Budgets, length > self.original_bytes) {
                window.omitted.push(StoreFactOmission {
                    seq,
                    encoded_bytes: length,
                });
            } else {
                return ControlFlow::Break(());
            }
            window.through_seq = seq;
        }
        ControlFlow::Continue(())
    }
}

fn fact_window_in_tx(
    reader: &mut session_log::FactReader<'_>,
    session_id: &SessionId,
    request: &WindowRequest,
    admitted: &mut Vec<FactPosition>,
    mode: session_log::FactReadMode,
    state: session_log::LogView<'_>,
    #[cfg(any(test, feature = "test-support"))] materializations: &std::sync::atomic::AtomicU64,
) -> Result<StoreHistoryWindow> {
    let after_seq = request.after_seq;
    let durable_seq = state.durable_seq;
    if after_seq > durable_seq {
        return Err(StoreError::Invalid(
            "Fact window cursor exceeds durable horizon".into(),
        ));
    }
    let mut window = StoreHistoryWindow {
        through_seq: after_seq,
        durable_seq,
        facts: Vec::new(),
        omitted: Vec::new(),
        encoded_bytes: 0,
    };
    let mut cache = PagedIndexCache::default();
    admitted.clear();
    if after_seq < durable_seq {
        visit_fact_slices_forward(
            reader.connection,
            session_id,
            state.index,
            &mut cache,
            after_seq + 1,
            durable_seq.min(after_seq.saturating_add(request.facts as u64)),
            |first, facts, source| Ok(request.admit(&mut window, admitted, first, facts, source)),
        )?;
    }
    window.facts =
        session_log::read_fact_positions(reader, session_id, state, &mut cache, admitted, mode)?;
    #[cfg(any(test, feature = "test-support"))]
    materializations.fetch_add(
        window.facts.len() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    Ok(window)
}

impl SqliteStore {
    pub(super) async fn fact_window(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactWindow> {
        validate_window_limits(limit, maximum_bytes)?;
        if self.is_blank(session_id)? {
            return blank_window(after_seq);
        }
        let session_id = session_id.clone();
        let root = self.inner.root.clone();
        #[cfg(any(test, feature = "test-support"))]
        let materializations = self.inner.fact_materializations.clone();
        self.with_reader(move |connection| {
            let transaction = crate::read_snapshot(connection)?;
            let window = session_log::WindowReader::new(&root, &transaction, 1)?.with_live(
                &session_id,
                |reader, state| {
                    fact_window_in_tx(
                        reader,
                        &session_id,
                        &WindowRequest {
                            after_seq,
                            facts: limit,
                            original_bytes: maximum_bytes,
                            available_bytes: maximum_bytes,
                        },
                        &mut Vec::new(),
                        session_log::FactReadMode::All,
                        state,
                        #[cfg(any(test, feature = "test-support"))]
                        materializations.as_ref(),
                    )
                },
            )?;
            transaction.commit().map_err(sql_error)?;
            Ok(StoreFactWindow {
                after_seq,
                through_seq: window.through_seq,
                durable_seq: window.durable_seq,
                facts: window.facts,
                omitted: window.omitted,
                encoded_bytes: window.encoded_bytes,
            })
        })
        .await
    }

    pub(super) async fn history_fact_windows(
        &self,
        requests: Vec<(SessionId, u64)>,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<Vec<Result<StoreHistoryWindow>>> {
        validate_history_window_limits(requests.len(), limit, maximum_bytes)?;
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(blanks) = self.compact_selection(requests.iter().map(|(id, _)| id)) {
            return Ok(requests
                .iter()
                .map(|(session_id, after_seq)| {
                    if blanks.contains(session_id) {
                        blank_window(*after_seq).map(Into::into)
                    } else {
                        Err(StoreError::NotFound(session_id.to_string()))
                    }
                })
                .collect());
        }
        let owner = Arc::clone(&self.inner);
        self.with_reader(move |connection| {
            let transaction = crate::read_snapshot(connection)?;
            let mut results = Vec::with_capacity(requests.len());
            let mut remaining = maximum_bytes;
            let mut admitted = Vec::new();
            // A deferred transaction gets its snapshot on the first catalog read.
            // Capture membership once and release the view before Fact I/O.
            let blanks = owner.blanks.view();
            let mut compact = [false; rsi_agent_store_protocol::MAXIMUM_ACCESS_SESSIONS];
            if !blanks.is_empty() {
                for ((id, _), present) in requests.iter().zip(&mut compact) {
                    *present = blanks.contains(id);
                }
            }
            let mut view = Some(blanks);
            let mut reader =
                session_log::WindowReader::new(&owner.root, &transaction, requests.len())?;
            for ((session_id, after_seq), blank) in requests.into_iter().zip(&compact) {
                if *blank {
                    results.push(blank_window(after_seq).map(Into::into));
                    continue;
                }
                let blanks = view.take();
                let entry = reader.with_live(&session_id, |reader, state| {
                    drop(blanks);
                    fact_window_in_tx(
                        reader,
                        &session_id,
                        &WindowRequest {
                            after_seq,
                            facts: limit,
                            original_bytes: maximum_bytes,
                            available_bytes: remaining,
                        },
                        &mut admitted,
                        session_log::FactReadMode::HistoryReferenceOnly,
                        state,
                        #[cfg(any(test, feature = "test-support"))]
                        owner.fact_materializations.as_ref(),
                    )
                });
                if let Ok(window) = &entry {
                    if window.through_seq == after_seq && after_seq < window.durable_seq {
                        break;
                    }
                    remaining -= window.encoded_bytes;
                }
                results.push(entry);
                if remaining == 0 {
                    break;
                }
            }
            drop(reader);
            transaction.commit().map_err(sql_error)?;
            Ok(results)
        })
        .await
    }
}
