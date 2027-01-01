//! Six-counter drain state machine (`DrainCounters`), step-view timeouts, and `PackageLease` pinning.

use async_trait::async_trait;
use rsi_extension::{Connection, RequestFailure};
use rsi_packages::PackageLease;
use serde_json::{Value, json};
use std::{
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Transport peer owned by one [`HostGeneration`], implemented by `rsi_extension::Connection`.
#[async_trait]
pub trait HostPeer: fmt::Debug + Send + Sync + 'static {
    /// Sends one outbound request over `rsi.extension.transport` v3.
    async fn request(
        &self,
        method: &str,
        payload: Value,
        cancellation: CancellationToken,
    ) -> Result<Value, RequestFailure>;

    /// Gracefully closes and settles the peer connection.
    async fn shutdown(&self) -> rsi_extension::Result<()>;
}

#[async_trait]
impl HostPeer for Connection {
    async fn request(
        &self,
        method: &str,
        payload: Value,
        cancellation: CancellationToken,
    ) -> Result<Value, RequestFailure> {
        Self::request(self, method, payload, cancellation).await
    }

    async fn shutdown(&self) -> rsi_extension::Result<()> {
        Self::shutdown(self).await
    }
}

/// Maximum pending asynchronous step-view release retries retained during drain.
pub const MAXIMUM_PENDING_VIEW_RELEASES: usize = 256;
/// Default model-step view retention ceiling before automatic expiry (`300s`).
pub const DEFAULT_CAPTURED_VIEW_TIMEOUT: Duration = Duration::from_mins(5);
/// Default drain grace ceiling for `pending_view_releases` once all other five counters hit zero (`5s`).
pub const DEFAULT_DRAIN_GRACE: Duration = Duration::from_secs(5);
/// Retry backoff schedule for idempotent `plugin_host.release_view` notifications.
pub const VIEW_RELEASE_RETRY_BACKOFFS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(200),
    Duration::from_secs(1),
];

/// Six exact activity counters governing plugin-host subprocess and `PackageLease` lifetime.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DrainCounters {
    /// Active enabled plugin bundles in this host generation.
    pub enabled_bundles: usize,
    /// In-flight finite RPC calls (`capture`, `prepare`, tool `start`, `turn_stopping`).
    pub active_calls: usize,
    /// Active reverse subscription streams and `/plugins-http` HTTP/WebSocket upgrades.
    pub active_streams_and_upgrades: usize,
    /// Retained per-step request catalogs (`CapturedStepView`).
    pub captured_step_views: usize,
    /// Unsettled mutations or pending `DeepSeek` field receipts awaiting HTTP 2xx / abandon.
    pub unresolved_operations: usize,
    /// View-release notifications awaiting peer acknowledgement (`<= 256`).
    pub pending_view_releases: usize,
}

impl DrainCounters {
    /// True when all six counters are zero.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.enabled_bundles == 0
            && self.active_calls == 0
            && self.active_streams_and_upgrades == 0
            && self.captured_step_views == 0
            && self.unresolved_operations == 0
            && self.pending_view_releases == 0
    }

    /// True when the five primary work counters are zero (only `pending_view_releases` may remain).
    #[must_use]
    pub const fn primary_five_zero(&self) -> bool {
        self.enabled_bundles == 0
            && self.active_calls == 0
            && self.active_streams_and_upgrades == 0
            && self.captured_step_views == 0
            && self.unresolved_operations == 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GenerationPhase {
    Idle,
    Active,
    Draining,
    Terminated,
}

#[derive(Debug)]
struct GenerationInner {
    phase: GenerationPhase,
    counters: DrainCounters,
    leases: Vec<Arc<PackageLease>>,
}

/// Errors produced by `HostGeneration` admission and drain fences.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DrainError {
    /// Generation has entered `Draining` (`desired_active == false`); new captures are fenced.
    #[error("plugin host generation is draining")]
    Draining,
    /// Pending view release queue (`256`) is full.
    #[error("plugin host pending view release capacity exhausted")]
    Capacity,
}

/// One active or draining plugin-host process generation pinning its [`HostPeer`] and `PackageLease`s.
pub struct HostGeneration {
    id: String,
    peer: Arc<dyn HostPeer>,
    inner: Mutex<GenerationInner>,
    changed: Notify,
    draining: CancellationToken,
    retired: CancellationToken,
    view_timeout: Duration,
    release_backoffs: [Duration; 3],
}

