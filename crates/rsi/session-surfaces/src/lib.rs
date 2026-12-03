//! Live, non-durable Session-scoped generative surfaces (`ui_mount` and `ui_unmount`).
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod api;
mod tools;

pub use api::{SessionSurfacesApi, SessionSurfacesApiFactory};
pub use tools::SessionSurfaceToolsFactory;

use async_trait::async_trait;
use rsi_agent_session_protocol::{EffectId, SessionId};
use rsi_api_protocol::{ByteBudget, ByteReservation};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_session_protocol::{SessionRetirementCleanup, SessionRetirementCleanupContract};
pub use rsi_session_surfaces_api::{
    HOST_SURFACE_BUDGET_BYTES, MAXIMUM_HOST_SURFACES, MAXIMUM_SURFACES_PER_SESSION,
    MountSurfaceReceipt, MountSurfaceRequest, PublishedSurface, SessionSurfacesSnapshot,
    SurfaceActionSpec, SurfaceDomainError, SurfacePayload, SurfaceSlot, UnmountSurfaceReceipt,
    UnmountSurfaceRequest,
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::sync::watch;

const MAXIMUM_REPLAY_ENTRIES_PER_SESSION: usize = 64;

/// Failure returned by `SessionSurfaces` operations.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SurfaceError {
    /// Invalid input or schema violation.
    #[error("{message}")]
    Invalid {
        /// Machine-readable code.
        code: &'static str,
        /// Human-readable diagnostic.
        message: String,
    },
    /// Host or per-Session surface capacity or `8 MiB` `ByteBudget` exhausted.
    #[error("session surface capacity exhausted: {0}")]
    Capacity(String),
    /// Expected revision did not match the currently published surface.
    #[error("stale surface revision: expected {expected}, actual {actual:?}")]
    StaleRevision {
        /// Caller-supplied revision fence.
        expected: u64,
        /// Current live surface revision, if still mounted.
        actual: Option<u64>,
    },
    /// Owner has been shut down.
    #[error("session surfaces owner is closed")]
    Closed,
}

impl SurfaceError {
    /// Converts into the closed wire/tool domain error object.
    #[must_use]
    pub fn to_domain_error(&self) -> SurfaceDomainError {
        match self {
            Self::Invalid { code, message } => SurfaceDomainError {
                code: (*code).into(),
                message: message.clone(),
            },
            Self::Capacity(msg) => SurfaceDomainError {
                code: "capacity_exceeded".into(),
                message: msg.clone(),
            },
            Self::StaleRevision { expected, actual } => SurfaceDomainError {
                code: "stale_surface_revision".into(),
                message: format!(
                    "expected surface revision {expected}, actual is {}",
                    actual.map_or_else(|| "absent".into(), |v| v.to_string())
                ),
            },
            Self::Closed => SurfaceDomainError {
                code: "closed".into(),
                message: self.to_string(),
            },
        }
    }
}

#[derive(Debug)]
struct StoredSurface {
    published: PublishedSurface,
    _reservation: ByteReservation,
}

#[derive(Debug)]
struct SessionSurfaceState {
    sequence: u64,
    surfaces: BTreeMap<String, StoredSurface>,
    replay: VecDeque<(EffectId, MountSurfaceReceipt)>,
    observers: Arc<AtomicUsize>,
    watch_tx: watch::Sender<Arc<SessionSurfacesSnapshot>>,
}

impl SessionSurfaceState {
    fn new(session_id: &SessionId) -> Self {
        let initial = Arc::new(SessionSurfacesSnapshot {
            session_id: session_id.as_str().to_owned(),
            sequence: 0,
            surfaces: Vec::new(),
        });
        let (watch_tx, _) = watch::channel(initial);
        Self {
            sequence: 0,
            surfaces: BTreeMap::new(),
            replay: VecDeque::new(),
            observers: Arc::new(AtomicUsize::new(0)),
            watch_tx,
        }
    }

    fn snapshot(&self, session_id: &SessionId) -> SessionSurfacesSnapshot {
        SessionSurfacesSnapshot {
            session_id: session_id.as_str().to_owned(),
            sequence: self.sequence,
            surfaces: self
                .surfaces
                .values()
                .map(|entry| entry.published.clone())
                .collect(),
        }
    }

    fn is_idle(&self) -> bool {
        self.surfaces.is_empty() && self.observers.load(Ordering::Acquire) == 0
    }
}

