//! Process-local Session admission and read-to-source ownership transfer.
use crate::{Result, SessionError, SessionHeader};
use rsi_counters::Mutex;
use std::sync::{Arc, MutexGuard, Weak};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Open,
    Closing,
    Retiring,
    Purged,
}
#[derive(Debug)]
struct State {
    epoch: u64,
    phase: Phase,
    header: Weak<SessionHeader>,
    reads: usize,
    hard: usize,
    cancel: Option<CancellationToken>,
}
/// One shared lifecycle gate for an exact Session in a service generation.
#[derive(Debug)]
pub struct SessionLifecycle {
    state: Mutex<State>,
    changed: Notify,
}
impl Default for SessionLifecycle {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                epoch: 1,
                phase: Phase::Open,
                header: Weak::new(),
                reads: 0,
                hard: 0,
                cancel: None,
            }),
            changed: Notify::new(),
        }
    }
}
/// A handle's immutable admission generation; reopening does not renew it.
#[derive(Clone, Debug)]
pub struct SessionEpoch {
    gate: Arc<SessionLifecycle>,
    epoch: u64,
}
/// An actual operation owner, retained until the work has really drained.
#[derive(Debug)]
pub struct SessionLifecycleActivity {
    epoch: SessionEpoch,
    hard: bool,
    cancel: CancellationToken,
}
/// Exclusive closing owner; only pre-retirement failure can reopen admission.
#[derive(Debug)]
pub struct SessionClosing {
    gate: Arc<SessionLifecycle>,
    cancel: Option<CancellationToken>,
}
impl SessionLifecycle {
    // A poisoned partially transitioned gate cannot safely admit new ownership.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("Session lifecycle poisoned")
    }

    /// Binds a newly attached handle to the current open generation.
    pub fn attach(self: &Arc<Self>) -> Result<SessionEpoch> {
        self.bind(&self.lock())
    }

    /// Binds an attachment and borrows any live published Header from the
    /// same epoch. The caller must still authorize the Header and location.
    pub fn attach_with_header(
        self: &Arc<Self>,
    ) -> Result<(SessionEpoch, Option<Arc<SessionHeader>>)> {
        let state = self.lock();
        Ok((self.bind(&state)?, state.header.upgrade()))
    }

    fn bind(self: &Arc<Self>, state: &State) -> Result<SessionEpoch> {
        if state.phase != Phase::Open {
            return Err(SessionError::ShuttingDown);
        }
        Ok(SessionEpoch {
            gate: self.clone(),
            epoch: state.epoch,
        })
    }
    /// Samples hard ownership without changing admission or cancelling readers.
    pub fn has_hard_owners(&self) -> bool {
        let state = self.lock();
        state.phase != Phase::Open || state.hard != 0
    }
    /// Atomically closes distinct gates in caller-supplied stable identity order.
    /// No reader is cancelled unless every gate admits retirement.
    pub fn close_many(gates: &[Arc<Self>]) -> Result<Vec<SessionClosing>> {
        if rsi_counters::observe!(Budgets, gates.len() > 256) {
            return Err(SessionError::Invalid("excessive lifecycle gates".into()));
        }
        let mut states = Vec::with_capacity(gates.len());
        for (i, gate) in gates.iter().enumerate() {
            // A duplicate cannot acquire the lock still held by the earlier slot.
            states.push(gate.state.try_lock().map_err(|_| {
                if gates[..i].iter().any(|old| Arc::ptr_eq(old, gate)) {
                    SessionError::Invalid("duplicate lifecycle gates".into())
                } else {
                    SessionError::Capacity
                }
            })?);
        }
        if states
            .iter()
            .any(|state| state.phase != Phase::Open || state.hard != 0)
        {
            return Err(SessionError::Capacity);
        }
        let mut owners = Vec::with_capacity(gates.len());
        for (gate, state) in gates.iter().zip(&mut states) {
            state.phase = Phase::Closing;
            state.header = Weak::new();
            owners.push(SessionClosing {
                gate: gate.clone(),
                cancel: state.cancel.take(),
            });
        }
        drop(states);
        for owner in &mut owners {
            if let Some(cancel) = owner.cancel.take() {
                cancel.cancel();
            }
        }
        Ok(owners)
    }
}
impl SessionEpoch {
    /// Rejects closed or previous generations, including cached Header reads.
    pub fn check(&self) -> Result<()> {
        self.open_state().map(drop)
    }

