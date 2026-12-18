use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
#[derive(Debug)]
struct Backend {
    hub: Weak<StorageHub>,
    child: Mutex<Option<BackendLease>>,
    unlocked: Arc<AtomicBool>,
}
impl Drop for Backend {
    fn drop(&mut self) {
        let hub = self.hub.upgrade().unwrap();
        let unlocked = hub.backends.try_lock().is_ok();
        self.unlocked.store(unlocked, Ordering::SeqCst);
        if unlocked {
            drop(self.child.get_mut().unwrap().take());
        } else {
            std::mem::forget(self.child.get_mut().unwrap().take());
        }
    }
}
#[async_trait]
impl KvBackend for Backend {
    fn ensure_available(&self) -> Result<()> {
        Ok(())
    }
    fn capabilities(&self, _: crate::Layout) -> crate::Capabilities {
        crate::Capabilities::default()
    }
    async fn open(&self, _: crate::UnitDescriptor) -> crate::Result<crate::OpenedUnit> {
        unreachable!()
    }
}
#[test]
fn backend_destruction_can_withdraw_a_dependent_registration() {
    let hub = Arc::new(StorageHub::default());
    let unlocked = Arc::new(AtomicBool::new(false));
    let backend = |child| {
        Arc::new(Backend {
            hub: Arc::downgrade(&hub),
            child: Mutex::new(child),
            unlocked: unlocked.clone(),
        })
    };
    let child = hub.register("child", backend(None)).unwrap();
    let parent = hub.register("parent", backend(Some(child))).unwrap();
    drop(parent);
    assert!(unlocked.load(Ordering::SeqCst));
    assert!(hub.backends.lock().unwrap().is_empty());
}
