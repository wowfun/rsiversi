//! Validation proofs and bounded in-use ownership, independent of payload admission.

use super::*;
use rsi_agent_store_protocol::SessionValidationLease;

impl StoreInner {
    pub(super) fn touch_validated_session(&self, id: &SessionId) -> bool {
        let Ok(mut cache) = self.validated_sessions.lock() else {
            return false;
        };
        cache.pins.get(id).is_some_and(|pin| {
            #[cfg(test)]
            self.pin_entries_examined.fetch_add(1, Ordering::Relaxed);
            pin.strong_count() > 0
        }) || cache.touch(id)
    }
}

impl SqliteStore {
    pub(super) async fn pin_session(&self, id: &SessionId) -> Result<SessionValidationLease> {
        self.ensure_session_validated(id).await?;
        self.ensure_not_retired(id).await?;
        let mut cache =
            self.inner.validated_sessions.lock().map_err(|_| {
                StoreError::Io("SQLite Session proof cache mutex was poisoned".into())
            })?;
        let pins = &mut cache.pins;
        if let Some(pin) = pins.get(id).and_then(std::sync::Weak::upgrade) {
            return Ok(SessionValidationLease::new(pin));
        }
        // Nested captures retain earlier ancestors. Waiting here can make every
        // partial capture wait for capacity owned by another partial capture.
        let slot = Arc::clone(&self.inner.pin_admission)
            .try_acquire_owned()
            .map_err(|_| StoreError::ValidationBusy)?;
        pins.retain(|_, proof| proof.strong_count() > 0);
        let pin = Arc::new(slot);
        pins.insert(id.clone(), Arc::downgrade(&pin));
        Ok(SessionValidationLease::new(pin))
    }
}
