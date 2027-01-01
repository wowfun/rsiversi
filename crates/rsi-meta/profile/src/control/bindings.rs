use super::{CandidateLeaf, ProfileError, ProfileResolver, Result};
use crate::{IsolationLane, IsolationSpec};
use rsi_counters::Mutex;
use rsi_meta::{
    ChildPosition, Context, FiberGeneration, FiberId, InstanceId, IsolationId, LocalIsolationId,
    RuntimeIdentity,
};
use std::any::TypeId;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

/// Activation-local identity, never a configuration input or a Runtime owner.
#[derive(Debug)]
pub(super) struct Namespace {
    runtime: RuntimeIdentity,
    owner: (FiberId, FiberGeneration),
    allocations: Mutex<Allocations>,
}

#[derive(Debug, Default)]
pub(super) struct Allocations {
    keys: BTreeMap<AllocationKey, Weak<Allocation>>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum AllocationKey {
    Fresh(String, ContractKey),
    Named(String, ContractKey),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ContractKey {
    Local(Arc<str>, TypeId),
    Event(Arc<str>, TypeId),
    Portable(Arc<str>),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Allocation {
    Local(LocalIsolationId),
    Portable(IsolationId),
}

type BindingMap = BTreeMap<ContractKey, Arc<Allocation>>;
pub(super) type EffectiveBindings = Arc<BindingMap>;

#[derive(Clone, Debug, Default)]
pub(super) struct BindingSnapshot {
    pub(super) namespace: Option<Arc<Namespace>>,
    pub(super) index: BTreeMap<InstanceId, usize>,
    pub(super) positions: Vec<ChildPosition>,
    pub(super) effective: Vec<EffectiveBindings>,
}

impl BindingSnapshot {
    pub(super) fn new(namespace: Option<Arc<Namespace>>, count: usize) -> Self {
        Self {
            namespace,
            index: BTreeMap::new(),
            positions: Vec::with_capacity(count),
            effective: Vec::with_capacity(count),
        }
    }

    pub(super) fn push(
        &mut self,
        id: &InstanceId,
        position: ChildPosition,
        effective: EffectiveBindings,
    ) {
        self.index.insert(id.clone(), self.positions.len());
        self.positions.push(position);
        self.effective.push(effective);
    }

    pub(super) fn position(&self, id: &InstanceId) -> Option<&ChildPosition> {
        self.index.get(id).map(|&i| &self.positions[i])
    }

    pub(super) fn restore(&self, base: &Context) -> Result<Vec<Context>> {
        let positions = self.positions.iter().cloned().map(Some).collect();
        let mut contexts = Vec::with_capacity(self.effective.len());
        for (i, ((_, mut child), effective)) in base
            .bind_child_positions(positions)?
            .zip(&self.effective)
            .enumerate()
        {
            if i > 0 && !effective.is_empty() && Arc::ptr_eq(effective, &self.effective[i - 1]) {
                child = child.with_isolations_from(&contexts[i - 1])?;
            } else {
                for (contract, allocation) in effective.iter() {
                    child = select(child, contract, allocation)?;
                }
            }
            contexts.push(child);
        }
        Ok(contexts)
    }

    // The temporary reload base also covers positions held by surviving
    // children outside the accepted target. They have no accepted leaf.
    pub(super) fn occupy(&mut self, id: &InstanceId, position: ChildPosition) {
        if let Some(&i) = self.index.get(id) {
            self.positions[i] = position;
        } else {
            self.index.insert(id.clone(), self.positions.len());
            self.positions.push(position);
        }
    }
}

impl Namespace {
    pub(super) fn select(base: &Context, previous: &BindingSnapshot) -> Result<Arc<Self>> {
        let owner = base.owner().ok_or_else(|| {
            ProfileError::InvalidProgram("Profile bindings require an owning wrapper".into())
        })?;
        if let Some(namespace) = &previous.namespace {
            if namespace.runtime != base.runtime_identity() || namespace.owner != owner {
                return Err(ProfileError::InvalidProgram(
                    "Profile binding namespace belongs to another activation".into(),
                ));
            }
            return Ok(namespace.clone());
        }
        Ok(Arc::new(Self {
            runtime: base.runtime_identity(),
            owner,
            allocations: Mutex::default(),
        }))
    }

    pub(super) fn allocations(&self) -> std::sync::MutexGuard<'_, Allocations> {
        let mut table = self
            .allocations
            .lock()
            .expect("Profile allocations poisoned");
        table.keys.retain(|_, value| value.strong_count() != 0);
        table
    }
}

impl Allocations {
    fn extend(
        &mut self,
        mut context: Context,
        inherited: &EffectiveBindings,
        keys: Vec<AllocationKey>,
        named: &mut Vec<Arc<Allocation>>,
    ) -> Result<(Context, EffectiveBindings)> {
        let mut effective = (**inherited).clone();
        for key in keys {
            let contract = match &key {
                AllocationKey::Fresh(_, contract) | AllocationKey::Named(_, contract) => contract,
            };
            if let Some(existing) = self.keys.get(&key).and_then(Weak::upgrade) {
                context = select(context, contract, &existing)?;
                effective.insert(contract.clone(), existing);
                continue;
            }
            let allocation = Arc::new(match contract {
                ContractKey::Local(key, nominal) => {
                    let (scope, id) = context.isolate_local_type_fresh(*nominal, key)?;
                    context = scope;
                    Allocation::Local(id)
                }
                ContractKey::Event(key, nominal) => {
                    let (scope, id) = context.isolate_event_type_fresh(*nominal, key)?;
                    context = scope;
                    Allocation::Local(id)
                }
                ContractKey::Portable(key) => {
                    let (scope, id) = context.isolate_fresh(key)?;
                    context = scope;
                    Allocation::Portable(id)
                }
            });
            // Disjoint groups can share a label even without a retained target.
            if matches!(key, AllocationKey::Named(..)) {
                named.push(allocation.clone());
            }
            effective.insert(contract.clone(), allocation.clone());
            self.keys.insert(key, Arc::downgrade(&allocation));
        }
        Ok((context, Arc::new(effective)))
    }
}

#[derive(Debug)]
pub(super) struct ResolvedGroups(Vec<Group>);

#[derive(Debug)]
struct Group {
    leaves: std::ops::Range<usize>,
    keys: Vec<AllocationKey>,
}

fn resolve_keys(
    resolver: &dyn ProfileResolver,
    group: &str,
    spec: &IsolationSpec,
) -> Result<Vec<AllocationKey>> {
    let mut selected = Vec::with_capacity(spec.len());
    for (lane, keys) in [
        (IsolationLane::Local, spec.local()),
        (IsolationLane::Event, spec.events()),
        (IsolationLane::Portable, spec.portable()),
    ] {
        for key in keys {
            selected.push(AllocationKey::Fresh(
                group.to_owned(),
                resolve_contract(resolver, lane, key)?,
            ));
        }
    }
    for named in spec.named() {
        selected.push(AllocationKey::Named(
            named.label().to_owned(),
            resolve_contract(resolver, named.lane(), named.key())?,
        ));
    }
    Ok(selected)
}

// Enabled leaves are in depth-first order. A group ID is globally unique,
// so one matching ID implies every ancestor above that position matches too.
fn common_depth(previous: &[String], current: &[String]) -> usize {
    let mut depth = previous.len().min(current.len());
    while depth > 0 && previous[depth - 1] != current[depth - 1] {
        depth -= 1;
    }
    depth
}

impl ResolvedGroups {
    pub(super) fn resolve(
        resolver: &dyn ProfileResolver,
        leaves: &[CandidateLeaf],
    ) -> Result<Self> {
        let mut groups: Vec<Group> = Vec::new();
        let mut active: Vec<(usize, usize)> = Vec::new();
        let mut previous: &[String] = &[];
        for (i, leaf) in leaves.iter().enumerate() {
            let shared = common_depth(previous, leaf.groups());
            while let Some(&(depth, index)) = active.last()
                && depth >= shared
            {
                groups[index].leaves.end = i;
                active.pop();
            }
            for (depth, spec) in leaf.isolations().iter().enumerate().skip(shared) {
                if spec.len() == 0 {
                    continue;
                }
                let keys = resolve_keys(resolver, &leaf.groups()[depth], spec)?;
                active.push((depth, groups.len()));
                groups.push(Group {
                    leaves: i..leaves.len(),
                    keys,
                });
            }
            previous = leaf.groups();
        }
        Ok(Self(groups))
    }

    pub(super) fn bind(
        self,
        base: &Context,
        allocations: &mut Allocations,
        positions: Vec<Option<ChildPosition>>,
        mut remember: impl FnMut(usize, ChildPosition, &EffectiveBindings),
    ) -> Result<Vec<Context>> {
        let siblings = base.bind_child_positions(positions)?;
        let mut contexts = Vec::with_capacity(siblings.len());
        let mut path: Vec<(usize, Context, EffectiveBindings)> = Vec::new();
        let mut groups = self.0.into_iter().peekable();
        let empty = EffectiveBindings::default();
        let mut named = Vec::new();
        for (i, (position, context)) in siblings.enumerate() {
            while path.last().is_some_and(|(end, _, _)| *end == i) {
                path.pop();
            }
            while let Some(group) = groups.next_if(|group| group.leaves.start == i) {
                let (parent, inherited) = path
                    .last()
                    .map_or((base, &empty), |(_, scope, effective)| (scope, effective));
                let (scope, effective) =
                    allocations.extend(parent.clone(), inherited, group.keys, &mut named)?;
                path.push((group.leaves.end, scope, effective));
            }
            if let Some((_, scope, effective)) = path.last() {
                contexts.push(context.with_isolations_from(scope)?);
                remember(i, position, effective);
            } else {
                contexts.push(context);
                remember(i, position, &empty);
            }
        }
        Ok(contexts)
    }
}

fn resolve_contract(
    resolver: &dyn ProfileResolver,
    lane: IsolationLane,
    key: &str,
) -> Result<ContractKey> {
    Ok(match lane {
        IsolationLane::Local => {
            ContractKey::Local(Arc::from(key), resolver.local_contract_type(key)?)
        }
        IsolationLane::Event => ContractKey::Event(Arc::from(key), resolver.local_event_type(key)?),
        IsolationLane::Portable => ContractKey::Portable(Arc::from(key)),
    })
}

fn select(context: Context, contract: &ContractKey, allocation: &Allocation) -> Result<Context> {
    Ok(match (contract, allocation) {
        (ContractKey::Local(key, nominal), Allocation::Local(id)) => {
            context.isolate_local_type(*nominal, key, *id)?
        }
        (ContractKey::Event(key, nominal), Allocation::Local(id)) => {
            context.isolate_event_type(*nominal, key, *id)?
        }
        (ContractKey::Portable(key), Allocation::Portable(id)) => context.isolate(key, *id)?,
        _ => unreachable!("Profile allocates identities for their exact contract lane"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use rsi_meta::{
        ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, ResolvedFactory, Runtime,
        UpdateMode,
    };

    #[derive(Debug)]
    struct Capture(Arc<Mutex<Option<Context>>>);
    #[async_trait]
    impl PluginFactory for Capture {
        fn prepare(&self, value: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
            Ok(PreparedActivation::new(value.clone()))
        }
        async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
            *self.0.lock().unwrap() = Some(plan.context().clone());
            Ok(())
        }
    }
    #[derive(Debug)]
    struct Resolver;
    impl ProfileResolver for Resolver {
        fn resolve(&self, _: &rsi_meta::PluginId) -> Result<std::borrow::Cow<'_, ResolvedFactory>> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn allocation_lookup_reclaims_history_and_rejects_other_wrapper_generations() {
        let runtime = Runtime::default();
        let captured = Arc::new(Mutex::new(None));
        let factory = ResolvedFactory::linked(
            "capture",
            "one",
            UpdateMode::Replayable,
            Arc::new(Capture(captured.clone())),
        );
        let wrapper = runtime
            .root()
            .apply(factory, ConfigValue::Null)
            .await
            .unwrap();
        let base = captured.lock().unwrap().take().unwrap();
        assert!(Namespace::select(&runtime.root(), &BindingSnapshot::default()).is_err());
        let namespace = Namespace::select(&base, &BindingSnapshot::default()).unwrap();
        let snapshot = BindingSnapshot {
            namespace: Some(namespace.clone()),
            ..BindingSnapshot::default()
        };
        let bind = |owner: &Namespace, label: &str| {
            let spec = IsolationSpec::default().with_named(IsolationLane::Portable, "key", label);
            let keys = resolve_keys(&Resolver, "g", &spec).unwrap();
            owner
                .allocations()
                .extend(
                    base.clone(),
                    &EffectiveBindings::default(),
                    keys,
                    &mut Vec::new(),
                )
                .unwrap()
                .1
        };
        let kept = bind(&namespace, "kept");
        for index in 0..1000 {
            let current = Namespace::select(&base, &snapshot).unwrap();
            let temporary = bind(&current, &index.to_string());
            assert_eq!(current.allocations.lock().unwrap().keys.len(), 2);
            assert_ne!(temporary, kept);
        }
        drop(kept);
        assert!(namespace.allocations().keys.is_empty());
        wrapper
            .reconfigure(serde_json::json!({"next": true}))
            .await
            .unwrap();
        let next = captured.lock().unwrap().take().unwrap();
        assert_ne!(next.owner(), base.owner());
        assert!(Namespace::select(&next, &snapshot).is_err());
        drop((base, next));
        assert!(wrapper.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_clean());
    }
}
