use super::*;
use rsi_agent_turn_protocol::{FinalizationResult, MAXIMUM_TURN_FINALIZERS};
use rsi_meta::{
    RegistrationContext, RegistrationId, RegistrationOrderSnapshot, RegistrationPosition,
    RuntimeIdentity,
};

type Snapshot = Arc<[Arc<Entry>]>;

#[derive(Default)]
pub(super) struct Registry {
    pub(super) runtime: Option<RuntimeIdentity>,
    entries: BTreeMap<RegistrationId, Arc<Entry>>,
    snapshot: Option<(RegistrationOrderSnapshot, Snapshot)>,
}

struct Entry {
    name: String,
    finalizer: Arc<dyn TurnFinalizer>,
    position: RegistrationPosition,
}

impl Registry {
    fn snapshot(&mut self) -> FinalizationResult<Snapshot> {
        if let Some((order, snapshot)) = &self.snapshot
            && order.is_current()
            && snapshot.iter().all(|entry| entry.position.is_admitting())
        {
            return Ok(snapshot.clone());
        }
        let entries: Vec<_> = self
            .entries
            .values()
            .filter(|entry| entry.position.is_admitting())
            .cloned()
            .collect();
        let positions: Vec<_> = entries.iter().map(|entry| entry.position.clone()).collect();
        let order = RegistrationOrderSnapshot::capture(&positions).map_err(invalid)?;
        let mut ranked: Vec<_> = entries.into_iter().zip(order.ranks()).collect();
        ranked.sort_by(|left, right| left.1.cmp(right.1));
        let entries: Snapshot = ranked.into_iter().map(|(entry, _)| entry).collect();
        let entries = self
            .snapshot
            .as_ref()
            .filter(|(_, previous)| {
                previous.len() == entries.len()
                    && previous
                        .iter()
                        .zip(entries.iter())
                        .all(|(left, right)| Arc::ptr_eq(left, right))
            })
            .map_or(entries.clone(), |(_, previous)| previous.clone());
        self.snapshot = Some((order, entries.clone()));
        Ok(entries)
    }

    fn admit(&mut self, runtime: &RuntimeIdentity, name: &str) -> rsi_meta::Result<()> {
        if self.runtime.as_ref().is_some_and(|bound| bound != runtime) {
            return Err(MetaError::InvalidInput(
                "finalizer belongs to another Runtime".into(),
            ));
        }
        if self.entries.values().any(|other| other.name == name) {
            return Err(MetaError::InvalidInput(format!(
                "turn finalizer `{name}` is already registered",
            )));
        }
        if self.entries.len() >= MAXIMUM_TURN_FINALIZERS {
            return Err(MetaError::CapacityExhausted {
                resource: "turn finalizers",
            });
        }
        self.runtime.get_or_insert_with(|| runtime.clone());
        self.snapshot = None;
        Ok(())
    }
}

fn invalid(error: impl fmt::Display) -> TurnFinalizationError {
    TurnFinalizationError::Invalid(error.to_string())
}

fn remove(inner: &Weak<KernelInner>, runtime: &RuntimeIdentity, id: RegistrationId) {
    if let Some(inner) = inner.upgrade() {
        let removed = {
            let mut state = lock_state(&inner);
            let registry = &mut state.finalizers;
            if registry.runtime.as_ref() != Some(runtime) {
                return;
            }
            registry
                .entries
                .remove(&id)
                .map(|entry| (entry, registry.snapshot.take()))
        };
        // A hook's destructor may run plugin code. Release Kernel state first.
        drop(removed);
    }
}

#[async_trait]
impl TurnFinalization for AgentKernel {
    fn register(
        &self,
        context: &RegistrationContext,
        name: String,
        finalizer: Arc<dyn TurnFinalizer>,
    ) -> FinalizationResult<TurnFinalizerLease> {
        validate_identifier("turn finalizer", &name).map_err(invalid)?;
        let inner = Arc::downgrade(&self.inner);
        let runtime = context.runtime_identity().clone();
        let ((), lease) = context
            .register(
                "withdraw turn finalizer",
                move |registration| {
                    remove(&inner, &runtime, registration);
                    Ok(())
                },
                |position| {
                    let mut state = lock_state(&self.inner);
                    if !state.accepting {
                        return Err(MetaError::InvalidInput("Kernel is shutting down".into()));
                    }
                    let registry = &mut state.finalizers;
                    registry.admit(context.runtime_identity(), &name)?;
                    registry.entries.insert(
                        position.id(),
                        Arc::new(Entry {
                            name,
                            finalizer,
                            position,
                        }),
                    );
                    Ok(())
                },
            )
            .map_err(invalid)?;
        Ok(TurnFinalizerLease::from_registration(lease))
    }

    async fn finalize(
        &self,
        context: &TurnFinalizationContext,
    ) -> FinalizationResult<TurnFinalizationReport> {
        let finalizers = lock_state(&self.inner).finalizers.snapshot()?;
        let results = futures_util::future::join_all(finalizers.iter().map(|entry| async move {
            std::panic::AssertUnwindSafe(entry.finalizer.finalize(context))
                .catch_unwind()
                .await
        }))
        .await;
        if results
            .iter()
            .any(|result| matches!(result, Ok(Err(TurnFinalizationError::OutcomeUnknown))))
        {
            return Err(TurnFinalizationError::OutcomeUnknown);
        }
        for (entry, result) in finalizers.iter().zip(&results) {
            match result {
                Ok(Err(error)) => return Err(error.clone()),
                Err(_) => {
                    return Err(TurnFinalizationError::Failed {
                        code: "turn.finalizer_panic".into(),
                        message: format!("turn finalizer `{}` panicked", entry.name),
                    });
                }
                Ok(Ok(_)) => {}
            }
        }
        for result in results {
            if let Ok(Ok(report)) = result
                && let Some(blocker) = report.completion_blocker()
            {
                return Ok(TurnFinalizationReport::blocked(blocker.clone()));
            }
        }
        Ok(TurnFinalizationReport::complete())
    }
}
