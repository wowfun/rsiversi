use crate::{
    ActionInput, ActionTarget, BlockInput, BlockRenderer, BoundView, CatalogCursor, CatalogEntry,
    CatalogPage, Contributions, MAXIMUM_ACTIONS, MAXIMUM_BUNDLES, MAXIMUM_CONTRIBUTIONS,
    MAXIMUM_TARGETS, MAXIMUM_VIEW_BYTES, Result, SurfaceDescriptor, TargetKind, UiElement, UiError,
    UiReference, UiView,
};
use futures_util::future::BoxFuture;
use rsi_meta::{
    ActivationPlan, Context, Execution, LocalContract, RegistrationLease,
    RegistrationOrderRevision, RegistrationPosition, RuntimeIdentity,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Semaphore, watch};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};
#[path = "presentation.rs"]
mod presentation;
pub use presentation::{PresentationLease, PresentationStatus, SnapshotPin};

#[derive(Debug)]
struct Owner {
    stop: CancellationToken,
    tasks: TaskTracker,
    changed: watch::Sender<()>,
}
impl Default for Owner {
    fn default() -> Self {
        Self {
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            changed: watch::channel(()).0,
        }
    }
}
fn admit_task(tasks: &TaskTracker) -> Result<TaskTrackerToken> {
    // Track before checking closure. These trackers never reopen: either
    // close observes this token or we reject before starting any work.
    let token = tasks.token();
    if tasks.is_closed() {
        return Err(UiError::Retired);
    }
    Ok(token)
}

impl Owner {
    fn invalidate(&self) -> Result<()> {
        if self.tasks.is_closed() {
            return Err(UiError::Retired);
        }
        let _ = self.changed.send(());
        Ok(())
    }
    fn retire(&self) {
        if self.tasks.close() {
            self.stop.cancel();
        }
    }
    async fn drain(&self) {
        self.retire();
        self.tasks.wait().await;
    }
}
#[derive(Debug)]
struct Entry {
    position: RegistrationPosition,
    value: Contributions,
    owner: Arc<Owner>,
}
impl Entry {
    fn surface(&self, kind: TargetKind, name: &str) -> Result<&Arc<dyn crate::SurfaceRenderer>> {
        self.value
            .surfaces
            .iter()
            .find(|surface| surface.target == kind && surface.name == name)
            .map(|surface| &surface.renderer)
            .ok_or(UiError::Retired)
    }
    fn renders(&self, kind: TargetKind) -> bool {
        self.value
            .renderers
            .iter()
            .any(|renderer| renderer.target == kind)
    }
    fn is_admitting(&self) -> bool {
        self.position.is_admitting() && !self.owner.stop.is_cancelled()
    }
}
#[derive(Debug)]
struct Target {
    position: RegistrationPosition,
    context: Context,
    kind: TargetKind,
    owner: Arc<Owner>,
}
#[derive(Debug, Default)]
struct State {
    entries: BTreeMap<Arc<str>, Arc<Entry>>,
    targets: BTreeMap<Arc<str>, Arc<Target>>,
}
/// One ordinary application's UI registry, independent of domains and layout.
#[derive(Debug)]
pub struct Ui {
    application: String,
    next: AtomicU64,
    runtime: RuntimeIdentity,
    execution: Execution,
    state: Mutex<State>,
    tasks: TaskTracker,
    slots: Arc<Semaphore>,
    changed: watch::Sender<()>,
    presentations: Arc<Semaphore>,
    snapshots: presentation::SnapshotPool,
}
/// Nominal application contribution registry capability.
#[derive(Debug)]
pub struct UiContract;
impl LocalContract for UiContract {
    const KEY: &'static str = "rsi.ui.registry";
    type Service = Ui;
}
/// Actual application or Shell surface target; grants no lifecycle control.
#[derive(Debug)]
pub struct UiTarget {
    ui: Weak<Ui>,
    id: Arc<str>,
    kind: TargetKind,
}
/// Nominal exact target capability published within its own surface mapping.
#[derive(Debug)]
pub struct UiTargetContract;
impl LocalContract for UiTargetContract {
    const KEY: &'static str = "rsi.ui.target";
    type Service = UiTarget;
}
impl UiTarget {
    /// Explicit target class.
    pub fn kind(&self) -> TargetKind {
        self.kind
    }
}
/// Exact Meta registration plus admitted-work cleanup.
#[derive(Debug)]
pub struct ContributionLease {
    registration: RegistrationLease,
    owner: Arc<Owner>,
}
impl ContributionLease {
    /// Invalidates data only for this exact contribution or target registration.
    pub fn invalidate(&self) -> Result<()> {
        self.owner.invalidate()
    }

