use crate::invocation::Invocation;
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiDispatch, ApiError, ApiHandler, ApiInvocation, ApiRegistrar, ApiRegistration,
    ApiResponseCapacity, ByteBudget, CallOrigin, DeviceId, OperationClass, OperationId,
    OperationSpec, RegistrationControl, Result,
};
use rsi_meta::Execution;
use std::collections::HashMap;
use std::sync::{
    Arc, RwLock, RwLockReadGuard, RwLockWriteGuard,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const GLOBAL_CALLS: [usize; 3] = [16, 32, 64];
const DEVICE_CALLS: [usize; 3] = [4, 8, 16];
const DEVICE_PRUNE_THRESHOLD: usize = 64;

#[derive(Debug, Default)]
struct Routes {
    closed: bool,
    entries: HashMap<OperationId, Arc<Entry>>,
}

impl Routes {
    fn retire(&mut self, entry: &Entry) {
        if !entry.retired.swap(true, Ordering::Release) && entry.release() {
            self.entries.remove(&entry.spec.id);
        }
    }
}

/// One registry generation with explicit task execution and bounded resource lanes.
#[derive(Clone, Debug)]
pub struct ApiRegistry {
    pub(crate) execution: Execution,
    pub(crate) state: Arc<Shared>,
    input: [ByteBudget; 3],
    output: [ByteBudget; 3],
}

#[derive(Debug, Default)]
pub(crate) struct Shared {
    routes: RwLock<Routes>,
    calls: Quota,
    devices: RwLock<HashMap<DeviceId, Arc<Quota>>>,
    ingresses: RwLock<HashMap<(String, String), Arc<Quota>>>,
}

#[derive(Debug, Default)]
struct Quota {
    lanes: [AtomicUsize; 3],
}

impl Quota {
    fn try_acquire(&self, lane: usize, limit: usize) -> bool {
        self.lanes[lane]
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < limit).then_some(count + 1)
            })
            .is_ok()
    }

    fn release(&self, lane: usize) {
        self.lanes[lane].fetch_sub(1, Ordering::Relaxed);
    }
}

impl Shared {
    fn open_routes(&self) -> Result<RwLockReadGuard<'_, Routes>> {
        let routes = self
            .routes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if routes.closed {
            return Err(ApiError::ShuttingDown);
        }
        Ok(routes)
    }

    fn write_routes(&self) -> RwLockWriteGuard<'_, Routes> {
        self.routes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn drain(&self, entry: &Arc<Entry>) {
        let removed = entry.drained.notified();
        let registered = self
            .routes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&entry.spec.id)
            .is_some_and(|current| Arc::ptr_eq(current, entry));
        if registered {
            removed.await;
        }
    }

    fn device_quota(&self, id: &DeviceId) -> Arc<Quota> {
        {
            let map = self
                .devices
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(quota) = map.get(id) {
                return quota.clone();
            }
        }
        let mut map = self
            .devices
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() >= DEVICE_PRUNE_THRESHOLD {
            // The write guard excludes new lookups. Every live slot owns a share.
            map.retain(|_, quota| Arc::strong_count(quota) > 1);
        }
        map.entry(id.clone()).or_default().clone()
    }

    fn ingress_quota(&self, host_id: &str, ingress_id: &str) -> Arc<Quota> {
        {
            let map = self
                .ingresses
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(quota) = map
                .iter()
                .find_map(|((h, i), q)| (h == host_id && i == ingress_id).then_some(q))
            {
                return quota.clone();
            }
        }
        let mut map = self
            .ingresses
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() >= DEVICE_PRUNE_THRESHOLD {
            map.retain(|_, quota| Arc::strong_count(quota) > 1);
        }
        map.entry((host_id.to_owned(), ingress_id.to_owned()))
            .or_default()
            .clone()
    }
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub spec: OperationSpec,
    pub handler: Arc<dyn ApiHandler>,
    pub retired: AtomicBool,
    pub retiring: CancellationToken,
    // One share for the registration, plus one per admitted invocation.
    owners: AtomicUsize,
    drained: Notify,
}

