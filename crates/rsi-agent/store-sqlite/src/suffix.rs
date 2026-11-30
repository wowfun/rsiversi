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
        let session_id = session_id.clone();
        let root = self.inner.root.clone();
        #[cfg(any(test, feature = "test-support"))]
        let materializations = self.inner.fact_materializations.clone();
        self.with_reader_named(super::StoreOperation::FactSuffix, move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_error)?;
            let state = session_log::load_live_session_log_state(&transaction, &session_id)?;
            let through_seq = state.durable_seq;
            if state.index.fact_count()? != through_seq {
                return Err(StoreError::Corrupt("missing canonical suffix Fact".into()));
            }
            let digest = if state.fact_prefix_sha256.len() == 64 {
                state.fact_prefix_sha256.clone()
            } else {
                String::new()
            };
            let mut suffix = StoreFactSuffix {
                through_seq,
                fact_prefix_sha256: digest,
                facts: Vec::new(),
                encoded_bytes: 0,
                byte_limited: false,
            };
            let mut cache = PagedIndexCache::default();
            let mut admitted = Vec::new();
            if through_seq > 0 && limit > 0 {
                visit_fact_metas_backward(
                    &transaction,
                    &session_id,
                    &state.index,
                    &mut cache,
                    through_seq,
                    |seq, meta| {
                        if admitted.len() >= limit {
                            return Ok(ControlFlow::Break(()));
                        }
                        let length = meta.logical_bytes();
                        if length == 0 || length > MAXIMUM_SESSION_FACT_BYTES {
                            return Err(StoreError::Corrupt(
                                "Fact exceeds durable byte bound".into(),
                            ));
                        }
                        if length > maximum_bytes - suffix.encoded_bytes {
                            suffix.byte_limited = true;
                            return Ok(ControlFlow::Break(()));
                        }
                        suffix.encoded_bytes += length;
                        admitted.push((seq, length));
                        Ok(ControlFlow::Continue(()))
                    },
                )?;
            }
            if !admitted.is_empty() {
                admitted.reverse();
                let seqs: Vec<u64> = admitted.iter().map(|&(seq, _)| seq).collect();
                let facts = session_log::read_facts_admitted(
                    &root,
                    &transaction,
                    &session_id,
                    &state,
                    &mut cache,
                    &seqs,
                )?;
                for ((seq, length), fact) in admitted.into_iter().zip(facts) {
                    #[cfg(any(test, feature = "test-support"))]
                    materializations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if fact.encoded_len() != length || fact.seq() != seq {
                        return Err(StoreError::Corrupt("noncanonical suffix Fact".into()));
                    }
                    suffix.facts.push(fact);
                }
            }
            suffix.validate(limit, maximum_bytes)?;
            transaction.commit().map_err(sql_error)?;
            Ok(suffix)
        })
        .await
    }
}