impl fmt::Debug for HostGeneration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snap = self.snapshot();
        f.debug_struct("HostGeneration")
            .field("id", &self.id)
            .field("desired_active", &snap.0)
            .field("draining", &snap.1)
            .field("counters", &snap.2)
            .finish_non_exhaustive()
    }
}

impl HostGeneration {
    /// Creates an active generation owning `enabled_bundles` and pinning `leases`.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        peer: Arc<dyn HostPeer>,
        enabled_bundles: usize,
        leases: Vec<Arc<PackageLease>>,
    ) -> Arc<Self> {
        Self::with_timings(
            id,
            peer,
            enabled_bundles,
            leases,
            DEFAULT_CAPTURED_VIEW_TIMEOUT,
            VIEW_RELEASE_RETRY_BACKOFFS,
        )
    }

    /// Creates an active generation with explicit step-view timeout and release backoff timings.
    #[must_use]
    pub fn with_timings(
        id: impl Into<String>,
        peer: Arc<dyn HostPeer>,
        enabled_bundles: usize,
        leases: Vec<Arc<PackageLease>>,
        view_timeout: Duration,
        release_backoffs: [Duration; 3],
    ) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            peer,
            inner: Mutex::new(GenerationInner {
                phase: if enabled_bundles > 0 {
                    GenerationPhase::Active
                } else {
                    GenerationPhase::Idle
                },
                counters: DrainCounters {
                    enabled_bundles,
                    ..DrainCounters::default()
                },
                leases,
            }),
            changed: Notify::new(),
            draining: CancellationToken::new(),
            retired: CancellationToken::new(),
            view_timeout,
            release_backoffs,
        })
    }

    /// Generation identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Underlying `rsi.extension.transport` v3 peer.
    #[must_use]
    pub fn peer(&self) -> &Arc<dyn HostPeer> {
        &self.peer
    }

    /// Withdraws approvals and long-lived subscriptions before waiting for their counters.
    #[must_use]
    pub fn draining_token(&self) -> CancellationToken {
        self.draining.clone()
    }

    /// Cancellation token fired only after the generation finishes draining or force-terminates.
    #[must_use]
    pub fn retired_token(&self) -> CancellationToken {
        self.retired.clone()
    }

    /// Returns `(desired_active, draining, counters, pinned_lease_count)`.
    #[must_use]
    pub fn snapshot(&self) -> (bool, bool, DrainCounters, usize) {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            guard.phase == GenerationPhase::Active,
            guard.phase == GenerationPhase::Draining,
            guard.counters,
            guard.leases.len(),
        )
    }

    /// Whether the generation currently accepts new captures and requests.
    #[must_use]
    pub fn is_desired_active(&self) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.phase == GenerationPhase::Active
    }

    /// Enters `Draining`: atomically transitions out of `Active`, zeroes `enabled_bundles`, and fences new captures.
    pub fn begin_drain(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(
            guard.phase,
            GenerationPhase::Draining | GenerationPhase::Terminated
        ) {
            return;
        }
        guard.phase = GenerationPhase::Draining;
        guard.counters.enabled_bundles = 0;
        drop(guard);
        self.draining.cancel();
        self.changed.notify_waiters();
    }

    /// Admits a new `CapturedStepView` before entering `Draining`, bounded by `view_timeout` and `turn_cancel`.
    pub fn capture_step_view(
        self: &Arc<Self>,
        view_id: impl Into<String>,
        turn_cancel: CancellationToken,
    ) -> Result<CapturedStepView, DrainError> {
        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.phase != GenerationPhase::Active {
                return Err(DrainError::Draining);
            }
            if guard
                .counters
                .captured_step_views
                .saturating_add(guard.counters.pending_view_releases)
                >= MAXIMUM_PENDING_VIEW_RELEASES
            {
                return Err(DrainError::Capacity);
            }
            guard.counters.captured_step_views += 1;
        }
        let view_id = view_id.into();
        let state = Arc::new(CapturedViewInner {
            generation: Arc::clone(self),
            view_id,
            released: std::sync::atomic::AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&state);
        let timeout = self.view_timeout;
        let retired = self.retired.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = retired.cancelled() => {}
                () = turn_cancel.cancelled() => {
                    if let Some(view) = weak.upgrade() {
                        view.release_now();
                    }
                }
                () = tokio::time::sleep(timeout) => {
                    if let Some(view) = weak.upgrade() {
                        view.release_now();
                    }
                }
            }
        });
        Ok(CapturedStepView { inner: state })
    }

    /// Acquires an `active_calls` guard; permitted for already-captured views even while `draining`, until `terminated`.
    pub fn enter_call_for_captured_view(self: &Arc<Self>) -> Result<CounterGuard, DrainError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.phase == GenerationPhase::Terminated {
            return Err(DrainError::Draining);
        }
        guard.counters.active_calls += 1;
        Ok(CounterGuard {
            generation: Arc::clone(self),
            kind: CounterKind::ActiveCall,
        })
    }

    /// Acquires an `active_calls` guard for fresh (non-captured) host entrypoints; rejected once `Draining`.
    pub fn enter_fresh_call(self: &Arc<Self>) -> Result<CounterGuard, DrainError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.phase != GenerationPhase::Active {
            return Err(DrainError::Draining);
        }
        guard.counters.active_calls += 1;
        Ok(CounterGuard {
            generation: Arc::clone(self),
            kind: CounterKind::ActiveCall,
        })
    }

    /// Acquires an `active_streams_and_upgrades` guard; rejected once `Draining`.
    pub fn enter_stream_or_upgrade(self: &Arc<Self>) -> Result<CounterGuard, DrainError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.phase != GenerationPhase::Active {
            return Err(DrainError::Draining);
        }
        guard.counters.active_streams_and_upgrades += 1;
        Ok(CounterGuard {
            generation: Arc::clone(self),
            kind: CounterKind::StreamOrUpgrade,
        })
    }

    /// Acquires an `unresolved_operations` guard (for mutations or pending `DeepSeek` field receipts).
    pub fn enter_unresolved_operation(self: &Arc<Self>) -> Result<CounterGuard, DrainError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.phase == GenerationPhase::Terminated {
            return Err(DrainError::Draining);
        }
        guard.counters.unresolved_operations += 1;
        Ok(CounterGuard {
            generation: Arc::clone(self),
            kind: CounterKind::UnresolvedOperation,
        })
    }

    /// Drains the generation until all 6 counters reach zero (or `pending_view_releases` exceeds `grace`),
    /// then closes `ExtensionConnection` and drops all pinned `Arc<PackageLease>`s.
    pub async fn drain_and_retire(self: &Arc<Self>, grace: Duration) -> bool {
        self.begin_drain();
        let mut grace_deadline: Option<tokio::time::Instant> = None;
        let forced = loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            let _ = notified.as_mut().enable();
            let counters = {
                let guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.counters
            };
            if counters.is_zero() {
                break false;
            }
            if counters.primary_five_zero() {
                let deadline =
                    *grace_deadline.get_or_insert_with(|| tokio::time::Instant::now() + grace);
                tokio::select! {
                    biased;
                    () = &mut notified => {}
                    () = tokio::time::sleep_until(deadline) => {
                        break true;
                    }
                }
            } else {
                grace_deadline = None;
                notified.await;
            }
        };
        self.retired.cancel();
        let leases = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.phase = GenerationPhase::Terminated;
            guard.counters.pending_view_releases = 0;
            std::mem::take(&mut guard.leases)
        };
        let _ = self.peer.shutdown().await;
        drop(leases);
        self.changed.notify_waiters();
        !forced
    }

    fn decrement(&self, kind: CounterKind) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match kind {
            CounterKind::ActiveCall => {
                guard.counters.active_calls = guard.counters.active_calls.saturating_sub(1);
            }
            CounterKind::StreamOrUpgrade => {
                guard.counters.active_streams_and_upgrades =
                    guard.counters.active_streams_and_upgrades.saturating_sub(1);
            }
            CounterKind::UnresolvedOperation => {
                guard.counters.unresolved_operations =
                    guard.counters.unresolved_operations.saturating_sub(1);
            }
        }
        drop(guard);
        self.changed.notify_waiters();
    }
}

