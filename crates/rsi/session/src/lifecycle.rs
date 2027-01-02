use super::{Arc, LocalSessionService, Result, SessionError, SessionId};
use rsi_counters::Mutex;
use rsi_session_protocol::SessionLifecycle;
use std::{collections::BTreeMap, sync::Weak};

const CAPACITY: usize = 1024;

#[derive(Debug, Default)]
pub(super) struct Lifecycles(Mutex<BTreeMap<SessionId, Weak<SessionLifecycle>>>);
impl Lifecycles {
    pub(super) fn attached(&self, session: &SessionId) -> bool {
        self.0
            .lock()
            .expect("Session lifecycles poisoned")
            .get(session)
            .is_some_and(|gate| gate.strong_count() > 0)
    }
    pub(super) fn has_hard_owners(&self, session: &SessionId) -> bool {
        self.0
            .lock()
            .expect("Session lifecycles poisoned")
            .get(session)
            .and_then(Weak::upgrade)
            .is_some_and(|gate| gate.has_hard_owners())
    }
    fn gate(&self, session: &SessionId) -> Result<Arc<SessionLifecycle>> {
        let mut entries = self.0.lock().expect("Session lifecycles poisoned");
        if let Some(gate) = entries.get(session).and_then(Weak::upgrade) {
            return Ok(gate);
        }
        if rsi_counters::observe!(Budgets, entries.len() >= CAPACITY) {
            entries.retain(|_, gate| gate.strong_count() != 0);
            if entries.len() >= CAPACITY {
                return Err(SessionError::Capacity);
            }
        }
        let gate = Arc::new(SessionLifecycle::default());
        entries.insert(session.clone(), Arc::downgrade(&gate));
        Ok(gate)
    }
}

impl LocalSessionService {
    pub(super) fn lifecycle_gate(&self, session: &SessionId) -> Result<Arc<SessionLifecycle>> {
        // A durable attachment and a draft can compete for the last gate
        // even when the draft directory still has room.
        match self.lifecycles.gate(session) {
            Err(SessionError::Capacity) if self.drafts.sweep() => self.lifecycles.gate(session),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn advisory_ownership_does_not_allocate_or_require_registry_capacity() {
        let registry = Lifecycles::default();
        let mut gates: Vec<_> = (0..CAPACITY)
            .map(|n| {
                registry
                    .gate(&SessionId::new(format!("session-{n}")).unwrap())
                    .unwrap()
            })
            .collect();
        let absent = SessionId::new("absent").unwrap();
        assert!(!registry.has_hard_owners(&absent));
        assert!(matches!(
            registry.gate(&absent),
            Err(SessionError::Capacity)
        ));
        let owner = gates[0].attach().unwrap().hard().unwrap();
        assert!(registry.has_hard_owners(&SessionId::new("session-0").unwrap()));
        drop(owner);
        assert!(!registry.has_hard_owners(&SessionId::new("session-0").unwrap()));
        let first = SessionId::new("session-0").unwrap();
        assert!(Arc::ptr_eq(&gates[0], &registry.gate(&first).unwrap()));
        drop(gates.remove(0));
        assert!(!registry.attached(&first));
        let replacement = registry.gate(&absent).unwrap();
        assert!(matches!(registry.gate(&first), Err(SessionError::Capacity)));
        drop(replacement);
        assert!(registry.gate(&first).unwrap().attach().is_ok());
    }
}
