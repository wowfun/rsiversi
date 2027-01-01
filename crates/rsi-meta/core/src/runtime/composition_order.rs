use super::{Context, Fiber, FiberData, FiberId, MetaError, Owner, Result, Runtime};
use rsi_counters::Mutex;
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, Weak};

/// Stable identity of one direct child's composition position.
///
/// A position belongs to its exact parent generation. It retains bounded order
/// metadata, but neither a Runtime nor execution admission. Its rank may change
/// without changing this identity or an occupying Fiber's generation.
#[derive(Clone)]
pub struct ChildPosition(Arc<Position>);

struct Position {
    order: Arc<CompositionOrder>,
    occupied: AtomicBool,
    id: u64,
    parent: Option<ChildPosition>,
    owner: Option<Owner>,
}

impl PartialEq for ChildPosition {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ChildPosition {}
impl fmt::Debug for ChildPosition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildPosition")
            .field("id", &self.0.id)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct OrderState {
    next: u64,
    revision: Arc<()>,
    ranks: BTreeMap<(Option<Owner>, u64), u64>,
}

pub(super) struct CompositionOrder {
    maximum: usize,
    maximum_order_entries: usize,
    state: Mutex<OrderState>,
}

impl CompositionOrder {
    pub(super) fn new(maximum: usize, maximum_order_entries: usize) -> Arc<Self> {
        Arc::new(Self {
            maximum,
            maximum_order_entries,
            state: Mutex::new(OrderState::default()),
        })
    }

    fn allocate(
        self: &Arc<Self>,
        owner: Option<Owner>,
        parent: Option<ChildPosition>,
        occupied: bool,
    ) -> Result<ChildPosition> {
        let mut state = self.reserve(1)?;
        Ok(self.insert(&mut state, owner, parent, occupied))
    }

    fn reserve(&self, count: usize) -> Result<MutexGuard<'_, OrderState>> {
        let state = self.state.lock().expect("composition order poisoned");
        rsi_counters::observe!(Budgets);
        if count > self.maximum - state.ranks.len() {
            return Err(MetaError::CapacityExhausted {
                resource: "composition positions",
            });
        }
        let count = u64::try_from(count).expect("position count fits its identity space");
        state
            .next
            .checked_add(count)
            .ok_or(MetaError::CapacityExhausted {
                resource: "composition position identities",
            })?;
        Ok(state)
    }

    // The caller reserved the entire group under this guard.
    fn insert(
        self: &Arc<Self>,
        state: &mut OrderState,
        owner: Option<Owner>,
        parent: Option<ChildPosition>,
        occupied: bool,
    ) -> ChildPosition {
        state.next += 1;
        let id = state.next;
        state.ranks.insert((owner, id), id);
        ChildPosition(Arc::new(Position {
            order: self.clone(),
            occupied: AtomicBool::new(occupied),
            id,
            parent,
            owner,
        }))
    }

    fn reorder(&self, owner: Option<Owner>, positions: &[ChildPosition]) -> Result<()> {
        let Some(last) = positions.last() else {
            return Ok(());
        };
        for position in positions {
            position.validate(self, owner)?;
        }
        let mut state = self.state.lock().expect("composition order poisoned");
        let siblings = state.ranks.range((owner, 0)..=(owner, u64::MAX));
        let prefix = positions.iter().map(|position| position.0.id);
        // Ranks can have gaps after releases. A strictly increasing sequence
        // is already the prefix if it includes every sibling up to its end.
        if prefix
            .clone()
            .map(|id| state.ranks[&(owner, id)])
            .is_sorted_by(|a, b| a < b)
        {
            let end = state.ranks[&(owner, last.0.id)];
            rsi_counters::observe!(Counting);
            if siblings.clone().filter(|(_, rank)| **rank <= end).count() == positions.len() {
                return Ok(());
            }
        }
        let mut selected: Vec<_> = prefix.clone().collect();
        selected.sort_unstable();
        selected.dedup();
        if selected.len() != positions.len() {
            return Err(MetaError::InvalidInput(
                "duplicate composition position in order".into(),
            ));
        }
        // Both iterators visit identities in ascending order.
        let mut selected = selected.into_iter().peekable();
        let mut tail: Vec<_> = siblings
            .filter(|((_, id), _)| selected.next_if_eq(id).is_none())
            .map(|(&(_, id), &rank)| (rank, id))
            .collect();
        tail.sort_unstable();
        let ordered = prefix.chain(tail.into_iter().map(|(_, id)| id));
        for (rank, id) in ordered.enumerate() {
            *state.ranks.get_mut(&(owner, id)).expect("live position") =
                u64::try_from(rank).expect("position count fits its identity space");
        }
        state.revision = Arc::new(());
        Ok(())
    }

