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

enum Reconcile {
    Done,
    Activate(ResolvedBindings),
    Pending(PendingReport),
    Prepare,
    Promote,
    ReplaceBindings,
    Reconfigure,
}

impl Runtime {
    pub(super) fn reconcile_fiber(&self, fiber: Arc<Fiber>) -> BoxFuture<'static, ()> {
        let runtime = self.clone();
        Box::pin(async move {
            let reconciliation = contain_panic_result(
                std::panic::AssertUnwindSafe(runtime.reconcile_fiber_inner(&fiber))
                    .catch_unwind()
                    .await,
            );
            if reconciliation.is_err() {
                let published = fiber
                    .data
                    .lock()
                    .expect("fiber state poisoned")
                    .active
                    .as_ref()
                    .is_some_and(|active| active.published);
                let cleanup = contain_panic_result(if published {
                    std::panic::AssertUnwindSafe(runtime.unload_generation(&fiber))
                        .catch_unwind()
                        .await
                } else {
                    std::panic::AssertUnwindSafe(runtime.rollback_loading(&fiber))
                        .catch_unwind()
                        .await
                });
                let maximum = runtime.inner.limits.payloads.maximum_diagnostic_bytes;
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
        })
    }

    async fn reconcile_fiber_inner(&self, fiber: &Arc<Fiber>) {
        loop {
            let operation = match self.next_reconciliation(fiber) {
                Reconcile::Done => return,
                Reconcile::Pending(reasons) => {
                    return fiber.set_state(FiberState::Pending(reasons));
                }
                Reconcile::Activate(bindings) => {
                    return self.activate_generation(fiber, bindings).await;
                }
                Reconcile::Promote => {
                    self.promote_replacement_attempt(fiber);
                    continue;
                }
                Reconcile::Reconfigure => "reconfiguration",
                action @ (Reconcile::Prepare | Reconcile::ReplaceBindings) => {
                    let replacing = matches!(action, Reconcile::ReplaceBindings);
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
            let cleanup = self.unload_generation(fiber).await;
            if !cleanup.is_clean() {
                fiber.set_state(FiberState::Failed(diagnostics::bound_formatted(
                    format_args!("{operation} cleanup failed: {:?}", cleanup.failures),
                    self.inner.limits.payloads.maximum_diagnostic_bytes,
                )));
                return;
            }
            self.promote_replacement_attempt(fiber);
        }
    }

    fn next_reconciliation(&self, fiber: &Fiber) -> Reconcile {
        let state = self.inner.state.lock().expect("runtime state poisoned");
        let data = fiber.data.lock().expect("fiber state poisoned");
        if fiber.disposal_started() {
            return Reconcile::Done;
        }
        if let Some(active) = &data.active {
            return if active.target_revision != data.target_revision {
                Reconcile::Reconfigure
            } else if Self::bindings_remain_active(
                &state,
                fiber,
                &active.bindings,
                &active.local_bindings,
            ) {
                Reconcile::Done
            } else {
                Reconcile::ReplaceBindings
            };
        }
        if data.replacement.is_some() {
            // Cancellation can retire a Loading generation before promotion.
            return Reconcile::Promote;
        }
        let attempt = data
            .attempt
            .as_ref()
            .expect("registered Fiber retains its prepared attempt");
        if attempt.consumed {
            return Reconcile::Prepare;
        }
        self.resolve_bindings(&state, fiber, attempt)
    }

    fn resolve_bindings(
        &self,
        state: &RuntimeState,
        fiber: &Fiber,
        attempt: &PreparedAttempt,
    ) -> Reconcile {
        let mut pending = PendingReportBuilder::new(&self.inner.limits.payloads);
        let mut bindings = BTreeMap::new();
        for requirement in attempt.requirements.iter() {
            let slot = fiber.base_context.service_slot(&requirement.key);
            let Some(entry) = state
                .providers
                .get(&slot)
                .filter(|entry| entry.visibility == SupplyVisibility::Active)
            else {
                pending.push_with(1, slot.key.as_str().len(), || {
                    PendingReason::MissingService {
                        service: slot.key,
                        isolation: slot.isolation,
                    }
                });
                continue;
            };
            let binding = &entry.binding;
            if binding.contract != requirement.contract || binding.version != requirement.version {
                let retained_bytes = slot
                    .key
                    .as_str()
                    .len()
                    .saturating_add(requirement.contract.as_str().len())
                    .saturating_add(binding.contract.as_str().len());
                pending.push_with(1, retained_bytes, || PendingReason::ContractMismatch {
                    service: slot.key,
                    expected: requirement.contract.clone(),
                    expected_version: requirement.version,
                    actual: binding.contract.clone(),
                    actual_version: binding.version,
                });
                continue;
            }
            bindings.insert(slot.key, Arc::clone(binding));
        }
        let mut local_bindings = BTreeMap::new();
        for requirement in attempt.local_requirements.iter() {
            let slot = fiber.base_context.local_slot(requirement.contract);
            let Some(entry) = state
                .local_providers
                .get(&slot)
                .filter(|entry| entry.visibility == SupplyVisibility::Active)
            else {
                pending.push_with(1, requirement.key.as_str().len(), || {
                    PendingReason::MissingLocal {
                        contract: requirement.key.clone(),
                        isolation: slot.isolation,
                    }
                });
                continue;
            };
            local_bindings.insert(requirement.contract, Arc::clone(&entry.binding));
        }
        if pending.total_reasons() != 0 {
            return Reconcile::Pending(pending.finish());
        }
        Reconcile::Activate(ResolvedBindings {
            attempt: AttemptStamp::from(attempt),
            bindings,
            local_bindings,
        })
    }

    pub(super) fn replace_dependent_requirements(
        state: &mut RuntimeState,
        fiber: &Fiber,
        previous: &PreparedAttempt,
        next: &PreparedAttempt,
    ) {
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
    }

    pub(super) fn promote_replacement_attempt(&self, fiber: &Fiber) {
        let previous = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let mut data = fiber.data.lock().expect("fiber state poisoned");
            let Some(next) = data.replacement.take() else {
                return;
            };
            let previous = data
                .attempt
                .replace(next)
                .expect("registered Fiber retains its current prepared attempt");
            Runtime::replace_dependent_requirements(
                &mut state,
                fiber,
                &previous,
                data.attempt
                    .as_ref()
                    .expect("replacement attempt was promoted"),
            );
            previous
        };
        drop(previous);
    }

    #[allow(clippy::too_many_lines)] // Admission, blocking preparation, and fenced installation are one attempt transaction.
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
        let mut incoming = Some(prepared);
        let (accepted, retired) = {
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
                (false, incoming.take())
            } else if data.active.is_some() {
                let previous = data.replacement.replace(
                    incoming
                        .take()
                        .expect("fresh attempt is installed at most once"),
                );
                (true, previous)
            } else {
                let previous = data
                    .attempt
                    .replace(
                        incoming
                            .take()
                            .expect("fresh attempt is installed at most once"),
                    )
                    .expect("registered Fiber retains its previous attempt");
                Runtime::replace_dependent_requirements(
                    &mut state,
                    fiber,
                    &previous,
                    data.attempt.as_ref().expect("fresh attempt was installed"),
                );
                if matches!(data.state, FiberState::Failed(_)) {
                    data.state = FiberState::Pending(PendingReport::default());
                }
                fiber.publish_snapshot(&data);
                (true, Some(previous))
            }
        };
        drop(retired);
        Ok(accepted)
    }

    async fn settle_replacement_preparation_failure(
        &self,
        fiber: &Arc<Fiber>,
        preparation_error: String,
    ) {
        let active_binding_is_still_current = {
            let state = self.inner.state.lock().expect("runtime state poisoned");
            let data = fiber.data.lock().expect("fiber state poisoned");
            data.active.as_ref().is_some_and(|active| {
                Self::bindings_remain_active(
                    &state,
                    fiber,
                    &active.bindings,
                    &active.local_bindings,
                )
            })
        };
        if active_binding_is_still_current {
            // A registry race can make a refresh attempt obsolete while the
            // already-published generation is still authoritative. Keep that
            // generation Active; a later registry intent can retry freshly.
            return;
        }

        let cleanup = self.unload_generation(fiber).await;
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
