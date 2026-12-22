use super::{LocalSessionHandle, LocalSessionService};
use futures_util::FutureExt as _;
use rsi_agent_session_protocol::{CommandRevision, SessionId};
use rsi_meta::{Deadline, Execution};
use rsi_session_protocol::{CreateSession, DraftClaim, Result, SessionError};
use std::collections::BTreeMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const CAPACITY: usize = 1024;
const DEVICE_CAPACITY: usize = 64;
const IDLE: Duration = Duration::from_hours(1);
const SWEEP: Duration = Duration::from_mins(1);
type Created = Result<Arc<LocalSessionHandle>>;

pub(super) struct Drafts {
    membership: watch::Sender<()>,
    changes: tokio::sync::broadcast::Sender<SharedBlankChange>,
    entries: Mutex<BTreeMap<SessionId, Arc<Entry>>>,
    execution: Execution,
    stopped: CancellationToken,
    tasks: TaskTracker,
}

#[derive(Clone)]
pub(super) struct SharedBlankChange {
    pub id: SessionId,
    pub location: rsi_workspace_protocol::ExecutionLocation,
    pub scope: Option<rsi_agent_session_protocol::SessionProtectionScope>,
}

impl fmt::Debug for Drafts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Drafts").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DraftCreator {
    Local,
    Device(rsi_api_protocol::DeviceId),
    Ingress { host_id: String, ingress_id: String },
}

struct Entry {
    request: DraftRequest<SessionId>,
    owner: DraftCreator,
    state: Mutex<LeaseState>,
    result: watch::Sender<Option<Created>>,
}

#[derive(Clone, Eq, PartialEq)]
pub(super) enum DraftRequest<T = Box<rsi_agent_session_protocol::SessionHeader>> {
    Private(CreateSession),
    Shared(rsi_session_protocol::BlankSession),
    Fork(SessionId, rsi_session_protocol::ForkDraft),
    Restore(T),
}

impl DraftRequest {
    fn key(&self) -> DraftRequest<SessionId> {
        match self {
            Self::Private(input) => DraftRequest::Private(input.clone()),
            Self::Shared(input) => DraftRequest::Shared(input.clone()),
            Self::Fork(id, fork) => DraftRequest::Fork(id.clone(), fork.clone()),
            Self::Restore(header) => DraftRequest::Restore(header.session_id().clone()),
        }
    }
}
impl DraftRequest<SessionId> {
    fn id(&self) -> &SessionId {
        match self {
            Self::Private(request) => &request.session_id,
            Self::Shared(request) => &request.session_id,
            Self::Fork(id, _) | Self::Restore(id) => id,
        }
    }
    fn shared(&self) -> bool {
        matches!(self, Self::Shared(_) | Self::Restore(_))
    }
}

struct LeaseState {
    deadline: Deadline,
    active: usize,
    owners: usize,
    retired: bool,
}

impl Entry {
    // Called under the directory lock. A getter can be between cloning the
    // entry, subscribing to its result, and binding its own handle.
    fn is_unused_shared_blank(self: &Arc<Self>) -> bool {
        if !self.request.shared()
            || Arc::strong_count(self) != 1
            || self.result.receiver_count() != 0
        {
            return false;
        }
        let result = self.result.borrow();
        let Some(Ok(handle)) = result.as_ref() else {
            return false;
        };
        if Arc::strong_count(handle) != 1 || Arc::strong_count(&handle.state) != 1 {
            return false;
        }
        rsi_counters::observe!(Locking);
        let Ok(state) = handle.state.try_lock() else {
            return false;
        };
        let super::HandleState::Fresh(draft) = &*state else {
            return false;
        };
        if !matches!(draft.revision(), CommandRevision::Draft { revision: 0 }) {
            return false;
        }
        rsi_counters::observe!(Locking);
        let lease = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        lease.owners == 0
            && !handle
                .references
                .as_ref()
                .is_some_and(|refs| refs.has_pending(handle.session_id()))
    }

    fn is_catalog_draft(&self) -> bool {
        !self.request.shared()
            && matches!(self.owner, DraftCreator::Device(_))
            && matches!(&*self.result.borrow(), Some(Ok(handle)) if !handle.private_owner && !handle.published.load(std::sync::atomic::Ordering::Acquire))
    }