    pub(super) fn snapshot<T>(&self, operation: impl FnOnce(&OrderView<'_>) -> T) -> T {
        let state = self.state.lock().expect("composition order poisoned");
        operation(&OrderView(&state))
    }
}

pub(super) struct OrderView<'a>(&'a OrderState);
impl OrderView<'_> {
    pub(super) fn revision(&self) -> RegistrationOrderRevision {
        RegistrationOrderRevision(Some(Arc::downgrade(&self.0.revision)))
    }
    pub(super) fn key(&self, position: &ChildPosition) -> SmallVec<[u64; 2]> {
        let mut result = SmallVec::new();
        let mut current = Some(position);
        while let Some(ChildPosition(node)) = current {
            result.push(self.0.ranks[&(node.owner, node.id)]);
            current = node.parent.as_ref();
        }
        result.reverse();
        result
    }
}

impl Drop for Position {
    fn drop(&mut self) {
        self.order
            .state
            .lock()
            .expect("composition order poisoned")
            .ranks
            .remove(&(self.owner, self.id));
        // Last-owner ancestry release must not recurse with configurable Fiber
        // depth. Shared ancestors remain retained by their other exact owners.
        let mut parent = self.parent.take();
        while let Some(position) = parent {
            match Arc::try_unwrap(position.0) {
                Ok(mut ancestor) => {
                    parent = ancestor.parent.take();
                    drop(ancestor);
                }
                Err(shared) => {
                    drop(shared);
                    break;
                }
            }
        }
    }
}

pub(super) struct PositionOccupancy {
    position: ChildPosition,
}

impl PositionOccupancy {
    pub(super) fn position(&self) -> ChildPosition {
        self.position.clone()
    }
}

impl ChildPosition {
    fn claim(&self) -> Result<PositionOccupancy> {
        rsi_counters::observe!(Budgets);
        if self
            .0
            .occupied
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(MetaError::InvalidInput(
                "composition position already has a live Fiber".into(),
            ));
        }
        Ok(PositionOccupancy {
            position: self.clone(),
        })
    }

    fn validate(&self, order: &CompositionOrder, owner: Option<Owner>) -> Result<()> {
        rsi_counters::observe!(Verification);
        if !std::ptr::eq(Arc::as_ptr(&self.0.order), order) || self.0.owner != owner {
            return Err(MetaError::InvalidInput(
                "composition position belongs to another parent or Runtime".into(),
            ));
        }
        Ok(())
    }
}
impl Drop for PositionOccupancy {
    fn drop(&mut self) {
        self.position.0.occupied.store(false, Ordering::Release);
    }
}

impl Context {
    /// Reserves a stable direct-child position in this exact parent generation.
    pub fn child_position(&self) -> Result<ChildPosition> {
        let _admission = self.runtime.begin_admission()?;
        self.with_live_position(|parent| {
            self.runtime
                .inner
                .composition_order
                .allocate(self.owner, parent, false)
        })
    }

    /// Selects a reserved direct-child position for subsequent apply operations.
    /// At most one admitted live Fiber may occupy the selected position.
    pub fn with_child_position(&self, position: &ChildPosition) -> Result<Self> {
        let _admission = self.runtime.begin_admission()?;
        self.with_live_position(|_| {
            position.validate(&self.runtime.inner.composition_order, self.owner)
        })?;
        Ok(self.select_position(position))
    }

