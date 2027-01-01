#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use std::hash::Hash;

// The Fiber's isolation does not change across revisions. Compare identities
// before constructing scoped slots. Resolution still uses the new contracts.
fn replace_watchers<'a, T, K: Ord, S: Eq + Hash>(
    index: &mut HashMap<S, BTreeSet<FiberId>>,
    id: FiberId,
    previous: &'a [T],
    next: &'a [T],
    identity: impl Fn(&'a T) -> K,
    slot: impl Fn(K) -> S,
) {
    if previous
        .iter()
        .map(&identity)
        .eq(next.iter().map(&identity))
    {
        return;
    }
    let mut stale = previous.iter().map(&identity).collect::<BTreeSet<_>>();
    for key in next.iter().map(identity) {
        if !stale.remove(&key) {
            index.entry(slot(key)).or_default().insert(id);
        }
    }
    for key in stale {
        unwatch(index, slot(key), id);
    }
}

pub(super) fn unwatch<S: Eq + Hash>(
    index: &mut HashMap<S, BTreeSet<FiberId>>,
    slot: S,
    id: FiberId,
) {
    if let std::collections::hash_map::Entry::Occupied(mut entry) = index.entry(slot) {
        entry.get_mut().remove(&id);
        if entry.get().is_empty() {
            entry.remove();
        }
    }
}

impl FiberData {
    pub(super) fn replace_attempt(
        &mut self,
        state: &mut RuntimeState,
        fiber: &Fiber,
        next: PreparedAttempt,
    ) -> (Option<PreparedAttempt>, Option<Box<PreparedAttempt>>) {
        if self.active.is_some() {
            return (None, self.replacement.replace(Box::new(next)));
        }
        let previous = self.install_attempt(state, fiber, next);
        if matches!(self.state, FiberState::Failed(_)) {
            self.state = FiberState::Pending(PendingReport::default());
        }
        (Some(previous), self.replacement.take())
    }

    fn install_attempt(
        &mut self,
        state: &mut RuntimeState,
        fiber: &Fiber,
        next: PreparedAttempt,
    ) -> PreparedAttempt {
        let previous = self
            .attempt
            .as_mut()
            .expect("registered Fiber retains its prepared attempt");
        replace_watchers(
            &mut state.dependents,
            fiber.id,
            &previous.requirements,
            &next.requirements,
            |req| &req.key,
            |key| fiber.base_context.service_slot(key),
        );
        replace_watchers(
            &mut state.local_dependents,
            fiber.id,
            &previous.local_requirements,
            &next.local_requirements,
            |req| req.contract,
            |contract| fiber.base_context.local_slot(contract),
        );
        std::mem::replace(previous, next)
    }
}

enum Reconcile {
    Done,
    Activate(Result<generation_activation::Loading>),
    Prepare { replacing: bool },
    Reconfigure,
}

impl Runtime {
    pub(super) async fn reconcile_fiber(&self, fiber: &Arc<Fiber>) {
        let reconciliation = contain_panic_result(
            std::panic::AssertUnwindSafe(self.reconcile_fiber_inner(fiber))
                .catch_unwind()
                .await,
        );
        if reconciliation.is_err() {
            let cleanup = contain_panic_result(
                std::panic::AssertUnwindSafe(self.cleanup_generation(fiber))
                    .catch_unwind()
                    .await,
            );
            let maximum = self.inner.limits.payloads.maximum_diagnostic_bytes;
            let message = match cleanup {
                Ok(report) if report.is_clean() => "plugin activation panicked".to_owned(),
                Ok(report) => diagnostics::bound_formatted(
                    format_args!(
                        "plugin activation panicked; cleanup also failed: {:?}",
                        report.failures
                    ),
                    maximum,
                ),
                Err(_) => "plugin activation and cleanup panicked".to_owned(),
            };
            fiber.set_state(FiberState::Failed(diagnostics::bound_owned(
                message, maximum,
            )));
        }
    }

    async fn reconcile_fiber_inner(&self, fiber: &Arc<Fiber>) {
        loop {
            let action = self.next_reconciliation(fiber);
            let operation = match action {
                Reconcile::Done => return,
                Reconcile::Activate(loading) => {
                    let Err(error) = self.activate_generation(fiber, loading).await else {
                        return;
                    };
                    return self.rollback_activation(fiber, error).await;
                }
                Reconcile::Reconfigure => "reconfiguration",
                Reconcile::Prepare { replacing } => {
                    match self.refresh_consumed_attempt(fiber).await {
                        Ok(false) => return,
                        Ok(true) if !replacing => continue,
                        Ok(true) => "dependency retirement",
                        Err(error) if replacing => {
                            return self
                                .settle_replacement_preparation_failure(fiber, error)
                                .await;
                        }
                        Err(error) => return fiber.set_state(FiberState::Failed(error)),
                    }
                }
            };

            // The staged attempt owns its reservations before the old generation retires.
            let cleanup = self.cleanup_generation(fiber).await;
            if !cleanup.is_clean() {
                fiber.set_state(FiberState::Failed(diagnostics::bound_formatted(
                    format_args!("{operation} cleanup failed: {:?}", cleanup.failures),
                    self.inner.limits.payloads.maximum_diagnostic_bytes,
                )));
                return;
            }
        }
    }

