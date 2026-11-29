use super::session_log;
use super::{
    MAXIMUM_SESSION_FACT_BYTES, Result, SessionId, SqliteStore, StoreError, TransactionBehavior,
    sql_error,
};
use rsi_agent_store_protocol::{StoreFactOmission, StoreFactWindow, validate_window_limits};

impl SqliteStore {
    pub(super) async fn fact_window(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> Result<StoreFactWindow> {
        validate_window_limits(limit, maximum_bytes)?;
        let session_id = session_id.clone();
        let root = self.inner.root.clone();
        #[cfg(any(test, feature = "test-support"))]
        let materializations = self.inner.fact_materializations.clone();
        self.with_reader(move |connection| {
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
            let mut admitted = Vec::new();
            for seq in (after_seq + 1)..=durable_seq {
                if admitted.len() + window.omitted.len() == limit {
                    break;
                }
                let (meta, _) = state.index.locate_fact(seq)?;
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
                        break;
                    }
                    window.encoded_bytes += length;
                    admitted.push((seq, length));
                }
                window.through_seq = seq;
            }
            if !admitted.is_empty() {
                let seqs: Vec<u64> = admitted.iter().map(|&(seq, _)| seq).collect();
                let facts = session_log::read_facts_admitted(
                    &root,
                    &session_id,
                    &state.index,
                    state.tail_frame.as_deref(),
                    &seqs,
                )?;
                for ((seq, length), fact) in admitted.into_iter().zip(facts) {
                    #[cfg(any(test, feature = "test-support"))]
                    materializations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if fact.seq() != seq || fact.encoded_len() != length {
                        return Err(StoreError::Corrupt("noncanonical window Fact".into()));
                    }
                    window.facts.push(fact);
                }
            }
            window.validate(limit, maximum_bytes)?;
            transaction.commit().map_err(sql_error)?;
            Ok(window)
        })
        .await
    }
}