#[derive(Clone, Copy, Debug)]
enum CounterKind {
    ActiveCall,
    StreamOrUpgrade,
    UnresolvedOperation,
}

/// RAII guard for one active call, stream/upgrade, or unresolved operation on [`HostGeneration`].
#[derive(Debug)]
pub struct CounterGuard {
    generation: Arc<HostGeneration>,
    kind: CounterKind,
}

impl Drop for CounterGuard {
    fn drop(&mut self) {
        self.generation.decrement(self.kind);
    }
}

#[derive(Debug)]
struct CapturedViewInner {
    generation: Arc<HostGeneration>,
    view_id: String,
    released: std::sync::atomic::AtomicBool,
}

impl CapturedViewInner {
    fn release_now(&self) {
        if self
            .released
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let should_schedule = {
            let mut guard = self
                .generation
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.counters.captured_step_views =
                guard.counters.captured_step_views.saturating_sub(1);
            if guard.phase == GenerationPhase::Terminated
                || guard.counters.pending_view_releases >= MAXIMUM_PENDING_VIEW_RELEASES
            {
                false
            } else {
                guard.counters.pending_view_releases += 1;
                true
            }
        };
        self.generation.changed.notify_waiters();
        if !should_schedule {
            return;
        }
        let generation = Arc::clone(&self.generation);
        let view_id = self.view_id.clone();
        let backoffs = generation.release_backoffs;
        tokio::spawn(async move {
            let payload = json!({ "view_id": view_id });
            for (attempt, delay) in std::iter::once(Duration::ZERO).chain(backoffs).enumerate() {
                if attempt > 0 {
                    tokio::select! {
                        biased;
                        () = generation.retired.cancelled() => break,
                        () = tokio::time::sleep(delay) => {}
                    }
                }
                if generation.retired.is_cancelled() {
                    break;
                }
                let stop = generation.retired.child_token();
                let res = tokio::time::timeout(
                    Duration::from_millis(500),
                    generation
                        .peer
                        .request("plugin_host.release_view", payload.clone(), stop),
                )
                .await;
                if matches!(res, Ok(Ok(_))) {
                    break;
                }
            }
            {
                let mut guard = generation
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.counters.pending_view_releases =
                    guard.counters.pending_view_releases.saturating_sub(1);
            }
            generation.changed.notify_waiters();
        });
    }
}