    fn expired(&self) -> bool {
        rsi_counters::observe!(Locking);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.active == 0 && state.owners == 0 && state.deadline.has_elapsed() {
            state.retired = true;
        }
        state.retired
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        if let Some(Ok(handle)) = &*self.result.borrow() {
            // Active operations own an Arc<Entry>. The final Entry drop therefore
            // cannot overlap an operation holding the fresh-publication mutex.
            handle.expire_draft();
        }
    }
}

impl Drop for Drafts {
    fn drop(&mut self) {
        self.stopped.cancel();
    }
}

impl Drafts {
    pub(super) fn new(execution: Execution) -> Arc<Self> {
        let drafts = Arc::new(Self {
            membership: watch::channel(()).0,
            changes: tokio::sync::broadcast::Sender::new(DEVICE_CAPACITY),
            entries: Mutex::new(BTreeMap::new()),
            execution: execution.clone(),
            stopped: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });
        let weak = Arc::downgrade(&drafts);
        let stopped = drafts.stopped.clone();
        let clock = execution;
        drafts
            .execution
            .spawn_detached(drafts.tasks.track_future(async move {
                loop {
                    tokio::select! {
                        biased;
                        () = stopped.cancelled() => break,
                        () = clock.sleep(SWEEP) => {
                            let Some(drafts) = weak.upgrade() else { break };
                            drafts.prune();
                        }
                    }
                }
            }));
        drafts
    }

    pub(super) fn watch_membership(&self) -> watch::Receiver<()> {
        self.membership.subscribe()
    }

    pub(super) fn watch_shared(&self) -> tokio::sync::broadcast::Receiver<SharedBlankChange> {
        self.changes.subscribe()
    }

    pub(super) fn accepting(&self) -> Result<()> {
        if self.stopped.is_cancelled() {
            Err(SessionError::ShuttingDown)
        } else {
            Ok(())
        }
    }