    /// Shares only this Session's immutable, published Header. A weak
    /// association expires with its last owner and is cleared on close.
    pub fn share_published_header(&self, header: &Arc<SessionHeader>) -> Result<()> {
        self.open_state()?.header = Arc::downgrade(header);
        Ok(())
    }

    fn open_state(&self) -> Result<MutexGuard<'_, State>> {
        let state = self.gate.lock();
        rsi_counters::observe!(Verification);
        if state.phase != Phase::Open || state.epoch != self.epoch {
            Err(SessionError::ShuttingDown)
        } else {
            Ok(state)
        }
    }
    /// Admits a cancellable read with a retained completion guard.
    pub fn read(&self) -> Result<SessionLifecycleActivity> {
        self.begin(false)
    }
    /// Admits mutation or live-source work that must block maintenance.
    pub fn hard(&self) -> Result<SessionLifecycleActivity> {
        self.begin(true)
    }
    fn begin(&self, hard: bool) -> Result<SessionLifecycleActivity> {
        let mut state = self.open_state()?;
        let count = if hard {
            &mut state.hard
        } else {
            &mut state.reads
        };
        *count = count.checked_add(1).ok_or(SessionError::Capacity)?;
        Ok(SessionLifecycleActivity {
            epoch: self.clone(),
            hard,
            cancel: state
                .cancel
                .get_or_insert_with(CancellationToken::new)
                .clone(),
        })
    }
}
impl SessionLifecycleActivity {
    /// Cancels only when this admission generation closes.
    pub fn retiring(&self) -> &CancellationToken {
        &self.cancel
    }
    /// Atomically promotes the exact read owner before it can authorize native work.
    pub fn promote(&mut self) -> Result<()> {
        if !self.hard {
            let mut state = self.epoch.open_state()?;
            state.hard = state.hard.checked_add(1).ok_or(SessionError::Capacity)?;
            state.reads -= 1;
            self.hard = true;
        }
        Ok(())
    }
}
impl Drop for SessionLifecycleActivity {
    fn drop(&mut self) {
        let mut state = self.epoch.gate.lock();
        if self.hard {
            state.hard -= 1;
            return;
        }
        state.reads -= 1;
        if state.reads == 0 && state.phase != Phase::Open {
            drop(state);
            self.epoch.gate.changed.notify_waiters();
        }
    }
}
impl SessionClosing {
    /// Waits for actual retained read ownership, with registration before observation.
    pub async fn drained(&self) {
        loop {
            let changed = self.gate.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.gate.lock().reads == 0 {
                return;
            }
            changed.await;
        }
    }
    /// Records that Store acknowledged durable retirement. No subsequent error reopens it.
    pub fn retiring(&self) {
        let mut state = self.gate.lock();
        if state.phase != Phase::Purged {
            state.phase = Phase::Retiring;
        }
    }
    /// Marks the same durable retirement complete after the Store receipt confirms it.
    pub fn purged(&self) -> Result<()> {
        let mut state = self.gate.lock();
        rsi_counters::observe!(Verification);
        if state.phase != Phase::Retiring {
            return Err(SessionError::ShuttingDown);
        }
        state.phase = Phase::Purged;
        Ok(())
    }
}
impl Drop for SessionClosing {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        rsi_counters::observe!(Verification);
        // Only this owner can reopen the gate, and only before Store retirement.
        if state.phase == Phase::Closing
            && let Some(epoch) = state.epoch.checked_add(1)
        {
            state.epoch = epoch;
            state.phase = Phase::Open;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_can_drop_sibling_reads_immediately_after_the_group_closes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{Context, Wake, Waker};

        struct Reader {
            gates: [Arc<SessionLifecycle>; 2],
            closed: AtomicBool,
        }
        impl Wake for Reader {
            fn wake(self: Arc<Self>) {
                // Dropping a read acquires its gate. Probe instead of blocking the test.
                self.closed.store(
                    self.gates.iter().all(|gate| {
                        gate.state
                            .try_lock()
                            .is_ok_and(|state| state.phase == Phase::Closing)
                    }),
                    Ordering::Relaxed,
                );
            }
        }
        let reader = Arc::new(Reader {
            gates: std::array::from_fn(|_| Arc::new(SessionLifecycle::default())),
            closed: AtomicBool::new(false),
        });
        let read = reader.gates[0].attach().unwrap().read().unwrap();
        let waker = Waker::from(reader.clone());
        let mut cx = Context::from_waker(&waker);
        let mut cancelled = std::pin::pin!(read.retiring().cancelled());
        assert!(cancelled.as_mut().poll(&mut cx).is_pending());
        let _owners = SessionLifecycle::close_many(&reader.gates).unwrap();
        assert!(cancelled.as_mut().poll(&mut cx).is_ready());
        assert!(reader.closed.load(Ordering::Relaxed));
    }