    fn next_reconciliation(&self, fiber: &Arc<Fiber>) -> Reconcile {
        // Drop the old attempt after both guards, including on a pending result.
        let _retired;
        let mut state = self.inner.state.lock().expect("runtime state poisoned");
        let mut data = fiber.data.lock().expect("fiber state poisoned");
        if fiber.disposal_started() {
            return Reconcile::Done;
        }
        if let Some(active) = &data.active {
            return if active.target_revision != data.target_revision {
                Reconcile::Reconfigure
            } else if active.bindings_remain_active(&state) {
                Reconcile::Done
            } else {
                Reconcile::Prepare { replacing: true }
            };
        }
        if let Some(next) = data.replacement.take() {
            _retired = data.install_attempt(&mut state, fiber, *next);
        }
        let attempt = data
            .attempt
            .as_ref()
            .expect("registered Fiber retains its prepared attempt");
        if attempt.consumed {
            return Reconcile::Prepare { replacing: false };
        }
        let mut pending = PendingReportBuilder::new(&self.inner.limits.payloads);
        let (portable, local_bindings) = {
            let mut bindings = smallvec::SmallVec::<[&Arc<ProviderBinding>; 4]>::new();
            for requirement in &attempt.requirements {
                let slot = fiber.base_context.service_slot(&requirement.key);
                let supply = state.providers.get(&slot);
                if let Some(binding) =
                    pending.portable(requirement, slot.isolation, supply, slot.key)
                {
                    bindings.push(binding);
                }
            }
            let mut selected = smallvec::SmallVec::<[&Arc<LocalBinding>; 4]>::new();
            for requirement in &attempt.local_requirements {
                let slot = fiber.base_context.local_slot(requirement.contract);
                if let Some(binding) = pending.local(
                    requirement,
                    slot.isolation,
                    state.local_providers.get(&slot),
                ) {
                    selected.push(binding);
                }
            }
            let report = pending.finish();
            if report.total_reasons != 0 {
                fiber.set_state_locked(&mut data, FiberState::Pending(report));
                return Reconcile::Done;
            }
            bindings.sort_unstable_by(|a, b| a.slot.key.cmp(&b.slot.key));
            let portable = (!bindings.is_empty()).then(|| PortableBindings {
                issuer: Arc::default(),
                injected: bindings.into_iter().cloned().collect(),
            });
            (portable, LocalBindings::selected(&mut selected))
        };
        Reconcile::Activate(self.install_loading(fiber, state, data, portable, local_bindings))
    }

    pub(super) async fn refresh_consumed_attempt(
        &self,
        fiber: &Arc<Fiber>,
    ) -> std::result::Result<bool, String> {
        let (factory, desired, desired_revision, previous_id) = {
            let data = fiber.data.lock().expect("fiber state poisoned");
            let Some(previous) = data.attempt.as_ref() else {
                return Ok(false);
            };
            let desired = data
                .desired
                .as_ref()
                .expect("registered Fiber retains its desired configuration");
            (
                data.factory
                    .as_ref()
                    .expect("registered Fiber retains its factory")
                    .clone(),
                Arc::clone(&desired.value),
                desired.revision,
                previous.id,
            )
        };
        let runtime = self.clone();
        let prepared = self
            .yield_reconciliation_slot(async move {
                let (admission, reservations) = runtime.wait_for_attempt_preparation().await?;
                Ok::<_, MetaError>(
                    runtime
                        .execution()
                        .clone()
                        .prepare(move || {
                            runtime.prepare_retained_attempt_admitted(
                                &factory,
                                &desired,
                                desired_revision,
                                admission,
                                reservations,
                            )
                        })
                        .await,
                )
            })
            .await;
        let prepared = match prepared {
            Ok(Ok(Ok(prepared))) => prepared,
            Err(error) | Ok(Ok(Err(error))) => {
                return Err(diagnostics::bound_formatted(
                    format_args!("plugin preparation failed: {error}"),
                    self.inner.limits.payloads.maximum_diagnostic_bytes,
                ));
            }
            Ok(Err(error)) => {
                return Err(diagnostics::bound_formatted(
                    format_args!("plugin preparation task failed: {error}"),
                    self.inner.limits.payloads.maximum_diagnostic_bytes,
                ));
            }
        };
        let retired = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let mut data = fiber.data.lock().expect("fiber state poisoned");
            let current = data
                .attempt
                .as_ref()
                .expect("registered Fiber retains its prepared attempt");
            if fiber.disposal_started()
                || current.id != previous_id
                || data
                    .desired
                    .as_ref()
                    .is_none_or(|desired| desired.revision != desired_revision)
            {
                return Ok(false);
            }
            let retired = data.replace_attempt(&mut state, fiber, prepared);
            if data.active.is_none() {
                fiber.publish_snapshot(&data);
            }
            retired
        };
        drop(retired);
        Ok(true)
    }

    async fn settle_replacement_preparation_failure(
        &self,
        fiber: &Arc<Fiber>,
        preparation_error: String,
    ) {
        let active_binding_is_still_current = {
            let state = self.inner.state.lock().expect("runtime state poisoned");
            let data = fiber.data.lock().expect("fiber state poisoned");
            data.active
                .as_ref()
                .is_some_and(|active| active.bindings_remain_active(&state))
        };
        if active_binding_is_still_current {
            // A registry race can make a refresh attempt obsolete while the
            // already-published generation is still authoritative. Keep that
            // generation Active; a later registry intent can retry freshly.
            return;
        }

        let cleanup = self.cleanup_generation(fiber).await;
        let error = if cleanup.is_clean() {
            preparation_error
        } else {
            diagnostics::bound_formatted(
                format_args!(
                    "{preparation_error}; dependency retirement cleanup also failed: {:?}",
                    cleanup.failures
                ),
                self.inner.limits.payloads.maximum_diagnostic_bytes,
            )
        };
        fiber.set_state(FiberState::Failed(error));
    }
}