    pub(super) async fn stop(&self) {
        self.stopped.cancel();
        let entries = std::mem::take(
            &mut *rsi_counters::observe!(Locking, self.entries.lock())
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for entry in entries.values() {
            rsi_counters::observe!(Locking, entry.state.lock())
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retired = true;
        }
        drop(entries);
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub(super) fn release(&self, session: &SessionId) -> rsi_session_protocol::DraftRelease {
        use rsi_session_protocol::DraftRelease;
        rsi_counters::observe!(Locking);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let Some(entry) = entries.get(session) else {
                return DraftRelease::NotDraft;
            };
            rsi_counters::observe!(Locking);
            let state = &mut *entry
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.active != 0 {
                return DraftRelease::Busy;
            }
            let result = entry.result.borrow();
            let Some(Ok(handle)) = result.as_ref() else {
                return DraftRelease::Busy;
            };
            if handle.published.load(std::sync::atomic::Ordering::Acquire) {
                return DraftRelease::NotDraft;
            }
            state.retired = true;
            handle.expire_draft();
        }
        if entries
            .remove(session)
            .is_some_and(|entry| entry.is_catalog_draft())
        {
            self.membership.send_replace(());
        }
        DraftRelease::Released
    }

    fn prune(&self) {
        let removed = {
            rsi_counters::observe!(Locking);
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entries
                .extract_if(.., |_, entry| entry.expired())
                .map(|(_, entry)| entry)
                .collect::<Vec<_>>()
        };
        if removed.iter().any(|entry| entry.is_catalog_draft()) {
            self.membership.send_replace(());
        }
    }

    fn remove(&self, entry: &Arc<Entry>) {
        rsi_counters::observe!(Locking, entry.state.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retired = true;
        let removed = {
            rsi_counters::observe!(Locking);
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if entries
                .get(entry.request.id())
                .is_some_and(|current| Arc::ptr_eq(current, entry))
            {
                entries.remove(entry.request.id())
            } else {
                None
            }
        };
        if removed.is_some_and(|entry| entry.is_catalog_draft()) {
            self.membership.send_replace(());
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn create(
        self: &Arc<Self>,
        service: LocalSessionService,
        request: DraftRequest,
        creator: DraftCreator,
        claim: DraftClaim,
    ) -> Created {
        self.accepting()?;
        self.prune();
        let key = request.key();
        let shared = key.shared();
        let mut displaced = None;
        let (entry, owner) = {
            rsi_counters::observe!(Locking);
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.accepting()?;
            if let Some(entry) = entries.get(key.id()) {
                if claim == DraftClaim::Exclusive {
                    return Err(SessionError::Invalid(format!(
                        "Session identity `{}` is already reserved",
                        key.id()
                    )));
                }
                if entry.request != key
                    && !(matches!(key, DraftRequest::Restore(_)) && entry.request.shared())
                {
                    return Err(SessionError::DraftConflict {
                        session: key.id().to_string(),
                    });
                }
                (entry.clone(), false)
            } else {
                let creator_full = !matches!(creator, DraftCreator::Local)
                    && rsi_counters::observe!(
                        Counting,
                        entries
                            .values()
                            .filter(|entry| entry.owner == creator)
                            .count()
                    ) >= DEVICE_CAPACITY;
                if creator_full || rsi_counters::observe!(Budgets, entries.len() >= CAPACITY) {
                    let (_, unused) = entries
                        .extract_if(.., |_, entry| {
                            (!creator_full || entry.owner == creator)
                                && entry.is_unused_shared_blank()
                        })
                        .next()
                        .ok_or(SessionError::Capacity)?;
                    // Only the cached preparation ends. The catalog and its
                    // reference owner remain live while a new caller reattaches.
                    displaced = unused.result.send_replace(None);
                }
                let (result, _) = watch::channel(None);
                let entry = Arc::new(Entry {
                    request: key,
                    owner: creator,
                    state: Mutex::new(LeaseState {
                        deadline: self.execution.deadline_after(IDLE),
                        active: 0,
                        owners: 0,
                        retired: false,
                    }),
                    result,
                });
                entries.insert(entry.request.id().clone(), entry.clone());
                (entry, true)
            }
        };
        drop(displaced);
        let receiver = entry.result.subscribe();
        if owner {
            let drafts = self.clone();
            rsi_counters::observe!(Locking);
            let deadline = entry
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .deadline
                .clone();
            let lease = DraftLease {
                enrollment: None,
                shared,
                drafts: Arc::downgrade(self),
                entry: Arc::downgrade(&entry),
            };
            self.execution.spawn_detached(self.tasks.track_future(async move {
                let result = tokio::select! {
                    biased;
                    () = drafts.stopped.cancelled() => Err(SessionError::ShuttingDown),
                    result = deadline.timeout(AssertUnwindSafe(service.prepare_draft(request, lease)).catch_unwind()) => {
                        match result {
                            Ok(result) => result.unwrap_or_else(|_| Err(SessionError::Backend("draft preparation panicked".into()))),
                            Err(_) => Err(SessionError::Backend("draft preparation deadline elapsed".into())),
                        }
                    }
                };
                rsi_counters::observe!(Locking, entry.state.lock()).unwrap_or_else(std::sync::PoisonError::into_inner).deadline = drafts.execution.deadline_after(IDLE);
                let failed = result.is_err();
                entry.result.send_replace(Some(result));
                if failed || drafts.stopped.is_cancelled() {
                    drafts.remove(&entry);
                } else if matches!(entry.request, DraftRequest::Shared(_)) || entry.is_catalog_draft() {
                    drafts.membership.send_replace(());
                }
            }));
        } else {
            drop(entry);
        }
        let handle = wait(receiver).await?;
        let _activity = handle.begin_activity()?;
        Ok(handle)
    }

    pub(super) async fn get(&self, id: &SessionId) -> Result<Option<Arc<LocalSessionHandle>>> {
        self.accepting()?;
        rsi_counters::observe!(Locking);
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned();
        let Some(entry) = entry else { return Ok(None) };
        if entry.expired() {
            self.remove(&entry);
            return Ok(None);
        }
        let receiver = entry.result.subscribe();
        drop(entry);
        let handle = wait(receiver).await?;
        let _activity = handle.begin_activity()?;
        Ok(Some(handle))
    }
    pub(super) fn ready_for(
        &self,
        device: &rsi_api_protocol::DeviceId,
        workspace: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> Vec<Arc<LocalSessionHandle>> {
        rsi_counters::observe!(Locking);
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter_map(|entry| {
                if entry.request.shared() {
                    return None;
                }
                if !matches!(&entry.owner, DraftCreator::Device(id) if id == device)
                    || entry.expired()
                {
                    return None;
                }
                let ready = entry.result.borrow();
                let handle = ready.as_ref()?.as_ref().ok()?;
                if workspace.is_some_and(|id| {
                    handle
                        .lease
                        .as_ref()
                        .and_then(|lease| lease.enrollment.as_ref())
                        != Some(id)
                }) {
                    return None;
                }
                (!handle.private_owner).then(|| Arc::clone(handle))
            })
            .collect()
    }
}

async fn wait(mut receiver: watch::Receiver<Option<Created>>) -> Created {
    loop {
        if let Some(result) = receiver.borrow_and_update().clone() {
            return result;
        }
        receiver
            .changed()
            .await
            .map_err(|_| SessionError::ShuttingDown)?;
    }
}

#[derive(Clone)]
pub(super) struct DraftLease {
    pub(super) enrollment: Option<rsi_workspace_protocol::WorkspaceId>,
    pub(super) shared: bool,
    drafts: Weak<Drafts>,
    entry: Weak<Entry>,
}

impl DraftLease {
    pub(super) fn workspace(&self) -> Option<&rsi_workspace_protocol::WorkspaceId> {
        self.entry.upgrade()?;
        self.enrollment.as_ref()
    }

    pub(super) fn changed(&self, handle: &LocalSessionHandle) {
        if self.shared
            && let Some(drafts) = self.drafts.upgrade()
            && drafts.changes.receiver_count() != 0
        {
            let _ = drafts.changes.send(SharedBlankChange {
                id: handle.session_id.clone(),
                location: handle.coordinates.location().clone(),
                scope: handle.scope.clone(),
            });
        }
    }
    pub(super) fn retain(&self) -> Result<Owner> {
        let drafts = self.drafts.upgrade().ok_or_else(expired)?;
        drafts.accepting()?;
        let entry = self.entry.upgrade().ok_or_else(expired)?;
        rsi_counters::observe!(Locking);
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.retired || (state.active == 0 && state.owners == 0 && state.deadline.has_elapsed())
        {
            state.retired = true;
            drop(state);
            drafts.remove(&entry);
            return Err(expired());
        }
        state.owners = state.owners.checked_add(1).ok_or(SessionError::Capacity)?;
        Ok(Owner {
            lease: self.clone(),
        })
    }
    pub(super) fn begin(&self) -> Result<Activity> {
        self.acquire(true)
    }

    /// Pins an in-flight catalog read without renewing its idle deadline.
    pub(super) fn inspect(&self) -> Result<Activity> {
        self.acquire(false)
    }

    fn acquire(&self, renew: bool) -> Result<Activity> {
        let drafts = self.drafts.upgrade().ok_or_else(expired)?;
        drafts.accepting()?;
        let entry = self.entry.upgrade().ok_or_else(expired)?;
        rsi_counters::observe!(Locking);
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.retired || (state.active == 0 && state.owners == 0 && state.deadline.has_elapsed())
        {
            state.retired = true;
            drop(state);
            drafts.remove(&entry);
            return Err(expired());
        }
        state.active = state.active.checked_add(1).ok_or(SessionError::Capacity)?;
        if renew {
            state.deadline = drafts.execution.deadline_after(IDLE);
        }
        drop(state);
        Ok(Activity {
            entry,
            renewal: renew.then(|| drafts.execution.clone()),
        })
    }

    pub(super) fn published(&self) {
        if let (Some(drafts), Some(entry)) = (self.drafts.upgrade(), self.entry.upgrade()) {
            drafts.remove(&entry);
        }
    }
}

pub(super) struct Owner {
    lease: DraftLease,
}
impl fmt::Debug for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DraftOwner").finish_non_exhaustive()
    }
}
impl rsi_session_protocol::DraftOwner for Owner {
    fn is_active(&self) -> bool {
        let Some(entry) = self.lease.entry.upgrade() else {
            return false;
        };
        rsi_counters::observe!(Locking);
        let state = entry
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.retired
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let Some(entry) = self.lease.entry.upgrade() else {
            return;
        };
        rsi_counters::observe!(Locking);
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.owners -= 1;
        if state.owners == 0
            && !state.retired
            && let Some(drafts) = self.lease.drafts.upgrade()
        {
            state.deadline = drafts.execution.deadline_after(IDLE);
        }
    }
}

pub(super) struct Activity {
    entry: Arc<Entry>,
    renewal: Option<Execution>,
}

impl Drop for Activity {
    fn drop(&mut self) {
        rsi_counters::observe!(Locking);
        let mut state = self
            .entry
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active -= 1;
        if let Some(renewal) = &self.renewal {
            state.deadline = renewal.deadline_after(IDLE);
        }
    }
}

fn expired() -> SessionError {
    SessionError::NotFound("draft lease expired or its Session service retired".into())
}