    #[test]
    fn group_close_never_cancels_an_earlier_reader_when_a_later_owner_is_busy() {
        let first = Arc::new(SessionLifecycle::default());
        let second = Arc::new(SessionLifecycle::default());
        let read = first.attach().unwrap().read().unwrap();
        assert!(matches!(
            SessionLifecycle::close_many(&[first.clone(), first.clone()]),
            Err(SessionError::Invalid(_))
        ));
        let hard = second.attach().unwrap().hard().unwrap();
        assert!(SessionLifecycle::close_many(&[first.clone(), second.clone()]).is_err());
        assert!(!read.retiring().is_cancelled());
        assert!(first.attach().is_ok());
        drop(hard);
        let closing = SessionLifecycle::close_many(&[first.clone(), second.clone()]).unwrap();
        assert!(read.retiring().is_cancelled());
        assert!(first.attach().is_err());
        assert!(second.attach().is_err());
        drop(read);
        drop(closing);
        assert!(first.attach().is_ok());
        assert!(second.attach().is_ok());
    }
    #[tokio::test]
    async fn a_close_wakes_only_when_its_last_reader_releases_even_after_rollback() {
        let gate = Arc::new(SessionLifecycle::default());
        let close = || {
            SessionLifecycle::close_many(std::slice::from_ref(&gate))
                .unwrap()
                .remove(0)
        };
        let epoch = gate.attach().unwrap();
        let notification = gate.changed.notified();
        tokio::pin!(notification);
        assert!(!notification.as_mut().enable());
        drop(epoch.read().unwrap());
        drop(epoch.hard().unwrap());
        assert!(!notification.as_mut().enable(), "open gates have no drain");

        let retained = epoch.read().unwrap();
        drop(close());
        let current = gate.attach().unwrap().read().unwrap();
        let closing = close();
        let waiting = closing.drained();
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        drop(current);
        assert!(
            !notification.as_mut().enable(),
            "the old worker is still live"
        );
        drop(retained);
        assert!(notification.as_mut().enable());
        assert!(futures_util::poll!(&mut waiting).is_ready());

        // A close which has not yet polled also sees the completed release.
        assert!(futures_util::poll!(std::pin::pin!(closing.drained())).is_ready());
    }

    #[tokio::test]
    async fn promotion_close_and_rollback_are_one_atomic_generation_boundary() {
        let gate = Arc::new(SessionLifecycle::default());
        let old = gate.attach().unwrap();
        let mut read = old.read().unwrap();
        read.promote().unwrap();
        assert!(matches!(
            SessionLifecycle::close_many(std::slice::from_ref(&gate)),
            Err(SessionError::Capacity)
        ));
        assert!(!read.retiring().is_cancelled());
        drop(read);
        let mut read = old.read().unwrap();
        let closing = SessionLifecycle::close_many(std::slice::from_ref(&gate))
            .unwrap()
            .remove(0);
        assert!(read.retiring().is_cancelled());
        assert!(read.promote().is_err());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1), closing.drained())
                .await
                .is_err()
        );
        drop(read);
        closing.drained().await;
        drop(closing);
        assert!(old.hard().is_err());
        assert!(gate.attach().unwrap().read().is_ok());
        let closing = SessionLifecycle::close_many(std::slice::from_ref(&gate))
            .unwrap()
            .remove(0);
        closing.retiring();
        closing.retiring();
        closing.purged().unwrap();
        closing.retiring();
        assert_eq!(gate.lock().phase, Phase::Purged);
        drop(closing);
        assert!(gate.attach().is_err());
    }
}
