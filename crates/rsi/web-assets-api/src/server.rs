use crate::{
    Commit, CommitModules, ModuleGraphOffer, Observe, ObserveModules, Offer, malformed, operations,
};
use async_trait::async_trait;
use futures_util::Stream;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistration,
    ApiResponseCapacity, CallOrigin, ProtocolDescriptor, Result, RetainedBytes,
};
use rsi_meta::Execution;
use rsi_web_assets::{AssetError, BundleLease, ModuleGraphLease, WebAssetControl, WebModuleGraph};
use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll},
};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

type Key = (String, String);

#[derive(Debug, Default)]
struct BundleLeases {
    displayed: Option<BundleLease>,
    pending: Option<BundleLease>,
}

#[derive(Debug)]
struct BundleObserver {
    leases: Mutex<BundleLeases>,
    settled: Notify,
    stop: CancellationToken,
}

#[derive(Debug, Default)]
struct ModuleLeases {
    displayed: Option<ModuleGraphLease>,
    displayed_core_sha256: Option<String>,
    pending: Option<ModuleGraphLease>,
}

#[derive(Debug)]
struct ModuleObserver {
    leases: Mutex<ModuleLeases>,
    settled: Notify,
    stop: CancellationToken,
}

#[derive(Debug)]
struct ModuleGraphOwner {
    graph: Arc<WebModuleGraph>,
    desktop_bridge: ProtocolDescriptor,
    observers: Mutex<BTreeMap<Key, Weak<ModuleObserver>>>,
    slots: Arc<Semaphore>,
}

#[derive(Debug)]
struct State {
    assets: Arc<WebAssetControl>,
    modules: Option<ModuleGraphOwner>,
    execution: Execution,
    observers: Mutex<BTreeMap<Key, Weak<BundleObserver>>>,
    slots: Arc<Semaphore>,
    tasks: TaskTracker,
    stop: CancellationToken,
}

/// Registration and producer owner; retirement joins every complete lease holder.
#[derive(Debug)]
pub struct WebAssetsApi {
    registrations: Vec<ApiRegistration>,
    state: Arc<State>,
}

impl WebAssetsApi {
    /// Registers the four asset and module-graph operations against explicit asset owners.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        execution: Execution,
        assets: Arc<WebAssetControl>,
        modules: Option<(Arc<WebModuleGraph>, ProtocolDescriptor)>,
    ) -> Result<Self> {
        let state = Arc::new(State {
            assets,
            modules: modules.map(|(graph, desktop_bridge)| ModuleGraphOwner {
                graph,
                desktop_bridge,
                observers: Mutex::default(),
                slots: Arc::new(Semaphore::new(16)),
            }),
            execution,
            observers: Mutex::default(),
            slots: Arc::new(Semaphore::new(16)),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
        });
        let mut registrations = Vec::new();
        for spec in operations() {
            let kind = match spec.id.name() {
                "observe" => HandlerKind::ObserveBundle,
                "commit" => HandlerKind::CommitBundle,
                "observe-modules" => HandlerKind::ObserveModules,
                "commit-modules" => HandlerKind::CommitModules,
                _ => unreachable!("closed WebAssetsApi operation set"),
            };
            registrations.push(registrar.register(
                spec,
                Arc::new(Handler {
                    state: state.clone(),
                    kind,
                }),
            )?);
        }
        Ok(Self {
            registrations,
            state,
        })
    }

    /// Fences admission, cancels observations and joins producers before returning.
    pub async fn close(mut self) {
        self.state.stop.cancel();
        for registration in std::mem::take(&mut self.registrations) {
            registration.close().await;
        }
        self.state.tasks.close();
        self.state.tasks.wait().await;
    }
}

impl Drop for WebAssetsApi {
    fn drop(&mut self) {
        self.state.stop.cancel();
    }
}

#[derive(Clone, Copy, Debug)]
enum HandlerKind {
    ObserveBundle,
    CommitBundle,
    ObserveModules,
    CommitModules,
}

#[derive(Debug)]
struct Handler {
    state: Arc<State>,
    kind: HandlerKind,
}

