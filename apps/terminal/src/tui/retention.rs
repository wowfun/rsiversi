//! Draft retention and recomputable display state, including the attached Session.
use super::{Client, SessionId, editor, error};
use std::collections::VecDeque;
#[cfg(test)]
std::thread_local! { pub(super) static SCANNED_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
fn bytes(folds: &VecDeque<(String, bool)>) -> usize {
    #[cfg(test)]
    SCANNED_KEYS.set(SCANNED_KEYS.get() + folds.len());
    size_of::<VecDeque<(String, bool)>>()
        + folds.capacity() * size_of::<(String, bool)>()
        + folds.iter().map(|(key, _)| key.capacity()).sum::<usize>()
}
impl Client {
    pub(super) fn draft_eviction(&self, incoming: &SessionId) -> super::Result<Option<SessionId>> {
        if self.drafts.len() < 64
            || self.drafts.contains_key(incoming)
            || incoming == self.state.header.session_id()
        {
            return Ok(None);
        }
        let display_only =
            |editor: &editor::Editor, refs: usize, command: &rsi_client::CommandSubmission| {
                editor.retained_bytes() == 0 && refs == 0 && command.is_empty()
            };
        let oldest = self
            .drafts
            .iter()
            .filter(|(_, saved)| {
                display_only(&saved.editor, saved.references.len(), &saved.command)
            })
            .min_by_key(|(_, saved)| saved.last_used)
            .map(|(id, _)| id)
            .or_else(|| {
                display_only(
                    &self.state.editor,
                    self.state.references.len(),
                    &self.command,
                )
                .then(|| self.state.header.session_id())
            });
        oldest.cloned().map(Some).ok_or_else(|| error(
            "64 saved Sessions have drafts or command results. Open a saved Session to free a draft first."
        ))
    }

    pub(super) fn fold_retention(&self) -> (usize, usize) {
        self.drafts.values().fold(
            (self.state.folds.len(), bytes(&self.state.folds)),
            |(count, retained), saved| (count + saved.folds.len(), retained + bytes(&saved.folds)),
        )
    }
    pub(super) fn enforce_fold_budget(&mut self) {
        let (mut count, mut retained) = self.fold_retention();
        if count <= 4096 && retained <= 1024 * 1024 {
            return;
        }
        let mut oldest: Vec<_> = self
            .drafts
            .iter()
            .map(|(id, saved)| (saved.last_used, id.clone()))
            .collect();
        oldest.sort_unstable();
        for (_, id) in oldest {
            if count <= 4096 && retained <= 1024 * 1024 {
                break;
            }
            trim(
                &mut self.drafts.get_mut(&id).expect("retained session").folds,
                &mut count,
                &mut retained,
            );
        }
        if count > 4096 || retained > 1024 * 1024 {
            trim(&mut self.state.folds, &mut count, &mut retained);
        }
    }
}

fn trim(folds: &mut VecDeque<(String, bool)>, count: &mut usize, retained: &mut usize) {
    let slot = size_of::<(String, bool)>();
    // Account for the capacity that the one final shrink will release.
    *retained -= (folds.capacity() - folds.len()) * slot;
    while *count > 4096 || *retained > 1024 * 1024 {
        let Some((key, _)) = folds.pop_front() else {
            break;
        };
        *count -= 1;
        *retained -= key.capacity() + slot;
    }
    folds.shrink_to_fit();
    *retained += (folds.capacity() - folds.len()) * slot;
}
