//! Only an unpublished generation owns mutable catalog state.

use rsi_counters::Mutex;
use rsi_meta::RuntimeIdentity;
use std::sync::{Arc, Weak};

#[derive(Debug)]
pub(super) struct Registrar<T> {
    pub(super) runtime: RuntimeIdentity,
    pub(super) state: Weak<Mutex<Option<T>>>,
}

#[derive(Debug)]
pub(super) struct Stage<T> {
    state: Option<Arc<Mutex<Option<T>>>>,
    registrar: Arc<Registrar<T>>,
}

impl<T> Stage<T> {
    pub(super) fn new(runtime: RuntimeIdentity) -> Self
    where
        T: Default,
    {
        let state = Arc::new(Mutex::new(Some(T::default())));
        Self {
            registrar: Arc::new(Registrar {
                runtime,
                state: Arc::downgrade(&state),
            }),
            state: Some(state),
        }
    }

    pub(super) fn registrar(&self) -> Arc<Registrar<T>> {
        self.registrar.clone()
    }

    pub(super) fn close(&mut self) -> Option<T> {
        let owner = self.state.take()?;
        // An in-flight insertion may have upgraded its weak reference.
        // Taking the value under its lock prevents publication after close.
        owner.lock().expect("catalog stage poisoned").take()
    }
}

impl<T> Drop for Stage<T> {
    fn drop(&mut self) {
        // Drop user callbacks outside the lock, including on rollback.
        drop(self.close());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sealing_and_rollback_close_an_in_flight_registration() {
        let runtime = rsi_meta::Runtime::default();
        for seal in [true, false] {
            let mut stage = Stage::<Vec<u8>>::new(runtime.root().runtime_identity());
            let registrar = stage.registrar();
            // The registrar found the candidate just before Meta invoked its insertion.
            let pending = registrar.state.upgrade().unwrap();
            pending.lock().unwrap().as_mut().unwrap().push(1);
            if seal {
                assert_eq!(stage.close().unwrap(), [1]);
                assert!(stage.close().is_none());
            }
            drop(stage);
            assert!(pending.lock().unwrap().is_none());
            drop(pending);
            assert!(registrar.state.upgrade().is_none());
        }
        assert!(runtime.shutdown().await.is_clean());
    }
}