    /// Selects existing positions and fills gaps in sibling order under one
    /// parent admission. Applying each child still requires that live generation.
    pub fn bind_child_positions(
        &self,
        mut positions: Vec<Option<ChildPosition>>,
    ) -> Result<impl ExactSizeIterator<Item = (ChildPosition, Self)> + '_> {
        let _admission = self.runtime.begin_admission()?;
        let order = &self.runtime.inner.composition_order;
        rsi_counters::observe!(Budgets);
        if positions.len() > order.maximum {
            return Err(MetaError::CapacityExhausted {
                resource: "composition positions",
            });
        }
        self.with_live_position(|parent| {
            let mut missing = positions.len();
            for selected in positions.iter().flatten() {
                selected.validate(order, self.owner)?;
                missing -= 1;
            }
            if missing != 0 {
                let mut state = order.reserve(missing)?;
                for slot in positions.iter_mut().filter(|slot| slot.is_none()) {
                    *slot = Some(order.insert(&mut state, self.owner, parent.clone(), false));
                }
            }
            Ok(())
        })?;
        Ok(positions.into_iter().map(|slot| {
            let position = slot.expect("all sibling positions bound");
            let context = self.select_position(&position);
            (position, context)
        }))
    }

    fn select_position(&self, position: &ChildPosition) -> Self {
        let mut context = self.clone();
        context.child_position = Some(position.clone());
        context
    }

    pub(super) fn claim_child(
        &self,
        depth: usize,
        parent: Option<&FiberData>,
    ) -> Result<(FiberId, PositionOccupancy)> {
        rsi_counters::observe!(Budgets);
        if depth >= self.runtime.inner.limits.topology.maximum_fiber_depth {
            return Err(MetaError::CapacityExhausted {
                resource: "fiber depth",
            });
        }
        let fiber = self.runtime.next_fiber_id()?;
        // Only selection can introduce a position into this immutable Context.
        let occupancy = match &self.child_position {
            Some(position) => position.claim()?,
            None => PositionOccupancy {
                position: self.runtime.inner.composition_order.allocate(
                    self.owner,
                    parent.map(parent_position),
                    true,
                )?,
            },
        };
        Ok((fiber, occupancy))
    }

    /// Atomically updates only this parent's composition order.
    /// Listed positions come first; omitted positions keep their relative order.
    /// No Fiber, effect, or registration generation changes.
    pub fn reorder_children(&self, positions: &[ChildPosition]) -> Result<()> {
        let _admission = self.runtime.begin_admission()?;
        rsi_counters::observe!(Budgets);
        if positions.len()
            > self
                .runtime
                .inner
                .limits
                .topology
                .maximum_composition_positions
        {
            return Err(MetaError::CapacityExhausted {
                resource: "composition order inputs",
            });
        }
        self.with_live_position(|_| {
            self.runtime
                .inner
                .composition_order
                .reorder(self.owner, positions)
        })
    }

    pub(super) fn with_live_position<T>(
        &self,
        operation: impl FnOnce(Option<ChildPosition>) -> Result<T>,
    ) -> Result<T> {
        if self.owner.is_none() {
            return operation(None);
        }
        let state = self
            .runtime
            .inner
            .state
            .lock()
            .expect("runtime state poisoned");
        let (_, data) = self.live_parent(&state.fibers)?;
        let position = data.as_deref().map(parent_position);
        drop(data);
        operation(position)
    }

    pub(super) fn live_parent<'a>(
        &self,
        fibers: &'a BTreeMap<FiberId, Arc<Fiber>>,
    ) -> Result<(usize, Option<MutexGuard<'a, FiberData>>)> {
        let Some(owner) = self.owner else {
            return Ok((0, None));
        };
        let (depth, data) = owner.live_in(fibers)?;
        Ok((depth, Some(data)))
    }
}

fn parent_position(data: &FiberData) -> ChildPosition {
    data.position
        .as_ref()
        .expect("live Fiber occupies a position")
        .position()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_ancestry_drops_iteratively_without_historical_order_entries() {
        let order = CompositionOrder::new(30_000, 30_000);
        let mut tail = None;
        for _ in 0..30_000 {
            tail = Some(order.allocate(None, tail, false).unwrap());
        }
        assert_eq!(order.state.lock().unwrap().ranks.len(), 30_000);
        drop(tail);
        let state = order.state.lock().unwrap();
        assert!(state.ranks.is_empty());
    }
}

/// Temporary comparison key for registrations in the same capture.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct RegistrationRank {
    path: SmallVec<[u64; 2]>,
    registration: crate::RegistrationId,
}

impl RegistrationRank {
    /// Compares composition positions without the owner-local registration sequence.
    /// Products can append their own stable contribution identity tie-break.
    pub fn compare_position(&self, other: &Self) -> std::cmp::Ordering {
        self.path.cmp(&other.path)
    }
}

/// A registry's cached order remains valid until the published revision changes.
/// Registrars track membership separately on insertion and removal.
#[derive(Clone, Debug)]
pub struct RegistrationOrderRevision(Option<Weak<()>>);

impl RegistrationOrderRevision {
    pub(super) const STABLE: Self = Self(None);