impl Drop for CapturedViewInner {
    fn drop(&mut self) {
        // Shared inner allocation owns last-owner release, eliminating concurrent clone-drop races.
        self.release_now();
    }
}

/// Retained step-view handle pinning [`HostGeneration`] (and its `PackageLease`s) until released or timed out.
#[derive(Clone, Debug)]
pub struct CapturedStepView {
    inner: Arc<CapturedViewInner>,
}

impl CapturedStepView {
    /// Step view identifier.
    #[must_use]
    pub fn view_id(&self) -> &str {
        &self.inner.view_id
    }

    /// Borrows the owning [`HostGeneration`].
    #[must_use]
    pub fn generation(&self) -> &Arc<HostGeneration> {
        &self.inner.generation
    }

    /// Invokes a tool on this captured view, succeeding even while the generation is `Draining` and after package GC.
    pub async fn invoke_tool(
        &self,
        registration: &str,
        arguments: serde_json::Value,
        stop: CancellationToken,
    ) -> Result<serde_json::Value, RequestFailure> {
        if self
            .inner
            .released
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(RequestFailure::NotDispatched(rsi_extension::Error::Remote(
                "captured step view already expired or released".into(),
            )));
        }
        let _call = self
            .inner
            .generation
            .enter_call_for_captured_view()
            .map_err(|e| {
                RequestFailure::NotDispatched(rsi_extension::Error::Remote(e.to_string()))
            })?;
        self.inner
            .generation
            .peer
            .request(
                "plugin_host.invoke_tool",
                Value::Object(serde_json::Map::from_iter([
                    ("view_id".into(), self.inner.view_id.as_str().into()),
                    ("registration".into(), registration.into()),
                    ("arguments".into(), arguments),
                ])),
                stop,
            )
            .await
    }

    /// Explicitly releases this captured view early.
    pub fn release(&self) {
        self.inner.release_now();
    }
}
