//! No TTL: only explicit acceptance/removal or owner retirement releases captures.
use super::{Arc, Mutex, ReferenceError, Result, Semaphore};
use rsi_agent_session_protocol::SessionId;
use rsi_agent_store_protocol::PreparedCasObject;
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::sync::MutexGuard;
use tokio::sync::OwnedSemaphorePermit;

const CAPACITY: usize = 256;
const PER_SESSION: usize = 4;

#[derive(Debug)]
pub(super) struct Pending {
    slots: Arc<Semaphore>,
    state: Mutex<BTreeMap<SessionId, Target>>,
}

#[derive(Debug)]
struct Target {
    slots: Arc<Semaphore>,
    captures: SmallVec<[(Reservation, PreparedCasObject); 1]>,
}

impl Default for Target {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(PER_SESSION)),
            captures: SmallVec::new(),
        }
    }
}

impl Target {
    fn active(&self) -> bool {
        self.slots.available_permits() < PER_SESSION
    }
}

#[derive(Debug)]
pub(super) struct Reservation {
    pub(super) id: String,
    session: OwnedSemaphorePermit,
    _global: OwnedSemaphorePermit,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(CAPACITY)),
            state: Mutex::default(),
        }
    }
}

impl Pending {
    fn targets(&self) -> MutexGuard<'_, BTreeMap<SessionId, Target>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn has_session(&self, id: &SessionId) -> bool {
        self.targets().get(id).is_some_and(Target::active)
    }

    pub(super) fn reserve(&self, id: &SessionId) -> Result<Reservation> {
        let mut targets = self.targets();
        let global = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ReferenceError::Capacity)?;
        // Cancelled workers return their permits without re-entering this lock.
        if targets.len() >= CAPACITY {
            targets.retain(|_, target| target.active());
        }
        let session = targets
            .entry(id.clone())
            .or_default()
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ReferenceError::Capacity)?;
        drop(targets);
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|_| ReferenceError::WorkerFailed)?;
        Ok(Reservation {
            id: hex::encode(id),
            session,
            _global: global,
        })
    }

    pub(super) fn publish(
        &self,
        id: &SessionId,
        object: PreparedCasObject,
        reservation: Reservation,
    ) -> Result<()> {
        let mut targets = self.targets();
        // A late worker cannot publish into a new generation with the same ID.
        let target = targets
            .get_mut(id)
            .filter(|target| Arc::ptr_eq(&target.slots, reservation.session.semaphore()))
            .ok_or(ReferenceError::Cancelled)?;
        target.captures.push((reservation, object));
        Ok(())
    }

    pub(super) fn release(&self, id: &SessionId, capture: &str) {
        let mut targets = self.targets();
        let Some(target) = targets.get_mut(id) else {
            return;
        };
        let Some(index) = target.captures.iter().position(|(r, _)| r.id == capture) else {
            return;
        };
        let (reservation, object) = target.captures.swap_remove(index);
        drop(reservation);
        if !target.active() {
            targets.remove(id);
        }
        drop(targets);
        drop(object);
    }

    pub(super) fn release_session(&self, id: &SessionId) {
        let _removed = self.targets().remove(id);
    }

    pub(super) fn clear(&self) {
        let _removed = {
            let mut targets = self.targets();
            self.slots.close();
            std::mem::take(&mut *targets)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Weak;
    fn object(index: usize) -> PreparedCasObject {
        PreparedCasObject::new(
            rsi_agent_store_protocol::CasObjectRef {
                sha256: format!("{index:064x}"),
                byte_len: 1,
            },
            (),
        )
        .unwrap()
    }
    #[test]
    fn store_publications_are_released_outside_the_registry_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct CheckRelease(Weak<Pending>, Arc<AtomicBool>);
        impl Drop for CheckRelease {
            fn drop(&mut self) {
                let pending = self.0.upgrade().unwrap();
                self.1
                    .store(pending.state.try_lock().is_ok(), Ordering::Relaxed);
            }
        }

        let pending = Arc::new(Pending::default());
        let id = SessionId::new("draft").unwrap();
        let capture = || {
            let released = Arc::new(AtomicBool::new(false));
            let check = CheckRelease(Arc::downgrade(&pending), released.clone());
            let object = PreparedCasObject::new(object(0).reference().clone(), check).unwrap();
            let reservation = pending.reserve(&id).unwrap();
            let key = reservation.id.clone();
            pending.publish(&id, object, reservation).unwrap();
            (key, released)
        };
        let (key, single) = capture();
        pending.release(&id, &key);
        let (_, session) = capture();
        pending.release_session(&id);
        let (_, shutdown) = capture();
        pending.clear();
        assert_eq!(
            [single, session, shutdown].map(|released| released.load(Ordering::Relaxed)),
            [true; 3]
        );
    }

    #[test]
    fn duplicate_capture_has_independent_owners_and_idempotent_release() {
        let pending = Pending::default();
        let id = SessionId::new("duplicate").unwrap();
        let retained = Arc::new(());
        let original =
            PreparedCasObject::new(object(0).reference().clone(), retained.clone()).unwrap();
        assert!(!pending.has_session(&id));
        let first = pending.reserve(&id).unwrap();
        assert!(pending.has_session(&id));
        let first_id = first.id.clone();
        pending.publish(&id, original, first).unwrap();
        let second = pending.reserve(&id).unwrap();
        let second_id = second.id.clone();
        let other_retained = Arc::new(());
        pending
            .publish(
                &id,
                PreparedCasObject::new(object(0).reference().clone(), other_retained.clone())
                    .unwrap(),
                second,
            )
            .unwrap();
        assert_ne!(first_id, second_id);
        assert_eq!(pending.slots.available_permits(), 254);
        assert_eq!(Arc::strong_count(&retained), 2);
        pending.release(&id, &first_id);
        assert_eq!(Arc::strong_count(&retained), 1);
        assert!(pending.has_session(&id));
        pending.release(&id, &first_id);
        assert_eq!(Arc::strong_count(&other_retained), 2);
        assert_eq!(pending.slots.available_permits(), 255);
        pending.release(&id, &second_id);
        assert!(!pending.has_session(&id));
        assert_eq!(Arc::strong_count(&other_retained), 1);
        assert_eq!(pending.slots.available_permits(), 256);
    }
    #[test]
    fn released_session_rejects_in_flight_publication_but_allows_new_captures() {
        let pending = Pending::default();
        let id = SessionId::new("released").unwrap();
        let in_flight = pending.reserve(&id).unwrap();
        let old_capture = in_flight.id.clone();
        pending.release_session(&id);
        let fresh = pending.reserve(&id).unwrap();
        assert!(matches!(
            pending.publish(&id, object(0), in_flight),
            Err(ReferenceError::Cancelled)
        ));
        pending.publish(&id, object(1), fresh).unwrap();
        pending.release(&id, &old_capture);
        assert_eq!(pending.slots.available_permits(), 255);
        pending.release_session(&id);
        assert_eq!(pending.slots.available_permits(), 256);
    }
    #[test]
    fn cancelled_workers_leave_in_flight_reservations_publishable() {
        let pending = Pending::default();
        let session = SessionId::new("target").unwrap();
        let first = pending.reserve(&session).unwrap();
        let id = first.id.clone();
        pending.publish(&session, object(0), first).unwrap();
        let in_flight = pending.reserve(&session).unwrap();
        pending.release(&session, &id);
        assert!(pending.has_session(&session));
        for i in 0..(2 * CAPACITY) {
            let other = SessionId::new(format!("cancelled-{i}")).unwrap();
            drop(pending.reserve(&other).unwrap());
            assert!(!pending.has_session(&other));
        }
        pending.publish(&session, object(1), in_flight).unwrap();
        assert!(pending.has_session(&session));
        pending.release_session(&session);
        assert_eq!(pending.slots.available_permits(), CAPACITY);
    }

    #[test]
    fn pending_capture_limits_release_and_owner_close_are_explicit() {
        let pending = Pending::default();
        let id = SessionId::new("draft").unwrap();
        let mut ids = Vec::new();
        for n in 0..4 {
            let reservation = pending.reserve(&id).unwrap();
            ids.push(reservation.id.clone());
            pending.publish(&id, object(n), reservation).unwrap();
        }
        assert!(matches!(
            pending.reserve(&id),
            Err(ReferenceError::Capacity)
        ));
        pending.release(&id, &ids[0]);
        let reserved = pending.reserve(&id).unwrap();
        drop(reserved);
        pending.release_session(&id);
        for n in 0..256 {
            let id = SessionId::new(format!("session-{n}")).unwrap();
            pending
                .publish(&id, object(n), pending.reserve(&id).unwrap())
                .unwrap();
        }
        assert!(matches!(
            pending.reserve(&id),
            Err(ReferenceError::Capacity)
        ));
        pending.release_session(&SessionId::new("session-0").unwrap());
        let in_flight = pending.reserve(&id).unwrap();
        pending.clear();
        assert!(matches!(
            pending.publish(&id, object(999), in_flight),
            Err(ReferenceError::Cancelled)
        ));
        assert!(!pending.has_session(&id));
    }
}
