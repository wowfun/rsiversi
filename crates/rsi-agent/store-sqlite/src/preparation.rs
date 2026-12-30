//! Validation proofs and bounded in-use ownership, independent of payload admission.

use super::{
    Arc, Result, SESSION_PIN_CAPACITY, SessionId, SqliteStore, StoreError, StoreInner,
    ValidatedSessionCache,
};
use rsi_agent_store_protocol::SessionValidationLease;
use std::sync::atomic::Ordering;

impl StoreInner {
    pub(super) fn touch_validated_session(&self, id: &SessionId) -> bool {
        self.validated_sessions
            .lock()
            .is_ok_and(|mut cache| cache.has_proof(id))
    }
}

impl ValidatedSessionCache {
    fn pin(&mut self, id: &SessionId) -> Result<SessionValidationLease> {
        let pins = &mut self.pins;
        if let Some(pin) = pins.get(id) {
            return Ok(SessionValidationLease::new(Arc::clone(pin)));
        }
        if rsi_counters::observe!(Budgets, pins.len() == SESSION_PIN_CAPACITY) {
            pins.retain(|_, pin| Self::active_pin(pin));
            if pins.len() == SESSION_PIN_CAPACITY {
                return Err(StoreError::ValidationBusy);
            }
        }
        let pin = Arc::new(());
        pins.insert(id.clone(), Arc::clone(&pin));
        Ok(SessionValidationLease::new(pin))
    }
}

impl SqliteStore {
    pub(super) async fn pin_session(&self, id: &SessionId) -> Result<SessionValidationLease> {
        let lock = || {
            self.inner
                .validated_sessions
                .lock()
                .map_err(|_| StoreError::Io("SQLite Session proof cache mutex was poisoned".into()))
        };
        let cached = {
            let mut cache = lock()?;
            let hit = cache.has_proof(id);
            if hit {
                #[cfg(any(test, feature = "test-support"))]
                self.inner.cold_validation.record_hit();
                if !self.inner.retirement_started.load(Ordering::Acquire) {
                    return cache.pin(id);
                }
            }
            hit
        };
        if !cached && !self.is_blank(id)? {
            self.validate_after_miss(id).await?;
        }
        self.ensure_not_retired(id).await?;
        lock()?.pin(id)
    }
}