#[async_trait]
impl ApiHandler for Handler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        match self.kind {
            HandlerKind::CommitBundle => {
                let capacity = output.into_finite()?;
                let request: Commit =
                    serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                request.validate()?;
                self.state.commit_bundle(&context, &request)?;
                Ok(ApiOutput::Reply(ApiMessage {
                    json: capacity.encode(&true)?,
                    binary: None,
                }))
            }
            HandlerKind::ObserveBundle => {
                let request: Observe =
                    serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                request.validate()?;
                self.state.observe_bundle(context, &request, output)
            }
            HandlerKind::CommitModules => {
                let capacity = output.into_finite()?;
                let request: CommitModules =
                    serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                request.validate()?;
                self.state.commit_modules(&context, &request)?;
                Ok(ApiOutput::Reply(ApiMessage {
                    json: capacity.encode(&true)?,
                    binary: None,
                }))
            }
            HandlerKind::ObserveModules => {
                let request: ObserveModules =
                    serde_json::from_slice(input.as_bytes()).map_err(|_| malformed())?;
                request.validate()?;
                self.state.observe_modules(context, &request, output)
            }
        }
    }
}

fn key(context: &ApiContext, application: &str) -> Key {
    let caller = if let Some(cred) = &context.credential_id {
        cred.as_str().to_owned()
    } else {
        match &context.origin {
            CallOrigin::Local => "local".into(),
            CallOrigin::Device(device) => device.id.as_str().into(),
        }
    };
    (caller, application.into())
}

impl State {
    fn commit_bundle(&self, context: &ApiContext, request: &Commit) -> Result<()> {
        let observer = self
            .observers
            .lock()
            .expect("Web observers poisoned")
            .get(&key(context, &request.application))
            .and_then(Weak::upgrade)
            .ok_or(ApiError::Unavailable)?;
        let mut leases = observer.leases.lock().expect("Web leases poisoned");
        if observer.stop.is_cancelled() || self.stop.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        if leases
            .pending
            .as_ref()
            .is_none_or(|lease| lease.revision() != request.revision)
        {
            return Err(ApiError::Unavailable);
        }
        let pending = leases.pending.take();
        if request.accept {
            leases.displayed = pending;
        }
        observer.settled.notify_one();
        Ok(())
    }

    fn observe_bundle(
        self: &Arc<Self>,
        context: ApiContext,
        request: &Observe,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        if !matches!(output, ApiResponseCapacity::Subscription { .. }) {
            return Err(ApiError::Unavailable);
        }
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let observer = Arc::new(BundleObserver {
            leases: Mutex::default(),
            settled: Notify::new(),
            stop: self.stop.child_token(),
        });
        let observer_key = key(&context, &request.application);
        {
            let mut observers = self.observers.lock().expect("Web observers poisoned");
            if self.stop.is_cancelled() {
                return Err(ApiError::ShuttingDown);
            }
            if observers
                .get(&observer_key)
                .and_then(Weak::upgrade)
                .is_some()
            {
                return Err(ApiError::Capacity);
            }
            observers.insert(observer_key.clone(), Arc::downgrade(&observer));
        }
        let (sender, receiver) = mpsc::channel(1);
        let stream = Forwarded {
            receiver,
            stop: observer.stop.clone(),
        };
        let state = self.clone();
        let token = self.tasks.token();
        self.execution.spawn(async move {
            let (_slot, _token) = (slot, token);
            let revoked = match context.origin {
                CallOrigin::Local => CancellationToken::new(),
                CallOrigin::Device(device) => device.revoked,
            };
            let result = tokio::select! { biased;
                () = observer.stop.cancelled() => Err(ApiError::ShuttingDown),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                result = state.produce_bundle(&observer, &sender, output) => result,
            };
            observer.stop.cancel();
            *observer.leases.lock().expect("Web leases poisoned") = BundleLeases::default();
            state
                .observers
                .lock()
                .expect("Web observers poisoned")
                .remove(&observer_key);
            if let Err(error) = result {
                let _ = sender.try_send(Err(error));
            }
        });
        Ok(ApiOutput::Stream(Box::pin(stream)))
    }