#[derive(Debug, Default)]
struct InnerState {
    closed: bool,
    total_surfaces: usize,
    sessions: BTreeMap<SessionId, SessionSurfaceState>,
}

/// Active observer lease tracking `attached_observers` for one `SessionId`.
#[derive(Debug)]
pub struct SurfaceObserverSubscription {
    owner: Arc<SessionSurfaces>,
    session_id: SessionId,
    observers: Arc<AtomicUsize>,
    rx: watch::Receiver<Arc<SessionSurfacesSnapshot>>,
}

impl SurfaceObserverSubscription {
    /// Borrows the underlying `watch::Receiver` for coalesced snapshot delivery.
    pub fn receiver_mut(&mut self) -> &mut watch::Receiver<Arc<SessionSurfacesSnapshot>> {
        &mut self.rx
    }
}

impl Drop for SurfaceObserverSubscription {
    fn drop(&mut self) {
        if self.observers.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.owner.prune_idle_session(&self.session_id);
        }
    }
}

/// Host-wide live `SessionSurfaces` owner sharing an `8 MiB` `ByteBudget`.
#[derive(Debug)]
pub struct SessionSurfaces {
    budget: ByteBudget,
    allow_sandbox_esm: bool,
    next_revision: AtomicU64,
    state: Mutex<InnerState>,
}

