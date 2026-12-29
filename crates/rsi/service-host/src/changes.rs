use futures_util::StreamExt as _;
use rsi_counters::Mutex;
use rsi_user_questions_protocol::{PendingChanges, PendingIdentity};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAXIMUM_SUBSCRIBERS: usize = 1024;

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

#[derive(Clone, Debug)]
pub(super) struct Changes<S>(Arc<Mutex<Vec<Subscriber<S>>>>);

impl<S> Default for Changes<S> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

#[derive(Debug)]
struct Subscriber<S> {
    sessions: Arc<[S]>,
    signal: Arc<Signal>,
}

impl<S: AsRef<str>> Subscriber<S> {
    fn single(&self) -> Option<&str> {
        match &*self.sessions {
            [one] => Some(one.as_ref()),
            _ => None,
        }
    }
    fn signal(&self) {
        if !self.signal.ready.swap(true, Ordering::Release) {
            self.signal.waker.wake();
        }
    }
}

#[derive(Debug, Default)]
struct Signal {
    ready: AtomicBool,
    waker: futures_util::task::AtomicWaker,
}

struct Registration<S> {
    hub: Changes<S>,
    signal: Arc<Signal>,
}
impl<S> futures_util::Stream for Registration<S> {
    type Item = ();
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        if !self.signal.ready.swap(false, Ordering::Acquire) {
            self.signal.waker.register(cx.waker());
            // A change may have won the race to register. Consume it now
            // without retaining a waker for a completed poll.
            if !self.signal.ready.swap(false, Ordering::Acquire) {
                return std::task::Poll::Pending;
            }
            self.signal.waker.take();
        }
        std::task::Poll::Ready(Some(()))
    }
}

impl<S> Drop for Registration<S> {
    fn drop(&mut self) {
        self.hub
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|s| !Arc::ptr_eq(&s.signal, &self.signal));
    }
}

impl<S: Clone + AsRef<str> + Send + Sync + 'static> Changes<S> {
    pub(super) fn subscribe(&self, sessions: Arc<[S]>) -> Option<PendingChanges> {
        let mut registry = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if rsi_counters::observe!(Budgets, registry.len() == MAXIMUM_SUBSCRIBERS) {
            return None;
        }
        let signal = Arc::new(Signal::default());
        let subscriber = Subscriber {
            sessions,
            signal: signal.clone(),
        };
        // Empty and tree selections precede the sorted single-Session listeners.
        let position = registry.partition_point(|s| s.single() <= subscriber.single());
        registry.insert(position, subscriber);
        drop(registry);
        Some(
            Registration {
                hub: self.clone(),
                signal,
            }
            .boxed(),
        )
    }

    pub(super) fn notify(&self, session: &str) {
        let registry = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (trees, singles) =
            registry.split_at(registry.partition_point(|s| s.single().is_none()));
        for subscriber in trees {
            if subscriber
                .sessions
                .binary_search_by(|s| s.as_ref().cmp(session))
                .is_ok()
            {
                subscriber.signal();
            }
        }
        let start = singles.partition_point(|s| s.single() < Some(session));
        for subscriber in singles[start..]
            .iter()
            .take_while(|s| s.single() == Some(session))
        {
            subscriber.signal();
        }
    }
    pub(super) fn notify_all(&self) {
        let registry = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for subscriber in registry.iter() {
            if !subscriber.sessions.is_empty() {
                subscriber.signal();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Changes, MAXIMUM_SUBSCRIBERS};
    use futures_util::{FutureExt as _, StreamExt as _};
    use std::sync::Arc;

    #[tokio::test]
    async fn scoped_changes_coalesce_and_registration_drop_reclaims_keys() {
        let hub = Changes::default();
        let mut first = hub.subscribe(Arc::from(["first"])).unwrap();
        let mut both = hub
            .subscribe(Arc::from(["first", "first", "second"]))
            .unwrap();
        assert_eq!(hub.0.lock().unwrap().len(), 2);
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
        assert_eq!(hub.0.lock().unwrap().len(), 1);
        drop(first);
        assert!(hub.0.lock().unwrap().is_empty());
    }

    #[test]
    fn only_a_waiting_listener_is_woken_once_per_batch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Poll, Wake, Waker};

        #[derive(Default)]
        struct Listener(AtomicUsize);
        impl Wake for Listener {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let hub = Changes::default();
        let mut stream = hub.subscribe(Arc::from(["target"])).unwrap();
        let listener = Arc::new(Listener::default());
        let waker = Waker::from(listener.clone());
        let mut cx = Context::from_waker(&waker);
        hub.notify("target");
        assert_eq!(stream.as_mut().poll_next(&mut cx), Poll::Ready(Some(())));
        hub.notify("target");
        assert_eq!(listener.0.load(Ordering::Relaxed), 0);
        assert_eq!(stream.as_mut().poll_next(&mut cx), Poll::Ready(Some(())));
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        hub.notify("target");
        hub.notify_all();
        assert_eq!(listener.0.load(Ordering::Relaxed), 1);
        assert_eq!(stream.as_mut().poll_next(&mut cx), Poll::Ready(Some(())));
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        drop(stream);
        hub.notify("target");
        assert_eq!(listener.0.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn mixed_groups_preserve_independent_subscriptions_when_one_drops() {
        let hub = Changes::default();
        let mut last = hub.subscribe(Arc::from(["z"])).unwrap();
        let mut matching = hub.subscribe(Arc::from(["m"])).unwrap();
        let mut tree = hub.subscribe(Arc::from(["a", "m", "y"])).unwrap();
        let mut first = hub.subscribe(Arc::from(["a"])).unwrap();
        let mut same = hub.subscribe(Arc::from(["m"])).unwrap();
        hub.notify("m");
        assert!(first.next().now_or_never().is_none());
        assert!(last.next().now_or_never().is_none());
        for listener in [&mut matching, &mut tree, &mut same] {
            assert_eq!(listener.next().now_or_never(), Some(Some(())));
        }
        drop(matching);
        hub.notify("m");
        hub.notify_all();
        for listener in [&mut last, &mut first, &mut tree, &mut same] {
            assert_eq!(listener.next().now_or_never(), Some(Some(())));
            assert!(listener.next().now_or_never().is_none());
        }
    }

    #[test]
    fn subscriptions_have_atomic_capacity_and_reuse_it_after_drop() {
        let hub = Changes::default();
        let mut subscriptions = (0..MAXIMUM_SUBSCRIBERS)
            .map(|_| hub.subscribe(Arc::from(["session"])).unwrap())
            .collect::<Vec<_>>();
        assert!(hub.subscribe(Arc::from(["other"])).is_none());
        assert_eq!(hub.0.lock().unwrap().len(), MAXIMUM_SUBSCRIBERS);
        subscriptions.pop();
        let replacement = hub.subscribe(Arc::from(["other"])).unwrap();
        drop(subscriptions);
        drop(replacement);
        assert!(hub.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn empty_selection_is_idle_and_drop_releases_its_subscriber_slot() {
        let hub = Changes::default();
        for _ in 0..=MAXIMUM_SUBSCRIBERS {
            let mut subscription = hub.subscribe(Arc::from([] as [&str; 0])).unwrap();
            hub.notify_all();
            assert!(subscription.next().now_or_never().is_none());
            assert_eq!(hub.0.lock().unwrap().len(), 1);
            drop(subscription);
            assert!(hub.0.lock().unwrap().is_empty());
        }
    }
}
