use super::session_index_pages::{PagedIndexCache, visit_fact_metas_backward};
use super::session_log;
use super::{
    MAXIMUM_SESSION_FACT_BYTES, Result, SessionId, SqliteStore, StoreError, TransactionBehavior,
    sql_error,
};
use rsi_agent_store_protocol::{StoreFactSuffix, validate_suffix_limits};
use std::ops::ControlFlow;

impl SqliteStore {
    pub(super) async fn fact_suffix(
        &self,
        session_id: &SessionId,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactSuffix> {
        validate_suffix_limits(limit, maximum_bytes)?;
        let blank_suffix = || StoreFactSuffix {
            through_seq: 0,
            facts: Vec::new(),
            encoded_bytes: 0,
            byte_limited: false,
        };
        if self.inner.connections.get().is_none() {
            return if self.inner.blanks.contains(session_id) {
                Ok(blank_suffix())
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
            .with_reader_named(super::StoreOperation::FactSuffix, move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let through_seq = state.durable_seq;
            if state.index.fact_count()? != through_seq {
                return Err(StoreError::Corrupt("missing canonical suffix Fact".into()));
            }
            let mut encoded_bytes = 0;
            let mut byte_limited = false;
            let mut cache = PagedIndexCache::default();
            let mut admitted = Vec::new();
            if through_seq > 0 {
                visit_fact_metas_backward(
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    through_seq,
                    |seq, meta| {
                        let length = meta.logical_bytes();
                        if length == 0 || length > MAXIMUM_SESSION_FACT_BYTES {
                            return Err(StoreError::Corrupt(
                                "Fact exceeds durable byte bound".into(),
                            ));
                        }
                        if length > maximum_bytes - encoded_bytes {
                            byte_limited = true;
                            return Ok(ControlFlow::Break(()));
                        }
                        encoded_bytes += length;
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
            let facts = session_log::read_facts_admitted(
                &root,
                &transaction,
                &session_id,
                &state,
                &mut cache,
                &admitted,
            )?;
            #[cfg(any(test, feature = "test-support"))]
            materializations.fetch_add(facts.len() as u64, std::sync::atomic::Ordering::Relaxed);
            let suffix = StoreFactSuffix {
                through_seq,
                facts,
                encoded_bytes,
                byte_limited,
            };
            suffix.validate(limit, maximum_bytes)?;
            transaction.commit().map_err(sql_error)?;
            Ok(suffix)
        })
        .await;
        match result {
            Err(StoreError::NotFound(_)) if self.inner.blanks.contains(&lookup_id) => {
                Ok(blank_suffix())
            }
            other => other,
        }
    }
}
