//! Bounded active-session LRU cache for derived conversation tail projections.

use rsi_agent_session_protocol::SessionId;
use rsi_session_protocol::ConversationHistoryPage;
use std::{collections::VecDeque, sync::Arc};

const MAX_CACHED_TAILS: usize = 16;

#[derive(Debug)]
struct Entry {
    session_id: SessionId,
    limit: usize,
    page: Arc<ConversationHistoryPage>,
}

#[derive(Debug, Default)]
pub(crate) struct TailCache {
    entries: VecDeque<Entry>,
}

impl TailCache {
    pub(crate) fn get(
        &mut self,
        session_id: &SessionId,
        limit: usize,
        durable_seq: u64,
        durable_control_seq: u64,
    ) -> Option<Arc<ConversationHistoryPage>> {
        let index = self
            .entries
            .iter()
            .position(|entry| &entry.session_id == session_id && entry.limit == limit)?;
        let entry = self.entries.remove(index)?;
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
        page: Arc<ConversationHistoryPage>,
    ) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.session_id == session_id && entry.limit == limit)
        {
            self.entries.remove(index);
        }
        while self.entries.len() >= MAX_CACHED_TAILS {
            self.entries.pop_back();
        }
        self.entries.push_front(Entry {
            session_id,
            limit,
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
        cache.insert(session.clone(), 16, Arc::clone(&page));
        assert!(Arc::ptr_eq(&page, &cache.get(&session, 16, 4, 2).unwrap()));
        assert!(cache.get(&session, 16, 4, 3).is_none());
        assert!(cache.get(&session, 16, 4, 2).is_none());
    }
}
