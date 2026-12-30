//! Bounded active-session LRU cache for derived conversation tail projections.

use rsi_agent_session_protocol::SessionId;
use rsi_session_protocol::{ConversationHistoryPage, ConversationReader};
use std::{collections::VecDeque, sync::Arc};

const MAX_CACHED_TAILS: usize = 16;

#[derive(Debug)]
struct Entry {
    session_id: SessionId,
    limit: usize,
    reader: ConversationReader,
    page: Arc<ConversationHistoryPage>,
}

#[derive(Debug, Default)]
pub(crate) struct TailCache {
    entries: VecDeque<Entry>,
}

impl TailCache {
    fn take(
        &mut self,
        session_id: &SessionId,
        limit: usize,
        reader: ConversationReader,
    ) -> Option<Entry> {
        let index = self.entries.iter().position(|entry| {
            &entry.session_id == session_id && entry.limit == limit && entry.reader == reader
        })?;
        self.entries.remove(index)
    }

    pub(crate) fn get(
        &mut self,
        session_id: &SessionId,
        limit: usize,
        reader: ConversationReader,
        durable_seq: u64,
        durable_control_seq: u64,
    ) -> Option<Arc<ConversationHistoryPage>> {
        let entry = self.take(session_id, limit, reader)?;
        if entry.page.durable_seq == durable_seq
            && entry.page.durable_control_seq == durable_control_seq
        {
            let page = entry.page.clone();
            self.entries.push_front(entry);
            Some(page)
        } else {
            None
        }
    }

    pub(crate) fn insert(
        &mut self,
        session_id: SessionId,
        limit: usize,
        reader: ConversationReader,
        page: Arc<ConversationHistoryPage>,
    ) {
        self.take(&session_id, limit, reader);
        if self.entries.len() == MAX_CACHED_TAILS {
            self.entries.pop_back();
        }
        self.entries.push_front(Entry {
            session_id,
            limit,
            reader,
            page,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_watermarks_share_the_page_and_control_changes_invalidate_it() {
        let page = Arc::new(ConversationHistoryPage {
            reviews: Vec::new(),
            earlier_turns: 0,
            is_root: true,
            durable_control_seq: 2,
            before_seq: 5,
            durable_seq: 4,
            next_before_seq: None,
            pending: Vec::new(),
            inbox_paused: false,
            running: false,
            last_terminal_turn: None,
            turn_usage: std::collections::BTreeMap::new(),
            model_requests: Vec::new(),
            last_settled_seq: None,
            unmatched_tool_intents: vec![],
            entries: vec![],
        });
        let session = SessionId::new("tail").unwrap();
        let mut cache = TailCache::default();
        let owner = ConversationReader::HostOwner;
        let other = ConversationReader::Other;
        for (first, second) in [(owner, other), (other, owner)] {
            cache.insert(session.clone(), 16, first, Arc::clone(&page));
            assert!(cache.get(&session, 16, second, 4, 2).is_none());
            let separate = Arc::new((*page).clone());
            cache.insert(session.clone(), 16, second, Arc::clone(&separate));
            for (reader, expected) in [(first, &page), (second, &separate)] {
                assert!(Arc::ptr_eq(
                    expected,
                    &cache.get(&session, 16, reader, 4, 2).unwrap()
                ));
                assert!(cache.get(&session, 16, reader, 4, 3).is_none());
                assert!(cache.get(&session, 16, reader, 4, 2).is_none());
            }
        }
    }
}
