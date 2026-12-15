use super::session_index_pages::{PagedIndexCache, visit_fact_metas_forward};
use super::session_log;
use super::{
    Connection, MAXIMUM_SESSION_FACT_BYTES, Result, SessionId, SqliteStore, StoreError,
    TransactionBehavior, sql_error,
};
use rsi_agent_store_protocol::{
    StoreFactOmission, StoreFactWindow, StoreHistoryWindow, validate_history_window_limits,
    validate_window_limits,
};
use std::ops::ControlFlow;
use std::path::Path;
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

struct WindowLimits {
    facts: usize,
    original_bytes: usize,
    available_bytes: usize,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal transaction helper shares reader snapshot across single and batched Fact window reads."
)]
fn fact_window_in_tx(
    root: &Path,
    transaction: &Connection,
    session_id: &SessionId,
    after_seq: u64,
    limits: WindowLimits,
    history_only: bool,
    state: session_log::SessionLogState,
    #[cfg(any(test, feature = "test-support"))] materializations: &std::sync::atomic::AtomicU64,
) -> Result<StoreHistoryWindow> {
    let durable_seq = state.durable_seq;
    if after_seq > durable_seq {
        return Err(StoreError::Invalid(
            "Fact window cursor exceeds durable horizon".into(),
        ));
    }
    if state.index.fact_count()? != durable_seq {
        return Err(StoreError::Corrupt("missing canonical window Fact".into()));
    }
    let mut window = StoreHistoryWindow {
        through_seq: after_seq,
        durable_seq,
        facts: Vec::new(),
        omitted: Vec::new(),
        encoded_bytes: 0,
    };
    let mut cache = PagedIndexCache::default();
    let mut admitted = Vec::new();
    if after_seq < durable_seq {
        visit_fact_metas_forward(
            transaction,
            session_id,
            &state.index,
            &mut cache,
            after_seq + 1,
            durable_seq.min(after_seq.saturating_add(limits.facts as u64)),
            |seq, meta| {
                let length = meta.logical_bytes();
                if length == 0 || length > MAXIMUM_SESSION_FACT_BYTES {
                    return Err(StoreError::Corrupt(
                        "Fact exceeds durable byte bound".into(),
                    ));
                }
                if length > limits.original_bytes {
                    window.omitted.push(StoreFactOmission {
                        seq,
                        encoded_bytes: length,
                    });
                } else {
                    if length > limits.available_bytes - window.encoded_bytes {
                        return Ok(ControlFlow::Break(()));
                    }
                    window.encoded_bytes += length;
                    admitted.push(seq);
                }
                window.through_seq = seq;
                Ok(ControlFlow::Continue(()))
            },
        )?;
    }
    window.facts = if history_only {
        session_log::read_history_facts_admitted(
            root,
            transaction,
            session_id,
            &state,
            &mut cache,
            &admitted,
        )?
    } else {
        session_log::read_facts_admitted(
            root,
            transaction,
            session_id,
            &state,
            &mut cache,
            &admitted,
        )?
    };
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
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let window = fact_window_in_tx(
                &root,
                &transaction,
                &session_id,
                after_seq,
                WindowLimits {
                    facts: limit,
                    original_bytes: maximum_bytes,
                    available_bytes: maximum_bytes,
                },
                false,
                session_log::load_live_session_log_state(&transaction, &session_id)?,
                #[cfg(any(test, feature = "test-support"))]
                materializations.as_ref(),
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
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let mut results = Vec::with_capacity(requests.len());
            let mut newly_validated = Vec::new();
            let mut remaining = maximum_bytes;
            // A deferred transaction gets its snapshot on the first catalog read.
            // Capture membership once and release the view before replay or Fact I/O.
            let blanks = owner.blanks.view();
            let mut compact = [false; rsi_agent_store_protocol::MAXIMUM_ACCESS_SESSIONS];
            if !blanks.is_empty() {
                for ((id, _), present) in requests.iter().zip(&mut compact) {
                    *present = blanks.contains(id);
                }
            }
            let mut view = Some(blanks);
            for ((session_id, after_seq), blank) in requests.into_iter().zip(&compact) {
                if *blank {
                    results.push(blank_window(after_seq).map(Into::into));
                    continue;
                }
                let state = if owner.touch_validated_session(&session_id) {
                    let state = session_log::load_live_session_log_state(&transaction, &session_id);
                    view.take();
                    state
                } else {
                    let retired: bool = {
                        let mut stmt = transaction
                            .prepare_cached(
                                "SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)",
                            )
                            .map_err(sql_error)?;
                        stmt.query_row([session_id.as_str()], |row| row.get(0))
                            .map_err(sql_error)?
                    };
                    view.take();
                    if retired {
                        results.push(Err(StoreError::NotFound(session_id.to_string())));
                        continue;
                    }
                    let state = owner.validate_selected_with_state(&transaction, &session_id);
                    if state.is_ok() {
                        newly_validated.push(session_id.clone());
                    }
                    state
                };
                let entry = state.and_then(|state| fact_window_in_tx(
                    &owner.root,
                    &transaction,
                    &session_id,
                    after_seq,
                    WindowLimits { facts: limit, original_bytes: maximum_bytes, available_bytes: remaining },
                    true,
                    state,
                    #[cfg(any(test, feature = "test-support"))]
                    owner.fact_materializations.as_ref(),
                ));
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
            transaction.commit().map_err(sql_error)?;
            if !newly_validated.is_empty()
                && let Ok(mut cache) = owner.validated_sessions.lock()
            {
                for session_id in newly_validated {
                    cache.insert(session_id);
                }
            }
            Ok(results)
        })
        .await
    }
}
