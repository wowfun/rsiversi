use futures_util::StreamExt as _;
use rsi_user_questions_protocol::{PendingChanges, PendingIdentity};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

const MAXIMUM_SUBSCRIBERS: usize = 1024;
const MAXIMUM_SESSIONS: usize = rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES;
type Subscribers = BTreeMap<Arc<str>, Vec<watch::Sender<()>>>;

pub(super) fn pending_identities<'a>(
    sessions: &[&str],
    pending: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<PendingIdentity> {
    pending
        .filter_map(|(session, turn_id, id)| {
            Some(PendingIdentity {
                session_index: sessions.binary_search(&session).ok()?,
                turn_id: turn_id.to_owned(),
                id: id.to_owned(),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub(super) struct Changes(Arc<Mutex<Registry>>);
#[derive(Debug, Default)]
struct Registry {
    sessions: Subscribers,
    subscribers: usize,
}

struct Registration {
    hub: Changes,
    sessions: Vec<Arc<str>>,
    sender: watch::Sender<()>,
}
impl Drop for Registration {
    fn drop(&mut self) {
        rsi_counters::observe!(Locking);
        let mut registry = self
            .hub
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for session in &self.sessions {
            if let Some(subscribers) = registry.sessions.get_mut(session) {
                subscribers.retain(|subscriber| !subscriber.same_channel(&self.sender));
                if subscribers.is_empty() {
                    registry.sessions.remove(session);
                }
            }
        }
        registry.subscribers -= 1;
    }
}

impl Changes {
    pub(super) fn subscribe(&self, sessions: &[impl AsRef<str>]) -> Option<PendingChanges> {
        rsi_counters::observe!(Budgets);
        if sessions.len() > MAXIMUM_SESSIONS {
            return None;
        }
        let mut sessions: Vec<Arc<str>> = sessions
            .iter()
            .map(|session| Arc::from(session.as_ref()))
            .collect();
        sessions.sort_unstable();
        sessions.dedup();
        let (sender, receiver) = watch::channel(());
        rsi_counters::observe!(Locking);
        let mut registry = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registry.subscribers == MAXIMUM_SUBSCRIBERS {
            return None;
        }
        for session in &sessions {
            registry
                .sessions
                .entry(session.clone())
                .or_default()
                .push(sender.clone());
        }
        registry.subscribers += 1;
        drop(registry);
        let registration = Registration {
            hub: self.clone(),
            sessions,
            sender,
        };
        Some(
            futures_util::stream::unfold(
                (receiver, registration),
                |(mut receiver, registration)| async move {
                    receiver.changed().await.ok()?;
                    Some(((), (receiver, registration)))
                },
            )
            .boxed(),
        )
    }
    pub(super) fn notify(&self, session: &str) {
        rsi_counters::observe!(Locking);
        let registry = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(subscribers) = registry.sessions.get(session) {
            for sender in subscribers {
                sender.send_replace(());
            }
        }
    }
    pub(super) fn notify_all(&self) {
        rsi_counters::observe!(Locking);
        let registry = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for subscribers in registry.sessions.values() {
            for sender in subscribers {
                sender.send_replace(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Changes, MAXIMUM_SUBSCRIBERS};
    use futures_util::{FutureExt as _, StreamExt as _};

    #[tokio::test]
    async fn scoped_changes_coalesce_and_registration_drop_reclaims_keys() {
        let hub = Changes::default();
        let mut first = hub.subscribe(&["first"]).unwrap();
        let mut both = hub.subscribe(&["first", "second", "first"]).unwrap();
        assert_eq!(hub.0.lock().unwrap().sessions["first"].len(), 2);
        hub.notify("unrelated");
        assert!(first.next().now_or_never().is_none());
        hub.notify("second");
        hub.notify("second");
        assert_eq!(both.next().now_or_never(), Some(Some(())));
        assert!(both.next().now_or_never().is_none());
        assert!(first.next().now_or_never().is_none());
        hub.notify("first");
        hub.notify("second");
        assert_eq!(both.next().now_or_never(), Some(Some(())));
        assert!(both.next().now_or_never().is_none());
        assert_eq!(first.next().now_or_never(), Some(Some(())));
        drop(both);
        hub.notify("first");
        assert_eq!(first.next().now_or_never(), Some(Some(())));
        assert_eq!(hub.0.lock().unwrap().sessions.len(), 1);
        drop(first);
        let registry = hub.0.lock().unwrap();
        assert_eq!(registry.subscribers, 0);
        assert!(registry.sessions.is_empty());
    }

    #[test]
    fn subscriptions_have_atomic_capacity_and_reuse_it_after_drop() {
        let hub = Changes::default();
        let mut subscriptions = (0..MAXIMUM_SUBSCRIBERS)
            .map(|_| hub.subscribe(&["session"]).unwrap())
            .collect::<Vec<_>>();
        assert!(hub.subscribe(&["other"]).is_none());
        assert_eq!(hub.0.lock().unwrap().sessions.len(), 1);
        subscriptions.pop();
        let replacement = hub.subscribe(&["other"]).unwrap();
        drop(subscriptions);
        drop(replacement);
        assert!(hub.0.lock().unwrap().sessions.is_empty());
    }

    #[tokio::test]
    async fn empty_selection_is_idle_and_drop_releases_its_subscriber_slot() {
        let hub = Changes::default();
        for _ in 0..=MAXIMUM_SUBSCRIBERS {
            let mut subscription = hub.subscribe(&[] as &[&str]).unwrap();
            hub.notify_all();
            assert!(subscription.next().now_or_never().is_none());
            assert_eq!(hub.0.lock().unwrap().subscribers, 1);
            drop(subscription);
            assert_eq!(hub.0.lock().unwrap().subscribers, 0);
            assert!(hub.0.lock().unwrap().sessions.is_empty());
        }
    }
}