impl Default for SessionSurfaces {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionSurfaces {
    /// Constructs a `SessionSurfaces` owner with the standard `8 MiB` Host `ByteBudget`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_budget_and_policy(
            ByteBudget::new(HOST_SURFACE_BUDGET_BYTES).expect("valid 8 MiB budget"),
            true,
        )
    }

    /// Constructs a `SessionSurfaces` owner with custom `ByteBudget` and `sandbox_esm` gate.
    #[must_use]
    pub fn with_budget_and_policy(budget: ByteBudget, allow_sandbox_esm: bool) -> Self {
        Self {
            budget,
            allow_sandbox_esm,
            next_revision: AtomicU64::new(1),
            state: Mutex::new(InnerState::default()),
        }
    }

    /// Currently reserved bytes across all live Host surfaces.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.budget.used()
    }

    /// Total active surfaces across all Sessions on the Host.
    #[must_use]
    pub fn active_surface_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .total_surfaces
    }

    /// Publishes or replaces a surface in `session_id`, reserving `ByteBudget` before publication.
    pub fn mount(
        &self,
        session_id: &SessionId,
        effect_id: Option<&EffectId>,
        request: MountSurfaceRequest,
    ) -> Result<MountSurfaceReceipt, SurfaceError> {
        request.validate().map_err(|e| SurfaceError::Invalid {
            code: "invalid_surface",
            message: e.0,
        })?;
        if !self.allow_sandbox_esm && matches!(request.payload, SurfacePayload::SandboxEsm { .. }) {
            return Err(SurfaceError::Invalid {
                code: "unsupported_surface_kind",
                message: "sandbox_esm surfaces are disabled in this configuration".into(),
            });
        }

        // R22: Check idempotent `(SessionId, EffectId)` replay BEFORE reserving `ByteBudget`
        // so replaying an already-committed effect succeeds even under full 8 MiB budget pressure.
        if let Some(eff) = effect_id {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.closed {
                return Err(SurfaceError::Closed);
            }
            if let Some(existing_session) = guard.sessions.get(session_id)
                && let Some((_, cached)) = existing_session.replay.iter().find(|(id, _)| id == eff)
            {
                let mut replay_receipt = cached.clone();
                replay_receipt.attached_observers =
                    existing_session.observers.load(Ordering::Acquire);
                return Ok(replay_receipt);
            }
        }

        // S1: Measure and reserve exact ByteBudget BEFORE mutating state, retaining `ByteReservation`
        // directly without allocating a duplicate serialized `RetainedBytes` buffer!
        let max_bytes = request.max_envelope_bytes();
        let measured = rsi_api_protocol::measure_json(&request, max_bytes).map_err(|_| {
            SurfaceError::Invalid {
                code: "invalid_surface",
                message: "surface exceeds maximum envelope size".into(),
            }
        })?;
        let reservation = self.budget.reserve(measured).map_err(|_| {
            SurfaceError::Capacity("8 MiB Host session-surfaces ByteBudget exhausted".into())
        })?;

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return Err(SurfaceError::Closed);
        }

        if let Some(eff) = effect_id
            && let Some(existing_session) = guard.sessions.get(session_id)
            && let Some((_, cached)) = existing_session.replay.iter().find(|(id, _)| id == eff)
        {
            let mut replay_receipt = cached.clone();
            replay_receipt.attached_observers = existing_session.observers.load(Ordering::Acquire);
            return Ok(replay_receipt);
        }

        let is_replacement = guard
            .sessions
            .get(session_id)
            .is_some_and(|s| s.surfaces.contains_key(&request.surface_id));

        if !is_replacement {
            if guard.total_surfaces >= MAXIMUM_HOST_SURFACES {
                return Err(SurfaceError::Capacity(format!(
                    "Host limit of {MAXIMUM_HOST_SURFACES} active surfaces reached"
                )));
            }
            if guard
                .sessions
                .get(session_id)
                .is_some_and(|s| s.surfaces.len() >= MAXIMUM_SURFACES_PER_SESSION)
            {
                return Err(SurfaceError::Capacity(format!(
                    "Session limit of {MAXIMUM_SURFACES_PER_SESSION} active surfaces reached"
                )));
            }
        }

        // R18: Strictly monotonic Host-wide revision so unmount/re-mount or idle session pruning
        // never reuses an earlier revision (preventing ABA revision collisions).
        let next_revision = self
            .next_revision
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |r| r.checked_add(1))
            .map_err(|_| SurfaceError::Capacity("surface revision counter exhausted".into()))?;

        let InnerState {
            total_surfaces,
            sessions,
            ..
        } = &mut *guard;

        let session = sessions
            .entry(session_id.clone())
            .or_insert_with(|| SessionSurfaceState::new(session_id));

        let published = PublishedSurface {
            surface_id: request.surface_id.clone(),
            revision: next_revision,
            slot: request.slot,
            payload: request.payload,
        };
        let old = session.surfaces.insert(
            request.surface_id.clone(),
            StoredSurface {
                published,
                _reservation: reservation,
            },
        );
        if old.is_none() {
            *total_surfaces += 1;
        }
        // Explicitly drop old StoredSurface before computing snapshot so its ByteBudget is released immediately.
        drop(old);

        session.sequence = session.sequence.saturating_add(1);
        let attached_observers = session.observers.load(Ordering::Acquire);
        let receipt = MountSurfaceReceipt {
            surface_id: request.surface_id,
            revision: next_revision,
            published: true,
            attached_observers,
        };
        if let Some(eff) = effect_id {
            if session.replay.len() >= MAXIMUM_REPLAY_ENTRIES_PER_SESSION {
                session.replay.pop_front();
            }
            session.replay.push_back((eff.clone(), receipt.clone()));
        }
        // R17: `send_replace` retains the latest snapshot even when `receiver_count() == 0`.
        let snap = Arc::new(session.snapshot(session_id));
        let _ = session.watch_tx.send_replace(snap);
        Ok(receipt)
    }

    /// Unmounts an active surface from `session_id`, enforcing optional `expected_revision`.
    pub fn unmount(
        &self,
        session_id: &SessionId,
        request: &UnmountSurfaceRequest,
    ) -> Result<UnmountSurfaceReceipt, SurfaceError> {
        request.validate().map_err(|e| SurfaceError::Invalid {
            code: "invalid_surface",
            message: e.0,
        })?;
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return Err(SurfaceError::Closed);
        }
        let InnerState {
            total_surfaces,
            sessions,
            ..
        } = &mut *guard;

        let Some(session) = sessions.get_mut(session_id) else {
            if let Some(expected) = request.expected_revision {
                return Err(SurfaceError::StaleRevision {
                    expected,
                    actual: None,
                });
            }
            return Ok(UnmountSurfaceReceipt {
                surface_id: request.surface_id.clone(),
                unmounted: false,
                revision: None,
            });
        };

        let actual_rev = session
            .surfaces
            .get(&request.surface_id)
            .map(|s| s.published.revision);
        if let Some(expected) = request.expected_revision
            && actual_rev != Some(expected)
        {
            return Err(SurfaceError::StaleRevision {
                expected,
                actual: actual_rev,
            });
        }

        let Some(removed) = session.surfaces.remove(&request.surface_id) else {
            return Ok(UnmountSurfaceReceipt {
                surface_id: request.surface_id.clone(),
                unmounted: false,
                revision: None,
            });
        };
        let removed_rev = removed.published.revision;
        drop(removed);
        *total_surfaces = total_surfaces.saturating_sub(1);
        session.sequence = session.sequence.saturating_add(1);
        let snap = Arc::new(session.snapshot(session_id));
        let _ = session.watch_tx.send_replace(snap);
        if session.is_idle() {
            sessions.remove(session_id);
        }
        Ok(UnmountSurfaceReceipt {
            surface_id: request.surface_id.clone(),
            unmounted: true,
            revision: Some(removed_rev),
        })
    }

    /// Reads one specific live surface in `session_id` without cloning sibling surfaces.
    #[must_use]
    pub fn get_surface(
        &self,
        session_id: &SessionId,
        surface_id: &str,
    ) -> Option<PublishedSurface> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .sessions
            .get(session_id)
            .and_then(|s| s.surfaces.get(surface_id))
            .map(|entry| entry.published.clone())
    }

    /// Reads the current live snapshot for `session_id` (empty if none are mounted).
    #[must_use]
    pub fn get(&self, session_id: &SessionId) -> SessionSurfacesSnapshot {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sessions.get(session_id).map_or_else(
            || SessionSurfacesSnapshot {
                session_id: session_id.as_str().to_owned(),
                sequence: 0,
                surfaces: Vec::new(),
            },
            |s| s.snapshot(session_id),
        )
    }

    /// Attaches a live observer subscription for `session_id`.
    pub fn subscribe(
        self: &Arc<Self>,
        session_id: &SessionId,
    ) -> Result<SurfaceObserverSubscription, SurfaceError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return Err(SurfaceError::Closed);
        }
        let session = guard
            .sessions
            .entry(session_id.clone())
            .or_insert_with(|| SessionSurfaceState::new(session_id));
        session.observers.fetch_add(1, Ordering::AcqRel);
        let observers = Arc::clone(&session.observers);
        let rx = session.watch_tx.subscribe();
        Ok(SurfaceObserverSubscription {
            owner: Arc::clone(self),
            session_id: session_id.clone(),
            observers,
            rx,
        })
    }

    /// Drops all live surfaces for `session_id`, releasing their `ByteBudget` immediately.
    pub fn release_session(&self, session_id: &SessionId) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut session) = guard.sessions.remove(session_id) else {
            return;
        };
        let removed_count = session.surfaces.len();
        session.surfaces.clear();
        guard.total_surfaces = guard.total_surfaces.saturating_sub(removed_count);
        session.sequence = session.sequence.saturating_add(1);
        let _ = session
            .watch_tx
            .send_replace(Arc::new(session.snapshot(session_id)));
    }

    /// Closes the owner and releases all retained surface buffers.
    pub fn close(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.closed = true;
        guard.total_surfaces = 0;
        guard.sessions.clear();
    }

    fn prune_idle_session(&self, session_id: &SessionId) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard
            .sessions
            .get(session_id)
            .is_some_and(SessionSurfaceState::is_idle)
        {
            guard.sessions.remove(session_id);
        }
    }
}

