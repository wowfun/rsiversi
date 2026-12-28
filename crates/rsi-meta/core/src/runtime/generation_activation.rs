#![allow(clippy::wildcard_imports)] // This is the generation-activation ownership partition.

use super::*;

impl Runtime {
    #[allow(clippy::too_many_lines)] // Activation, rollback, and publication are one generation transaction.
    pub(super) async fn activate_generation(&self, fiber: &Arc<Fiber>, resolved: ResolvedBindings) {
        let ResolvedBindings {
            attempt: resolved_attempt,
            bindings,
            local_bindings,
        } = resolved;
        let generation = match self.next_generation_id() {
            Ok(generation) => generation,
            Err(error) => {
                fiber.set_state(FiberState::Failed(diagnostics::bound_formatted(
                    format_args!("{error}"),
                    self.inner.limits.payloads.maximum_diagnostic_bytes,
                )));
                return;
            }
        };
        let activation_lineage = match self.next_call_id() {
            Ok(lineage) => lineage,
            Err(error) => {
                fiber.set_state(FiberState::Failed(diagnostics::bound_formatted(
                    format_args!("{error}"),
                    self.inner.limits.payloads.maximum_diagnostic_bytes,
                )));
                return;
            }
        };
        let activation_cancellation = CancellationToken::new();
        let resolved_bindings = bindings.clone();
        let resolved_local_bindings = local_bindings.clone();
        let owner = Owner {
            fiber: fiber.id,
            generation,
        };
        let activation_label = diagnostics::bound_owned(
            "plugin activation root".to_owned(),
            self.inner.limits.payloads.maximum_diagnostic_bytes,
        );
        let installed = {
            let state = self.inner.state.lock().expect("runtime state poisoned");
            if Self::bindings_remain_active(&state, fiber, &bindings, &local_bindings) {
                let mut data = fiber.data.lock().expect("fiber state poisoned");
                let current_attempt = data.attempt.as_ref().map(AttemptStamp::from);
                if resolved_attempt.permits_loading_install(
                    current_attempt,
                    data.target_revision,
                    data.disposed,
                    fiber.disposal_requested.is_cancelled(),
                ) {
                    let target_revision = data.target_revision;
                    let prepared = data
                        .attempt
                        .as_mut()
                        .expect("registered Fiber retains its prepared attempt");
                    debug_assert_eq!(prepared.desired_revision, target_revision);
                    debug_assert!(!prepared.consumed, "one attempt may activate only once");
                    prepared.consumed = true;
                    let attempt_id = prepared.id;
                    let prepared_state = prepared.state.take();
                    data.generation = generation;
                    data.state = FiberState::Loading;
                    let mut active = GenerationData {
                        generation,
                        attempt_id,
                        bindings,
                        local_bindings,
                        activation_cancellation: activation_cancellation.clone(),
                        effects: BTreeMap::new(),
                        effect_budget: Arc::new(GenerationBudget::new(
                            self.inner.limits.topology.maximum_effects_per_fiber,
                        )),
                        effect_transaction_budget: Arc::new(GenerationBudget::new(
                            self.inner
                                .limits
                                .topology
                                .maximum_effect_transactions_per_fiber,
                        )),
                        services: BTreeMap::new(),
                        local_services: BTreeMap::new(),
                        local_listeners: BTreeMap::new(),
                        children: Vec::new(),
                        retired_owned_report: CleanupReport::default(),
                        cleanup: Arc::default(),
                        cleanup_phase: None,
                        capabilities: GenerationCapabilitySet::new(),
                        lease: Arc::new(AdmissionLease::default()),
                        published: false,
                        target_revision,
                    };
                    let capabilities = Arc::clone(&active.capabilities);
                    let activation = self.begin_admission().and_then(|_admission| {
                        self.install_effect(owner, activation_label, &mut active)
                    });
                    data.active = Some(active);
                    fiber.publish_snapshot(&data);
                    Some((
                        data.factory
                            .as_ref()
                            .expect("registered Fiber retains its factory")
                            .clone(),
                        Arc::clone(
                            &data
                                .attempt
                                .as_ref()
                                .expect("registered Fiber retains its prepared attempt")
                                .config,
                        ),
                        prepared_state,
                        capabilities,
                        data.target_revision,
                        activation,
                    ))
                } else {
                    None
                }
            } else {
                None
            }
        };
        let Some((factory, config, prepared_state, capabilities, target_revision, activation)) =
            installed
        else {
            // A provider, attempt, desired revision, or disposal state changed
            // after resolution but before Loading had a cancellation token to
            // fence it. Coalesce a fresh pass explicitly; installation must
            // never rely on notification timing alone.
            self.retry_reconciliation(fiber.id);
            return;
        };
        let mut activation_transaction = match activation {
            Ok(transaction) => transaction,
            Err(error) => {
                let cleanup = self.rollback_loading(fiber).await;
                let error = if cleanup.is_clean() {
                    diagnostics::bound_formatted(
                        format_args!("activation transaction failed: {error}"),
                        self.inner.limits.payloads.maximum_diagnostic_bytes,
                    )
                } else {
                    diagnostics::bound_formatted(
                        format_args!(
                            "activation transaction failed: {error}; rollback failed: {:?}",
                            cleanup.failures
                        ),
                        self.inner.limits.payloads.maximum_diagnostic_bytes,
                    )
                };
                fiber.set_state(FiberState::Failed(error));
                return;
            }
        };
        // This oldest record belongs to the complete generation, not to the
        // activation stack frame. If plugin code unwinds, outer generation
        // rollback must dispose children and later effects before this root.
        activation_transaction.defer_drop_to_generation_rollback();
        let mut context = fiber.context(generation);
        context.install_activation_lineage(fiber.id, activation_lineage);
        context.setup_effect = Some(activation_transaction.setup_record());
        let inject = resolved_bindings
            .into_iter()
            .map(|(key, binding)| {
                self.mint_capability(&context, owner, &capabilities, binding)
                    .map(|capability| (key, capability))
            })
            .collect::<Result<BTreeMap<_, _>>>();
        // Plugin code may synchronously await another scheduler-backed
        // operation through a service or a spawned task. It owns no registry
        // mutation while awaiting, so transfer the slot until its result is
        // ready and reacquire before publication or rollback.
        let result = match inject {
            Ok(inject) => {
                let plan = ActivationPlan::new(
                    context,
                    Arc::clone(&config.value),
                    inject,
                    resolved_local_bindings,
                    prepared_state,
                );
                let deadline = self
                    .inner
                    .execution
                    .deadline_after(self.inner.limits.deadlines.transition);
                self.yield_reconciliation_slot(
                    activation_driver::ActivationDriver {
                        factory: &factory,
                        plan,
                        apply_cancellation: &fiber.apply_cancellation,
                        generation_cancellation: &activation_cancellation,
                        deadline,
                    }
                    .run(),
                )
                .await
            }
            Err(error) => {
                drop_catching_unwind(prepared_state);
                Err(error)
            }
        };
        // Keep the normalized-configuration reservation alive through plugin
        // future and opaque-state destruction.
        drop(config);
        drop(factory);
        let maximum = self.inner.limits.payloads.maximum_diagnostic_bytes;
        let activation_error = match result {
            Ok(()) => None,
            Err(error) => Some(diagnostics::bound_formatted(
                format_args!("{error}"),
                maximum,
            )),
        };
        if let Some(error) = activation_error {
            // Close setup without starting an independent cleanup driver.
            // Generation rollback owns the one reverse-ordered transaction and
            // its complete report.
            activation_transaction.close_for_runtime_rollback();
            let cleanup = self.rollback_loading(fiber).await;
            let error = if cleanup.is_clean() {
                error
            } else {
                diagnostics::bound_formatted(
                    format_args!(
                        "{error}; activation rollback failed: {:?}",
                        cleanup.failures
                    ),
                    maximum,
                )
            };
            fiber.set_state(FiberState::Failed(error));
            return;
        }

        if let Err(error) =
            self.publish_generation(fiber, generation, target_revision, activation_transaction)
        {
            let cleanup = self.rollback_loading(fiber).await;
            let error = if cleanup.is_clean() {
                diagnostics::bound_formatted(format_args!("{error}"), maximum)
            } else {
                diagnostics::bound_formatted(
                    format_args!(
                        "{error}; publication rollback failed: {:?}",
                        cleanup.failures
                    ),
                    maximum,
                )
            };
            fiber.set_state(FiberState::Failed(error));
        }
    }

