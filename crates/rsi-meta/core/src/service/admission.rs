use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

#[derive(Debug, Default)]
pub(crate) struct AdmissionLease {
    state: AtomicUsize,
    drained: Notify,
}

impl AdmissionLease {
    const CLOSED: usize = 1 << (usize::BITS - 1);
    const ACTIVE: usize = Self::CLOSED - 1;

    pub(crate) fn acquire(self: &Arc<Self>) -> Option<LeaseGuard> {
        let mut current = self.state.load(Ordering::Acquire);
        loop {
            if current & Self::CLOSED != 0 {
                return None;
            }
            if current & Self::ACTIVE == Self::ACTIVE {
                return None;
            }
            match self.state.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
        Some(LeaseGuard {
            lease: Arc::clone(self),
        })
    }

    pub(crate) fn close(&self) {
        self.state.fetch_or(Self::CLOSED, Ordering::AcqRel);
    }

    /// Call after closing. The count can only fall and zero is final.
    pub(crate) async fn wait_drained(&self) {
        let drained = self.drained.notified();
        if self.state.load(Ordering::Acquire) != Self::CLOSED {
            drained.await;
        }
    }

    fn release(&self) {
        let previous = self.state.fetch_sub(1, Ordering::AcqRel);
        debug_assert_ne!(previous & Self::ACTIVE, 0);
        if previous == Self::CLOSED | 1 {
            self.drained.notify_waiters();
        }
    }
}

#[derive(Debug)]
pub(crate) struct LeaseGuard {
    lease: Arc<AdmissionLease>,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.lease.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_last_release_after_closure_notifies_drainers() {
        let lease = Arc::new(AdmissionLease::default());
        let mut signal = std::pin::pin!(lease.drained.notified());
        drop(lease.acquire().unwrap());
        assert!(futures_util::poll!(&mut signal).is_pending());

        let first = lease.acquire().unwrap();
        let last = lease.acquire().unwrap();
        lease.close();
        let mut draining = std::pin::pin!(lease.wait_drained());
        assert!(futures_util::poll!(&mut draining).is_pending());
        drop(first);
        assert!(futures_util::poll!(&mut signal).is_pending());
        drop(last);
        assert!(futures_util::poll!(&mut signal).is_ready());
        assert!(futures_util::poll!(&mut draining).is_ready());
        assert!(lease.acquire().is_none());
        assert!(futures_util::poll!(std::pin::pin!(lease.wait_drained())).is_ready());
    }
}