    async fn produce_bundle(
        &self,
        observer: &BundleObserver,
        sender: &mpsc::Sender<Result<ApiMessage>>,
        output: ApiResponseCapacity,
    ) -> Result<()> {
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Unavailable);
        };
        let mut changed = self.assets.changes();
        let mut previous = String::new();
        loop {
            if observer
                .leases
                .lock()
                .expect("Web leases poisoned")
                .pending
                .is_some()
            {
                observer.settled.notified().await;
                continue;
            }
            let revision = changed.borrow_and_update().clone();
            if revision == previous {
                changed.changed().await.map_err(|_| ApiError::Unavailable)?;
                continue;
            }
            let permit = sender.reserve().await.map_err(|_| ApiError::Unavailable)?;
            let capacity = budget.reserve(maximum)?;
            let lease = match self.assets.acquire(&revision) {
                Ok(lease) => lease,
                Err(AssetError::Conflict) => continue,
                Err(_) => return Err(ApiError::Unavailable),
            };
            let offer = Offer {
                revision: revision.clone(),
                catalog: lease.catalog().cloned(),
            };
            let json = capacity.encode(&offer)?;
            observer.leases.lock().expect("Web leases poisoned").pending = Some(lease);
            previous = revision;
            permit.send(Ok(ApiMessage { json, binary: None }));
        }
    }

    fn commit_modules(&self, context: &ApiContext, request: &CommitModules) -> Result<()> {
        let owner = self.modules.as_ref().ok_or(ApiError::Unavailable)?;
        let observer = owner
            .observers
            .lock()
            .expect("Module observers poisoned")
            .get(&key(context, &request.application))
            .and_then(Weak::upgrade)
            .ok_or(ApiError::Unavailable)?;
        let mut leases = observer.leases.lock().expect("Module leases poisoned");
        if observer.stop.is_cancelled() || self.stop.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        if leases
            .pending
            .as_ref()
            .is_none_or(|lease| lease.revision() != request.revision)
        {
            return Err(ApiError::Unavailable);
        }
        let pending = leases.pending.take();
        if request.accept {
            leases.displayed_core_sha256 = pending.as_ref().map(|l| l.core_sha256().to_owned());
            leases.displayed = pending;
        }
        observer.settled.notify_one();
        Ok(())
    }

    fn observe_modules(
        self: &Arc<Self>,
        context: ApiContext,
        request: &ObserveModules,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        if !matches!(output, ApiResponseCapacity::Subscription { .. }) {
            return Err(ApiError::Unavailable);
        }
        let owner = self.modules.as_ref().ok_or(ApiError::Unavailable)?;
        let slot = owner
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;

        let mut initial_leases = ModuleLeases {
            displayed: None,
            displayed_core_sha256: request.displayed_core_sha256.clone(),
            pending: None,
        };
        let mut stale_initial_revision = false;
        if let Some(disp_rev) = &request.displayed_revision {
            match owner.graph.acquire_retained_lease(disp_rev) {
                Ok(lease) => {
                    if initial_leases.displayed_core_sha256.is_none() {
                        initial_leases.displayed_core_sha256 = Some(lease.core_sha256().to_owned());
                    }
                    initial_leases.displayed = Some(lease);
                }
                Err(AssetError::Conflict) => {
                    stale_initial_revision = true;
                }
                Err(_) => return Err(ApiError::Unavailable),
            }
        }

        let observer = Arc::new(ModuleObserver {
            leases: Mutex::new(initial_leases),
            settled: Notify::new(),
            stop: self.stop.child_token(),
        });
        let observer_key = key(&context, &request.application);
        {
            let mut observers = owner.observers.lock().expect("Module observers poisoned");
            if self.stop.is_cancelled() {
                return Err(ApiError::ShuttingDown);
            }
            if observers
                .get(&observer_key)
                .and_then(Weak::upgrade)
                .is_some()
            {
                return Err(ApiError::Capacity);
            }
            observers.insert(observer_key.clone(), Arc::downgrade(&observer));
        }

        let (sender, receiver) = mpsc::channel(1);
        let stream = Forwarded {
            receiver,
            stop: observer.stop.clone(),
        };
        let state = self.clone();
        let token = self.tasks.token();
        self.execution.spawn(async move {
            let (_slot, _token) = (slot, token);
            let revoked = match context.origin {
                CallOrigin::Local => CancellationToken::new(),
                CallOrigin::Device(device) => device.revoked,
            };
            let result = tokio::select! { biased;
                () = observer.stop.cancelled() => Err(ApiError::ShuttingDown),
                () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                () = revoked.cancelled() => Err(ApiError::Unauthorized),
                result = state.produce_modules(&observer, stale_initial_revision, &sender, output) => result,
            };
            observer.stop.cancel();
            *observer.leases.lock().expect("Module leases poisoned") = ModuleLeases::default();
            if let Some(owner) = &state.modules {
                owner
                    .observers
                    .lock()
                    .expect("Module observers poisoned")
                    .remove(&observer_key);
            }
            if let Err(error) = result {
                let _ = sender.try_send(Err(error));
            }
        });
        Ok(ApiOutput::Stream(Box::pin(stream)))
    }

    async fn produce_modules(
        &self,
        observer: &ModuleObserver,
        mut force_reload_once: bool,
        sender: &mpsc::Sender<Result<ApiMessage>>,
        output: ApiResponseCapacity,
    ) -> Result<()> {
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Unavailable);
        };
        let owner = self.modules.as_ref().ok_or(ApiError::Unavailable)?;
        let mut changed = owner.graph.changes();
        let mut previous = {
            let leases = observer.leases.lock().expect("Module leases poisoned");
            if !force_reload_once
                && let Some(disp) = &leases.displayed
                && let Some(current) = owner.graph.current()
                && current.revision() == disp.revision()
                && leases
                    .displayed_core_sha256
                    .as_deref()
                    .is_none_or(|c| c == current.core_sha256())
            {
                disp.revision().to_owned()
            } else {
                String::new()
            }
        };

        loop {
            if observer
                .leases
                .lock()
                .expect("Module leases poisoned")
                .pending
                .is_some()
            {
                observer.settled.notified().await;
                continue;
            }
            let _ = changed.borrow_and_update();
            let current_rev = owner
                .graph
                .current()
                .map(|c| c.revision().to_owned())
                .ok_or(ApiError::Unavailable)?;
            if !force_reload_once && current_rev == previous {
                changed.changed().await.map_err(|_| ApiError::Unavailable)?;
                continue;
            }
            let permit = sender.reserve().await.map_err(|_| ApiError::Unavailable)?;
            let capacity = budget.reserve(maximum)?;
            let (gen_arc, lease) = match owner.graph.acquire_current_lease() {
                Ok(pair) => pair,
                Err(_) => return Err(ApiError::Unavailable),
            };
            let displayed_core = observer
                .leases
                .lock()
                .expect("Module leases poisoned")
                .displayed_core_sha256
                .clone();
            let reload_required = force_reload_once
                || displayed_core
                    .as_deref()
                    .is_some_and(|core| core != gen_arc.core_sha256());
            let manifest = gen_arc.boot_manifest(&owner.desktop_bridge);
            let offer = ModuleGraphOffer {
                revision: gen_arc.revision().to_owned(),
                core_sha256: gen_arc.core_sha256().to_owned(),
                reload_required,
                manifest,
            };
            offer.validate()?;
            let json = capacity.encode(&offer)?;
            {
                let mut leases = observer.leases.lock().expect("Module leases poisoned");
                if leases.displayed_core_sha256.is_none() {
                    leases.displayed_core_sha256 = Some(gen_arc.core_sha256().to_owned());
                }
                leases.pending = Some(lease);
            }
            force_reload_once = false;
            previous = gen_arc.revision().to_owned();
            permit.send(Ok(ApiMessage { json, binary: None }));
        }
    }
}

struct Forwarded {
    receiver: mpsc::Receiver<Result<ApiMessage>>,
    stop: CancellationToken,
}
impl Stream for Forwarded {
    type Item = Result<ApiMessage>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.receiver.poll_recv(cx)
    }
}
impl Drop for Forwarded {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
