use super::session_index_pages::{PagedIndexCache, visit_fact_metas_forward};
use super::session_log;
use super::{
    MAXIMUM_SESSION_FACT_BYTES, Result, SessionId, SqliteStore, StoreError, TransactionBehavior,
    sql_error,
};
use rsi_agent_store_protocol::{StoreFactOmission, StoreFactWindow, validate_window_limits};
use std::ops::ControlFlow;

impl SqliteStore {
    pub(super) async fn fact_window(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactWindow> {
        validate_window_limits(limit, maximum_bytes)?;
        let blank_window = |after_seq: u64| -> Result<StoreFactWindow> {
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
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                blank_window(after_seq)
            } else {
                Err(StoreError::NotFound(session_id.to_string()))
            };
        }
        let lookup_id = session_id.clone();
        let session_id = session_id.clone();
        let root = self.inner.root.clone();
        #[cfg(any(test, feature = "test-support"))]
        let materializations = self.inner.fact_materializations.clone();
        let result = self
            .with_reader(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let durable_seq = state.durable_seq;
            if after_seq > durable_seq {
                return Err(StoreError::Invalid(
                    "Fact window cursor exceeds durable horizon".into(),
                ));
            }
            if state.index.fact_count()? != durable_seq {
                return Err(StoreError::Corrupt("missing canonical window Fact".into()));
            }
            let mut window = StoreFactWindow {
                after_seq,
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
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    after_seq + 1,
                    durable_seq.min(after_seq + limit as u64),
                    |seq, meta| {
                        let length = meta.logical_bytes();
                        if length == 0 || length > MAXIMUM_SESSION_FACT_BYTES {
                            return Err(StoreError::Corrupt(
                                "Fact exceeds durable byte bound".into(),
                            ));
                        }
                        if length > maximum_bytes {
                            window.omitted.push(StoreFactOmission {
                                seq,
                                encoded_bytes: length,
                            });
                        } else {
                            if length > maximum_bytes - window.encoded_bytes {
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
            window.facts = session_log::read_facts_admitted(
                &root,
                &transaction,
                &session_id,
                &state,
                &mut cache,
                &admitted,
            )?;
            #[cfg(any(test, feature = "test-support"))]
            materializations.fetch_add(
                window.facts.len() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            window.validate(limit, maximum_bytes)?;
            transaction.commit().map_err(sql_error)?;
            Ok(window)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                blank_window(after_seq)
            }
            other => other,
        }
    }
}