    fn publish_generation(
        &self,
        fiber: &Arc<Fiber>,
        generation: FiberGeneration,
        target_revision: u64,
        activation_transaction: EffectTxn,
    ) -> Result<()> {
        let mut state = self.inner.state.lock().expect("runtime state poisoned");
        if let Some(reason) = self.inner.terminal.get() {
            return Err(MetaError::RuntimeTerminal(reason.clone()));
        }
        let mut data = fiber.data.lock().expect("fiber state poisoned");
        let owner = Owner {
            fiber: fiber.id,
            generation,
        };
        if data.disposed
            || fiber.disposal_requested.is_cancelled()
            || data.generation != generation
            || data.target_revision != target_revision
        {
            return Err(owner.stale());
        }
        let FiberData {
            active, attempt, ..
        } = &mut *data;
        let active = active.as_mut().ok_or_else(|| owner.stale())?;
        if !attempt.as_ref().is_some_and(|attempt| {
            attempt.id == active.attempt_id
                && attempt.desired_revision == target_revision
                && attempt.consumed
        }) {
            return Err(owner.stale());
        }
        if active.activation_cancellation.is_cancelled() {
            return Err(MetaError::Cancelled);
        }
        if !Self::bindings_remain_active(&state, fiber, &active.bindings, &active.local_bindings) {
            return Err(owner.stale());
        }
        activation_transaction.commit_setup(active)?;
        Self::activate_loading_supplies(&mut state, active, owner)?;
        active.published = true;
        let wake = Self::request_appearances_locked(
            &mut state,
            active.services.keys(),
            active.local_services.keys(),
            Some(fiber.id),
        );
        data.state = FiberState::Active;
        fiber.publish_snapshot(&data);
        drop(data);
        drop(state);
        if let Some(spawn) = wake {
            self.start_reconciliation_requests(spawn);
        }
        Ok(())
    }