impl ApiRegistry {
    /// Creates independent input/output budgets and the standard non-queuing limits.
    pub fn new(execution: Execution) -> Self {
        Self {
            execution,
            state: Arc::default(),
            input: budgets(),
            output: budgets(),
        }
    }

    /// Fences all registrations and awaits their active calls and streams.
    pub async fn close(&self) {
        let entries = {
            let mut routes = self.state.write_routes();
            routes.closed = true;
            let entries: Vec<_> = routes.entries.values().cloned().collect();
            for entry in &entries {
                routes.retire(entry);
            }
            entries
        };
        for entry in &entries {
            entry.retiring.cancel();
        }
        for entry in entries {
            self.state.drain(&entry).await;
        }
    }
}

fn budgets() -> [ByteBudget; 3] {
    [
        ByteBudget::new(2 * 1024 * 1024).expect("constant is below the API ceiling"),
        ByteBudget::default(),
        ByteBudget::default(),
    ]
}

impl ApiRegistrar for ApiRegistry {
    fn register(
        &self,
        spec: OperationSpec,
        handler: Arc<dyn ApiHandler>,
    ) -> Result<ApiRegistration> {
        spec.validate()?;
        let mut routes = self.state.write_routes();
        if routes.closed {
            return Err(ApiError::ShuttingDown);
        }
        if routes.entries.contains_key(&spec.id) {
            return Err(ApiError::Invalid(
                "operation is already registered or draining".into(),
            ));
        }
        if routes.entries.len() == rsi_api_protocol::MAXIMUM_OPERATIONS {
            return Err(ApiError::Capacity);
        }
        let entry = Arc::new(Entry {
            spec,
            handler,
            retired: AtomicBool::new(false),
            retiring: CancellationToken::new(),
            owners: AtomicUsize::new(1),
            drained: Notify::new(),
        });
        routes.entries.insert(entry.spec.id.clone(), entry.clone());
        Ok(ApiRegistration::new(Arc::new(Registration {
            shared: self.state.clone(),
            entry,
        })))
    }
}

impl ApiDispatch for ApiRegistry {
    fn input_budget(&self, class: OperationClass) -> ByteBudget {
        self.input[class.lane()].clone()
    }
    fn operation(
        &self,
        key: &rsi_api_protocol::OperationKey,
        origin: &CallOrigin,
    ) -> Result<OperationSpec> {
        let routes = self.state.open_routes()?;
        let entry = routes
            .entries
            .get(&key.id)
            .ok_or(ApiError::UnknownOperation)?;
        if !entry.spec.access.permits(origin) {
            return Err(ApiError::UnknownOperation);
        }
        if entry.spec.protocol != key.protocol {
            return Err(ApiError::ProtocolMismatch);
        }
        if entry.retired.load(Ordering::Acquire) {
            return Err(ApiError::OperationRetiring);
        }
        Ok(entry.spec.clone())
    }
    fn admit_with_browser_owner(
        &self,
        operation: &rsi_api_protocol::OperationCall,
        mut origin: CallOrigin,
        browser_owner: Option<rsi_api_protocol::DeviceId>,
    ) -> Result<Box<dyn ApiInvocation>> {
        if origin.is_revoked() {
            return Err(ApiError::Unauthorized);
        }
        let routes = self.state.open_routes()?;
        let entry = routes
            .entries
            .get(&operation.key.id)
            .ok_or(ApiError::UnknownOperation)?;
        if !entry.spec.access.permits(&origin) {
            return Err(ApiError::Unauthorized);
        }
        if entry.spec.protocol != operation.key.protocol {
            return Err(ApiError::ProtocolMismatch);
        }
        if entry.spec.shape() != operation.shape {
            return Err(ApiError::CallShapeMismatch);
        }
        if entry.retired.load(Ordering::Acquire) {
            return Err(ApiError::OperationRetiring);
        }
        let mut credential_id = None;
        if entry.spec.access == rsi_api_protocol::OperationAccess::Authenticated
            && let (CallOrigin::Device(device), Some(owner)) = (&mut origin, browser_owner)
        {
            credential_id = Some(std::mem::replace(&mut device.id, owner));
        }
        let lane = entry.spec.class.lane();
        if !self.state.calls.try_acquire(lane, GLOBAL_CALLS[lane]) {
            return Err(ApiError::Capacity);
        }
        let device_quota = match &origin {
            CallOrigin::Device(device) => {
                let quota = self.state.device_quota(&device.id);
                if !quota.try_acquire(lane, DEVICE_CALLS[lane]) {
                    self.state.calls.release(lane);
                    return Err(ApiError::Capacity);
                }
                Some(quota)
            }
            CallOrigin::Ingress(ingress) => {
                let quota = self
                    .state
                    .ingress_quota(&ingress.host_id, &ingress.ingress_id);
                if !quota.try_acquire(lane, DEVICE_CALLS[lane]) {
                    self.state.calls.release(lane);
                    return Err(ApiError::Capacity);
                }
                Some(quota)
            }
            CallOrigin::Local => None,
        };
        entry.owners.fetch_add(1, Ordering::Relaxed);
        let entry = Arc::clone(entry);
        drop(routes);
        let quota = Arc::new(QuotaOwner {
            shared: self.state.clone(),
            origin,
            device_quota,
            class: entry.spec.class,
        });
        let owner = CallOwner {
            entry,
            credential_id,
            quota,
        };
        let spec = &owner.entry.spec;
        let output = if spec.class == OperationClass::Subscription {
            ApiResponseCapacity::Subscription {
                budget: self.output[lane].clone(),
                maximum: spec.maximum_response_bytes,
            }
        } else if spec.effect == rsi_api_protocol::OperationEffect::Read {
            ApiResponseCapacity::Finite(rsi_api_protocol::FiniteResponseCapacity::Measured {
                budget: self.output[lane].clone(),
                maximum: spec.maximum_response_bytes,
            })
        } else {
            ApiResponseCapacity::Finite(
                self.output[lane]
                    .reserve(spec.maximum_response_bytes)?
                    .into(),
            )
        };
        Ok(Box::new(Invocation {
            execution: self.execution.clone(),
            owner,
            input: self.input[lane].clone(),
            output,
        }))
    }

