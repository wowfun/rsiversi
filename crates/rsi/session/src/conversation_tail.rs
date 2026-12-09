//! Bounded active-session LRU cache for derived conversation tail projections.

use rsi_agent_session_protocol::SessionId;
use rsi_session_protocol::ConversationHistoryPage;
use std::collections::VecDeque;

const MAX_CACHED_TAILS: usize = 16;

#[derive(Debug)]
struct Entry {
    session_id: SessionId,
    limit: usize,
    durable_seq: u64,
    durable_control_seq: u64,
    page: ConversationHistoryPage,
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
    ) -> Option<ConversationHistoryPage> {
        let index = self
            .entries
            .iter()
            .position(|entry| &entry.session_id == session_id && entry.limit == limit)?;
        let entry = self.entries.remove(index)?;
        if entry.durable_seq == durable_seq && entry.durable_control_seq == durable_control_seq {
            let page = entry.page.clone();
            self.entries.push_front(entry);
            Some(page)
        } else {
            None
        }
    }

    pub(crate) fn insert(&mut self, session_id: SessionId, limit: usize, page: &ConversationHistoryPage) {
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
            durable_seq: page.durable_seq,
            durable_control_seq: page.durable_control_seq,
            page: page.clone(),
        });
    }
}