    /// Withdraws this entry now. Disposal joins previously admitted work.
    pub fn retire(&self) {
        self.registration.retire();
    }
    /// Withdraws and joins both Meta registration cleanup and admitted actions.
    pub async fn dispose(&self) -> rsi_meta::CleanupReport {
        let report = self.registration.dispose().await;
        self.owner.tasks.wait().await;
        report
    }
}

impl Ui {
    pub(crate) fn new(context: &Context) -> Result<Self> {
        let (changed, _) = watch::channel(());
        Ok(Self {
            application: crate::fresh_identity("ui").map_err(UiError::Action)?,
            next: AtomicU64::new(1),
            runtime: context.runtime_identity(),
            execution: context.runtime().execution().clone(),
            state: Mutex::new(State::default()),
            tasks: TaskTracker::new(),
            slots: Arc::new(Semaphore::new(MAXIMUM_ACTIONS)),
            changed,
            presentations: Arc::new(Semaphore::new(crate::MAXIMUM_PRESENTATIONS)),
            snapshots: presentation::SnapshotPool::new(),
        })
    }
    fn next_id(&self) -> Result<Arc<str>> {
        let id = self
            .next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| UiError::Capacity)?;
        Ok(id.to_string().into())
    }
    fn membership_changed(&self) {
        let _ = self.changed.send(());
    }
    /// Coalesced registration changes for catalogs and menus, never domain data.
    pub fn membership_changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }
    fn ensure_owner(&self, plan: &ActivationPlan) -> Result<()> {
        if plan.context().runtime_identity() != self.runtime {
            return Err(UiError::Invalid("foreign Runtime UI owner".into()));
        }
        if self.tasks.is_closed() {
            return Err(UiError::Retired);
        }
        Ok(())
    }
    fn own_work(plan: &ActivationPlan, owner: &Arc<Owner>) -> Result<()> {
        let owner = owner.clone();
        plan.defer(
            "drain UI owner actions",
            Box::new(move || {
                Box::pin(async move {
                    owner.drain().await;
                    Ok(())
                })
            }),
        )?;
        Ok(())
    }
    /// Registers one validated bundle under the contributing activation's exact owner.
    /// The returned lease must remain held while its contributions are desired.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn register(
        self: &Arc<Self>,
        plan: &ActivationPlan,
        value: Contributions,
    ) -> Result<ContributionLease> {
        self.ensure_owner(plan)?;
        validate_contributions(&value)?;
        let owner = Arc::new(Owner::default());
        Self::own_work(plan, &owner)?;
        let id = self.next_id()?;
        let weak = Arc::downgrade(self);
        let undo_id = id.clone();
        let undo_owner = owner.clone();
        let entry_owner = owner.clone();
        let ((), registration) = plan.context().registration_context()?.register(
            "withdraw UI contribution",
            move |_| {
                undo_owner.retire();
                if let Some(ui) = weak.upgrade() {
                    let removed = ui
                        .state
                        .lock()
                        .expect("UI state poisoned")
                        .entries
                        .remove(&undo_id);
                    if removed.is_some() {
                        ui.membership_changed();
                    }
                }
                Ok(())
            },
            |position| {
                let mut state = self.state.lock().expect("UI state poisoned");
                if self.tasks.is_closed() {
                    return Err(meta(UiError::Retired));
                }
                if state.entries.len() >= MAXIMUM_BUNDLES {
                    return Err(meta(UiError::Capacity));
                }
                if state
                    .entries
                    .values()
                    .any(|entry| entry.value.name == value.name)
                {
                    return Err(meta(UiError::Invalid("duplicate UI bundle name".into())));
                }
                state.entries.insert(
                    id,
                    Arc::new(Entry {
                        position,
                        value,
                        owner: entry_owner,
                    }),
                );
                Ok(())
            },
        )?;
        self.membership_changed();
        Ok(ContributionLease {
            registration,
            owner,
        })
    }
    /// Registers the actual target under its exact activation owner.
    /// Domain-specific target factories should require the Local dependencies whose
    /// replacement must retire this target, then publish `UiTargetContract` locally.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn register_target(
        self: &Arc<Self>,
        plan: &ActivationPlan,
        kind: TargetKind,
    ) -> Result<(Arc<UiTarget>, ContributionLease)> {
        self.ensure_owner(plan)?;
        let owner = Arc::new(Owner::default());
        Self::own_work(plan, &owner)?;
        let id = self.next_id()?;
        let weak = Arc::downgrade(self);
        let undo_id = id.clone();
        let undo_owner = owner.clone();
        let target_owner = owner.clone();
        let ((), registration) = plan.context().registration_context()?.register(
            "withdraw UI target",
            move |_| {
                undo_owner.retire();
                if let Some(ui) = weak.upgrade() {
                    let removed = ui
                        .state
                        .lock()
                        .expect("UI state poisoned")
                        .targets
                        .remove(&undo_id);
                    if removed.is_some() {
                        ui.membership_changed();
                    }
                }
                Ok(())
            },
            |position| {
                let mut state = self.state.lock().expect("UI state poisoned");
                if self.tasks.is_closed() {
                    return Err(meta(UiError::Retired));
                }
                if state.targets.len() >= MAXIMUM_TARGETS {
                    return Err(meta(UiError::Capacity));
                }
                state.targets.insert(
                    id.clone(),
                    Arc::new(Target {
                        position,
                        context: plan.context().clone(),
                        kind,
                        owner: target_owner,
                    }),
                );
                Ok(())
            },
        )?;
        self.membership_changed();
        Ok((
            Arc::new(UiTarget {
                ui: Arc::downgrade(self),
                id,
                kind,
            }),
            ContributionLease {
                registration,
                owner,
            },
        ))
    }
    fn target<'a>(&self, state: &'a State, handle: &UiTarget) -> Result<&'a Arc<Target>> {
        if !std::ptr::eq(handle.ui.as_ptr(), self) {
            return Err(UiError::Retired);
        }
        self.target_id(state, &handle.id)
    }
    fn target_id<'a>(&self, state: &'a State, id: &str) -> Result<&'a Arc<Target>> {
        if self.tasks.is_closed() {
            return Err(UiError::Retired);
        }
        state
            .targets
            .get(id)
            .filter(|target| target.position.is_admitting() && !target.owner.stop.is_cancelled())
            .ok_or(UiError::Retired)
    }
    fn reference(&self, target: &str, contribution: &str, name: &str) -> UiReference {
        UiReference {
            application: self.application.clone(),
            target: target.into(),
            contribution: contribution.into(),
            name: name.into(),
        }
    }
    fn ordered(
        state: &State,
        eligible: impl Fn(&Entry) -> bool,
    ) -> Result<Vec<(Arc<str>, Arc<Entry>)>> {
        let entries: Vec<_> = state
            .entries
            .iter()
            .filter(|(_, entry)| eligible(entry) && entry.is_admitting())
            .map(|(id, entry)| (id.clone(), entry.clone()))
            .collect();
        if entries.len() < 2 {
            return Ok(entries);
        }
        let positions: Vec<_> = entries.iter().map(|(_, entry)| &entry.position).collect();
        let (_, ranks) = RegistrationOrderRevision::capture(&positions)?;
        let mut ranked: Vec<_> = entries.into_iter().zip(&ranks).collect();
        ranked.sort_unstable_by(|((_, left), lrank), ((_, right), rrank)| {
            lrank
                .compare_position(rrank)
                .then_with(|| left.value.name.cmp(&right.value.name))
        });
        Ok(ranked.into_iter().map(|(entry, _)| entry).collect())
    }
    /// Pages live declarations by logical name without assigning a target or a generation.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn catalog(
        &self,
        kind: TargetKind,
        after: Option<&CatalogCursor>,
        maximum: usize,
    ) -> Result<CatalogPage> {
        let state = self.state.lock().expect("UI state poisoned");
        if self.tasks.is_closed() {
            return Err(UiError::Retired);
        }
        let mut declarations = Vec::new();
        for entry in state.entries.values().filter(|entry| entry.is_admitting()) {
            let bundle = &entry.value.name;
            for surface in &entry.value.surfaces {
                if surface.target == kind
                    && after.is_none_or(|cursor| {
                        (bundle, &surface.name) > (&cursor.bundle, &cursor.surface)
                    })
                {
                    declarations.push((bundle, &surface.name, &surface.title));
                }
            }
        }
        declarations.sort_unstable_by_key(|&(bundle, surface, _)| (bundle, surface));
        let more = declarations.len() > maximum;
        let entries: Vec<_> = declarations
            .into_iter()
            .take(maximum)
            .map(|(bundle, surface, title)| CatalogEntry {
                bundle: bundle.clone(),
                surface: surface.clone(),
                title: title.clone(),
            })
            .collect();
        let next = if more {
            entries.last().map(|entry| CatalogCursor {
                bundle: entry.bundle.clone(),
                surface: entry.surface.clone(),
            })
        } else {
            None
        };
        Ok(CatalogPage { entries, next })
    }
    /// Presents one declared surface on this exact live target.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn present_named(
        self: &Arc<Self>,
        handle: &UiTarget,
        bundle: &str,
        name: &str,
    ) -> Result<PresentationLease> {
        let (reference, capture, renderer) = {
            let state = self.state.lock().expect("UI state poisoned");
            let target = self.target(&state, handle)?;
            let (id, entry) = state
                .entries
                .iter()
                .find(|(_, entry)| entry.value.name == bundle && entry.is_admitting())
                .ok_or(UiError::Retired)?;
            let renderer = entry.surface(target.kind, name)?.clone();
            (
                self.reference(&handle.id, id, name),
                self.admit(entry, target)?,
                renderer,
            )
        };
        self.present_captured(reference, capture, renderer)
    }
    /// Captures declaration-ordered menu entries for one actual live target.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn surfaces(&self, handle: &UiTarget) -> Result<Vec<SurfaceDescriptor>> {
        let state = self.state.lock().expect("UI state poisoned");
        let kind = self.target(&state, handle)?.kind;
        let entries = Self::ordered(&state, |entry| {
            entry
                .value
                .surfaces
                .iter()
                .any(|surface| surface.target == kind)
        })?;
        drop(state);
        Ok(entries
            .iter()
            .flat_map(|(id, entry)| {
                entry
                    .value
                    .surfaces
                    .iter()
                    .filter(|surface| surface.target == kind)
                    .map(|surface| SurfaceDescriptor {
                        bundle: entry.value.name.clone(),
                        reference: self.reference(&handle.id, id, &surface.name),
                        title: surface.title.clone(),
                    })
            })
            .collect())
    }
    /// Checks whether a displayed view still belongs to a live target and bundle.
    /// Adapters use this before publishing delayed results; action admission checks again.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn is_current(&self, reference: &UiReference) -> bool {
        let state = self.state.lock().expect("UI state poisoned");
        self.resolve(&state, reference).is_ok()
    }

    /// Tests whether this reference belongs to the supplied exact live target.
    pub fn matches_target(&self, handle: &UiTarget, reference: &UiReference) -> bool {
        std::ptr::eq(handle.ui.as_ptr(), self)
            && handle.id.as_ref() == reference.target
            && self.is_current(reference)
    }
    /// Whether the target has any currently admitting block renderer.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn has_block_renderers(&self, handle: &UiTarget) -> bool {
        let state = self.state.lock().expect("UI state poisoned");
        self.target(&state, handle).is_ok()
            && state
                .entries
                .values()
                .any(|entry| entry.renders(handle.kind) && entry.is_admitting())
    }

    fn resolve<'a>(
        &self,
        state: &'a State,
        reference: &UiReference,
    ) -> Result<(&'a Arc<Entry>, &'a Arc<Target>)> {
        if reference.application != self.application
            || !rsi_ui_protocol::name_valid(&reference.name)
        {
            return Err(UiError::Retired);
        }
        let target = self.target_id(state, &reference.target)?;
        let entry = state
            .entries
            .get(reference.contribution.as_str())
            .filter(|entry| entry.is_admitting())
            .ok_or(UiError::Retired)?;
        Ok((entry, target))
    }
    fn capture(&self, reference: &UiReference) -> Result<Capture> {
        let state = self.state.lock().expect("UI state poisoned");
        let (entry, target) = self.resolve(&state, reference)?;
        self.admit(entry, target)
    }
    fn admit(&self, entry: &Arc<Entry>, target: &Arc<Target>) -> Result<Capture> {
        let tokens = (
            admit_task(&entry.owner.tasks)?,
            admit_task(&target.owner.tasks)?,
            admit_task(&self.tasks)?,
        );
        Ok(Capture {
            entry: entry.clone(),
            target: target.clone(),
            _tokens: tokens,
        })
    }
    fn bind(&self, reference: UiReference, capture: &Capture, view: UiView) -> Result<BoundView> {
        view.validate()?;
        let mut actions = BTreeMap::new();
        for element in &view.elements {
            if let UiElement::Button { action, .. } = element
                && !actions.contains_key(action)
            {
                if !capture.entry.value.actions.iter().any(|candidate| {
                    candidate.name == *action && candidate.target == capture.target.kind
                }) {
                    return Err(UiError::Invalid(
                        "view references an unavailable bundle action".into(),
                    ));
                }
                actions.insert(
                    action.clone(),
                    self.reference(&reference.target, &reference.contribution, action),
                );
            }
        }
        Ok(BoundView {
            reference,
            view,
            actions,
        })
    }
    /// Renders a concrete surface, outside registry locks and under both owners.
    pub fn surface(&self, reference: &UiReference) -> Result<BoundView> {
        let capture = self.capture(reference)?;
        let surface = capture
            .entry
            .surface(capture.target.kind, &reference.name)?;
        let view = surface.render(&capture.target.context)?;
        self.bind(reference.clone(), &capture, view)
    }
    /// Returns the first matching renderer in current declaration order.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned registry state.
    pub fn block(&self, handle: &UiTarget, block: &BlockInput<'_>) -> Result<Option<BoundView>> {
        self.render_block(handle, block, BlockRenderer::render)?
            .map(|(reference, capture, view)| self.bind(reference, &capture, view))
            .transpose()
    }

    /// Starts the first matching inline source under its exact registered owners.
    ///
    /// # Panics
    /// Panics if a prior panic poisoned the registry lock.
    pub fn present_inline(
        self: &Arc<Self>,
        handle: &UiTarget,
        block: &BlockInput<'_>,
    ) -> Result<Option<PresentationLease>> {
        self.render_block(handle, block, BlockRenderer::inline)?
            .map(|(reference, capture, source)| self.present_captured(reference, capture, source))
            .transpose()
    }

    fn render_block<T>(
        &self,
        handle: &UiTarget,
        block: &BlockInput<'_>,
        render: impl Fn(&dyn BlockRenderer, &Context, &BlockInput<'_>) -> Result<Option<T>>,
    ) -> Result<Option<(UiReference, Capture, T)>> {
        if block.text.len() > MAXIMUM_VIEW_BYTES || block.key.len() > 4096 {
            return Err(UiError::Invalid(
                "block input window exceeds UI limit".into(),
            ));
        }
        let (target, entries) = {
            let state = self.state.lock().expect("UI state poisoned");
            let target = self.target(&state, handle)?;
            let entries = Self::ordered(&state, |entry| entry.renders(target.kind))?;
            (target.clone(), entries)
        };
        for (id, entry) in entries {
            for renderer in &entry.value.renderers {
                if renderer.target != target.kind {
                    continue;
                }
                // A previous callback may have withdrawn either registration.
                // Admission belongs to this candidate, not to the whole dispatch.
                if !target.position.is_admitting() {
                    return Ok(None);
                }
                if !entry.position.is_admitting() {
                    break;
                }
                let Ok(capture) = self.admit(&entry, &target) else {
                    break;
                };
                if let Some(value) = render(renderer.renderer.as_ref(), &target.context, block)? {
                    let reference = self.reference(&handle.id, &id, &renderer.name);
                    return Ok(Some((reference, capture, value)));
                }
            }
        }
        Ok(None)
    }

    /// Admits once before returning; dropping the waiter never cancels admitted work.
    pub fn invoke(
        self: &Arc<Self>,
        reference: &UiReference,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<BoundView>> {
        self.invoke_in_view(reference, input, CancellationToken::new())
    }
    /// Admits owned work with a separate presentation-close signal for read handlers.
    /// Closing the view never automatically drops an admitted mutation.
    pub fn invoke_in_view(
        self: &Arc<Self>,
        reference: &UiReference,
        input: ActionInput,
        presentation_stop: CancellationToken,
    ) -> BoxFuture<'static, Result<BoundView>> {
        let admitted = (|| {
            input.validate()?;
            let capture = self.capture(reference)?;
            let handler = capture
                .entry
                .value
                .actions
                .iter()
                .find(|action| {
                    action.name == reference.name && action.target == capture.target.kind
                })
                .ok_or(UiError::Retired)?
                .handler
                .clone();
            let permit = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| UiError::Capacity)?;
            Ok((capture, handler, permit))
        })();
        let (capture, handler, permit) = match admitted {
            Ok(value) => value,
            Err(error) => return Box::pin(async { Err(error) }),
        };
        let ui = self.clone();
        let reference = reference.clone();
        let task = self.execution.spawn(async move {
            let _permit = permit;
            let target = ActionTarget {
                context: capture.target.context.clone(),
                contribution_stop: capture.entry.owner.stop.clone(),
                target_stop: capture.target.owner.stop.clone(),
                presentation_stop,
                presentation: None,
            };
            let result = handler.invoke(target, input).await;
            let _ = capture.target.owner.invalidate();
            ui.bind(reference, &capture, result?)
        });
        Box::pin(async move {
            task.await
                .map_err(|error| UiError::Action(error.to_string()))?
        })
    }
    pub(crate) fn retire(&self) {
        let withdrawn = {
            let mut state = self.state.lock().expect("UI state poisoned");
            if !self.tasks.close() {
                return;
            }
            std::mem::take(&mut *state)
        };
        self.slots.close();
        for entry in withdrawn.entries.values() {
            entry.owner.retire();
        }
        for target in withdrawn.targets.values() {
            target.owner.retire();
        }
        self.membership_changed();
    }
    pub(crate) async fn close(&self) {
        self.retire();
        self.tasks.wait().await;
    }
}
struct Capture {
    entry: Arc<Entry>,
    target: Arc<Target>,
    _tokens: (TaskTrackerToken, TaskTrackerToken, TaskTrackerToken),
}
fn validate_contributions(value: &Contributions) -> Result<()> {
    if !rsi_ui_protocol::name_valid(&value.name) {
        return Err(UiError::Invalid("invalid UI bundle name".into()));
    }
    if value.surfaces.len() > MAXIMUM_CONTRIBUTIONS
        || value.actions.len() > MAXIMUM_CONTRIBUTIONS
        || value.renderers.len() > MAXIMUM_CONTRIBUTIONS
    {
        return Err(UiError::Invalid("too many UI contributions".into()));
    }
    validate_names(&value.surfaces, |entry| &entry.name)?;
    validate_names(&value.actions, |entry| &entry.name)?;
    validate_names(&value.renderers, |entry| &entry.name)?;
    if value
        .surfaces
        .iter()
        .any(|surface| surface.title.is_empty() || surface.title.len() > 256)
    {
        return Err(UiError::Invalid("invalid UI surface title".into()));
    }
    Ok(())
}
fn validate_names<T>(entries: &[T], name: impl Fn(&T) -> &str) -> Result<()> {
    for (index, entry) in entries.iter().enumerate() {
        let key = name(entry);
        if !rsi_ui_protocol::name_valid(key)
            || entries[..index].iter().any(|prior| name(prior) == key)
        {
            return Err(UiError::Invalid(
                "invalid or duplicate UI contribution name".into(),
            ));
        }
    }
    Ok(())
}
pub(crate) fn meta(error: impl std::fmt::Display) -> rsi_meta::MetaError {
    rsi_meta::MetaError::Activation(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context as TaskContext, Wake, Waker};

    struct OnCancellation(Arc<Owner>);

    impl Wake for OnCancellation {
        fn wake(self: Arc<Self>) {
            assert!(
                self.0.tasks.is_closed(),
                "admission was open during cancellation"
            );
        }
    }

    #[tokio::test]
    async fn cancellation_observes_closed_admission_and_drain_waits_for_prior_work() {
        let owner = Arc::new(Owner::default());
        let accepted = admit_task(&owner.tasks).unwrap();
        let waker = Waker::from(Arc::new(OnCancellation(owner.clone())));
        let mut cancelled = std::pin::pin!(owner.stop.cancelled());
        assert!(
            cancelled
                .as_mut()
                .poll(&mut TaskContext::from_waker(&waker))
                .is_pending()
        );
        owner.retire();
        assert!(matches!(admit_task(&owner.tasks), Err(UiError::Retired)));
        let mut drain = std::pin::pin!(owner.drain());
        assert!(futures_util::poll!(drain.as_mut()).is_pending());
        drop(accepted);
        drain.await;
    }
}