impl SessionRetirementCleanup for SessionSurfaces {
    fn release_sessions(&self, sessions: &[SessionId]) {
        for id in sessions {
            self.release_session(id);
        }
    }
}

/// Nominal Local capability for [`SessionSurfaces`].
#[derive(Debug)]
pub struct SessionSurfacesContract;
impl LocalContract for SessionSurfacesContract {
    const KEY: &'static str = "rsi.session.surfaces";
    type Service = SessionSurfaces;
}

/// Service-scope factory owning [`SessionSurfaces`] and registering [`SessionRetirementCleanupContract`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionSurfacesFactory;

#[async_trait]
impl PluginFactory for SessionSurfacesFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "SessionSurfaces configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let owner = Arc::new(SessionSurfaces::new());
        let surfaces_supply = plan
            .context()
            .provide_local::<SessionSurfacesContract>(owner.clone())?;
        let cleanup_trait: Arc<dyn SessionRetirementCleanup> = owner.clone();
        let cleanup_supply = plan
            .context()
            .provide_local::<SessionRetirementCleanupContract>(cleanup_trait)?;
        plan.defer(
            "retire Session surfaces and release ByteBudget",
            Box::new(move || {
                Box::pin(async move {
                    owner.close();
                    drop((cleanup_supply, surfaces_supply));
                    Ok(())
                })
            }),
        )
    }
}
