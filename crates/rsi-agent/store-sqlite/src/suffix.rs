use super::session_index_pages::{PagedIndexCache, visit_fact_positions_backward};
use super::session_log;
use super::{Result, SessionId, SqliteStore};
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
        if self.is_blank(session_id)? {
            return Ok(StoreFactSuffix {
                through_seq: 0,
                facts: Vec::new(),
                encoded_bytes: 0,
                byte_limited: false,
            });
        }
        let session_id = session_id.clone();
        let root = self.inner.root.clone();
        #[cfg(any(test, feature = "test-support"))]
        let materializations = self.inner.fact_materializations.clone();
        self.with_reader_named(super::StoreOperation::FactSuffix, move |connection| {
            session_log::with_live_log(&root, connection, &session_id, |reader, state| {
                let through_seq = state.durable_seq;
                let mut encoded_bytes = 0;
                let mut byte_limited = false;
                let mut cache = PagedIndexCache::default();
                let mut admitted = Vec::new();
                if through_seq > 0 {
                    visit_fact_positions_backward(
                        connection,
                        &session_id,
                        state.index,
                        &mut cache,
                        through_seq,
                        |position| {
                            let length = position.meta.logical_bytes();
                            if rsi_counters::observe!(
                                Budgets,
                                length > maximum_bytes - encoded_bytes
                            ) {
                                byte_limited = true;
                                return Ok(ControlFlow::Break(()));
                            }
                            encoded_bytes += length;
                            admitted.push(position);
                            Ok(if admitted.len() == limit {
                                ControlFlow::Break(())
                            } else {
                                ControlFlow::Continue(())
                            })
                        },
                    )?;
                }
                admitted.reverse();
                let facts = session_log::read_fact_positions(
                    reader,
                    &session_id,
                    state,
                    &mut cache,
                    &admitted,
                    session_log::FactReadMode::All,
                )?;
                #[cfg(any(test, feature = "test-support"))]
                materializations
                    .fetch_add(facts.len() as u64, std::sync::atomic::Ordering::Relaxed);
                let suffix = StoreFactSuffix {
                    through_seq,
                    facts,
                    encoded_bytes,
                    byte_limited,
                };
                suffix.validate(limit, maximum_bytes)?;
                Ok(suffix)
            })
        })
        .await
    }
}