    /// Returns the revision and temporary comparison keys in input order.
    /// Foreign Runtime positions are rejected. No plugin callback is invoked.
    pub fn capture(
        positions: &[&super::RegistrationPosition],
    ) -> Result<(Self, Vec<RegistrationRank>)> {
        let Some(first) = positions.first() else {
            return Ok((Self::STABLE, Vec::new()));
        };
        let order = &first.position.0.order;
        rsi_counters::observe!(Budgets);
        if positions.len() > order.maximum_order_entries {
            return Err(MetaError::CapacityExhausted {
                resource: "registration order snapshot entries",
            });
        }
        let mut shared = true;
        for position in &positions[1..] {
            rsi_counters::observe!(Verification);
            if !Arc::ptr_eq(order, &position.position.0.order) {
                return Err(MetaError::InvalidInput(
                    "contribution order cannot combine different Runtimes".into(),
                ));
            }
            shared &= first.position == position.position;
        }
        let ranks = |view: Option<&OrderView<'_>>| {
            positions
                .iter()
                .map(|position| RegistrationRank {
                    path: view.map_or_else(SmallVec::new, |view| view.key(&position.position)),
                    registration: position.id(),
                })
                .collect()
        };
        if shared {
            return Ok((Self::STABLE, ranks(None)));
        }
        Ok(order.snapshot(|view| (view.revision(), ranks(Some(view)))))
    }

    /// Whether the captured order still applies to the same membership.
    pub fn is_current(&self) -> bool {
        // Only OrderState owns a strong reference. Reorder replaces it under
        // the order guard. No reader can keep the previous revision alive.
        self.0
            .as_ref()
            .is_none_or(|revision| revision.strong_count() != 0)
    }
}

/// One immutable membership selection ordered by declaration.
#[derive(Debug)]
pub struct RegistrationSnapshot<T> {
    revision: RegistrationOrderRevision,
    entries: Arc<[Arc<T>]>,
}

impl<T> RegistrationSnapshot<T> {
    /// Reuses the last ordered slice while selected entries and order match.
    /// Callers clear the cache under their membership lock on insert and removal.
    /// The projection only borrows a field. It must not invoke callbacks.
    pub fn capture<'a>(
        cache: &mut Option<Self>,
        entries: impl Iterator<Item = &'a Arc<T>>,
        position: fn(&T) -> &super::RegistrationPosition,
    ) -> Result<Arc<[Arc<T>]>>
    where
        T: 'a,
    {
        if let Some(previous) = cache
            && previous.revision.is_current()
            && previous
                .entries
                .iter()
                .all(|entry| position(entry).is_admitting())
        {
            return Ok(previous.entries.clone());
        }
        let entries: Vec<_> = entries
            .filter(|entry| position(entry).is_admitting())
            .collect();
        let positions: Vec<_> = entries.iter().map(|entry| position(entry)).collect();
        let (revision, ranks) = RegistrationOrderRevision::capture(&positions)?;
        let mut ranked: Vec<_> = entries.into_iter().zip(&ranks).collect();
        ranked.sort_unstable_by(|left, right| left.1.cmp(right.1));
        if let Some(previous) = cache
            && previous.entries.len() == ranked.len()
            && previous
                .entries
                .iter()
                .zip(&ranked)
                .all(|(old, (new, _))| Arc::ptr_eq(old, new))
        {
            previous.revision = revision;
            return Ok(previous.entries.clone());
        }
        let entries: Arc<[_]> = ranked.into_iter().map(|(entry, _)| entry.clone()).collect();
        *cache = Some(Self {
            revision,
            entries: entries.clone(),
        });
        Ok(entries)
    }
}

/// Opaque process-local Runtime identity. It retains no Runtime or admission,
/// cannot be serialized, and is not an authorization credential.
#[derive(Clone)]
pub struct RuntimeIdentity(Arc<CompositionOrder>);
impl PartialEq for RuntimeIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for RuntimeIdentity {}
impl fmt::Debug for RuntimeIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RuntimeIdentity(..)")
    }
}
impl Runtime {
    /// Returns this Runtime's opaque process-local identity without retaining its lifetime.
    pub fn identity(&self) -> RuntimeIdentity {
        RuntimeIdentity(self.inner.composition_order.clone())
    }
}
impl Context {
    /// Returns the identity of the Runtime retained by this Context.
    pub fn runtime_identity(&self) -> RuntimeIdentity {
        self.runtime.identity()
    }
}