    fn operations(&self) -> Result<Vec<OperationSpec>> {
        let routes = self.state.open_routes()?;
        let mut specs: Vec<_> = routes
            .entries
            .values()
            .filter(|entry| !entry.retired.load(Ordering::Acquire))
            .map(|entry| entry.spec.clone())
            .collect();
        drop(routes);
        specs.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(specs)
    }
}

#[derive(Debug)]
struct Registration {
    shared: Arc<Shared>,
    entry: Arc<Entry>,
}
#[async_trait]
impl RegistrationControl for Registration {
    fn retire(&self) {
        self.shared.write_routes().retire(&self.entry);
        self.entry.retiring.cancel();
    }
    async fn drain(&self) {
        self.shared.drain(&self.entry).await;
    }
}

impl Entry {
    fn release(&self) -> bool {
        let previous = self.owners.fetch_sub(1, Ordering::AcqRel);
        previous == 1
    }
}

/// Owns domain work and one share of its device/global admission.
#[derive(Debug)]
pub(crate) struct CallOwner {
    pub entry: Arc<Entry>,
    pub credential_id: Option<rsi_api_protocol::DeviceId>,
    pub quota: Arc<QuotaOwner>,
}
impl CallOwner {
    pub(crate) fn origin(&self) -> &CallOrigin {
        &self.quota.origin
    }
}
impl Drop for CallOwner {
    fn drop(&mut self) {
        if self.entry.release() {
            self.quota
                .shared
                .write_routes()
                .entries
                .remove(&self.entry.spec.id);
            self.entry.drained.notify_waiters();
        }
    }
}

/// May outlive domain work while an adapter finishes queued writes.
/// Dropping releases global and per-device concurrency atomically without locks.
#[derive(Debug)]
pub(crate) struct QuotaOwner {
    shared: Arc<Shared>,
    pub(crate) origin: CallOrigin,
    device_quota: Option<Arc<Quota>>,
    class: OperationClass,
}
impl Drop for QuotaOwner {
    fn drop(&mut self) {
        let lane = self.class.lane();
        if let Some(device) = &self.device_quota {
            device.release(lane);
        }
        self.shared.calls.release(lane);
    }
}