    fn activate_loading_supplies(
        state: &mut RuntimeState,
        active: &GenerationData,
        owner: Owner,
    ) -> Result<()> {
        // Check the entire generation before exposing either lane.
        for (slot, service) in &active.services {
            if !state.providers.get(slot).is_some_and(|entry| {
                entry.visibility == SupplyVisibility::Loading
                    && Arc::ptr_eq(&entry.binding, &service.binding)
            }) {
                return Err(owner.stale());
            }
        }
        for (slot, service) in &active.local_services {
            if !state.local_providers.get(slot).is_some_and(|entry| {
                entry.visibility == SupplyVisibility::Loading
                    && Arc::ptr_eq(&entry.binding, &service.binding)
            }) {
                return Err(owner.stale());
            }
        }
        for slot in active.services.keys() {
            state
                .providers
                .get_mut(slot)
                .expect("checked under registry lock")
                .visibility = SupplyVisibility::Active;
        }
        for slot in active.local_services.keys() {
            state
                .local_providers
                .get_mut(slot)
                .expect("checked under registry lock")
                .visibility = SupplyVisibility::Active;
        }
        Ok(())
    }

    pub(super) fn bindings_remain_active(
        state: &RuntimeState,
        fiber: &Fiber,
        bindings: &BTreeMap<ServiceKey, Arc<ProviderBinding>>,
        local_bindings: &BTreeMap<TypeId, Arc<LocalBinding>>,
    ) -> bool {
        let portable = bindings.iter().all(|(key, binding)| {
            let slot = fiber.base_context.service_slot(key);
            state.providers.get(&slot).is_some_and(|entry| {
                entry.visibility == SupplyVisibility::Active && Arc::ptr_eq(&entry.binding, binding)
            })
        });
        portable
            && local_bindings.iter().all(|(contract, binding)| {
                let slot = fiber.base_context.local_slot(*contract);
                state.local_providers.get(&slot).is_some_and(|entry| {
                    entry.visibility == SupplyVisibility::Active
                        && Arc::ptr_eq(&entry.binding, binding)
                })
            })
    }
}

#[cfg(test)]
mod loading_install_tests {
    use super::*;

    #[test]
    fn loading_install_requires_the_exact_live_resolved_attempt() {
        let resolved = AttemptStamp {
            id: 7,
            desired_revision: 11,
            consumed: false,
        };
        assert!(resolved.permits_loading_install(Some(resolved), 11, false, false));

        for rejected in [
            resolved.permits_loading_install(None, 11, false, false),
            resolved.permits_loading_install(
                Some(AttemptStamp {
                    id: 8,
                    desired_revision: 11,
                    consumed: false,
                }),
                11,
                false,
                false,
            ),
            resolved.permits_loading_install(
                Some(AttemptStamp {
                    id: 7,
                    desired_revision: 12,
                    consumed: false,
                }),
                11,
                false,
                false,
            ),
            resolved.permits_loading_install(Some(resolved), 12, false, false),
            resolved.permits_loading_install(Some(resolved), 11, true, false),
            resolved.permits_loading_install(Some(resolved), 11, false, true),
            resolved.permits_loading_install(
                Some(AttemptStamp {
                    consumed: true,
                    ..resolved
                }),
                11,
                false,
                false,
            ),
        ] {
            assert!(!rejected);
        }
    }
}
