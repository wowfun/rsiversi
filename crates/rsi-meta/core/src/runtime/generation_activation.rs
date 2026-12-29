#![allow(clippy::wildcard_imports)] // This is the generation-activation ownership partition.

use super::*;

pub(super) struct Loading {
    generation: FiberGeneration,
    activation_lineage: CallId,
    activation_cancellation: CancellationToken,
    factory: RetainedFactory,
    config: Arc<RetainedConfig>,
    prepared_state: Option<crate::plugin::PreparedState>,
    issuer: Arc<AdmissionLease>,
    bindings: BTreeMap<ServiceKey, Arc<ProviderBinding>>,
    local_bindings: BTreeMap<TypeId, Arc<LocalBinding>>,
    transaction: EffectTxn,
}

impl Runtime {
    // Reconciliation still holds both guards from resolving the attempt.
    pub(super) fn install_loading(
        &self,
        fiber: &Fiber,
        state: MutexGuard<'_, RuntimeState>,
        mut data: MutexGuard<'_, FiberData>,
        bindings: BTreeMap<ServiceKey, Arc<ProviderBinding>>,
        local_bindings: BTreeMap<TypeId, Arc<LocalBinding>>,
    ) -> Result<Loading> {
        let owner = Owner {
            fiber: fiber.id,
            generation: self.next_generation_id()?,
        };
        let activation_lineage = self.next_call_id()?;
        let activation_cancellation = CancellationToken::new();
        let target_revision = data.target_revision;
        let prepared = data.attempt.as_mut().expect("resolved attempt");
        debug_assert_eq!(prepared.desired_revision, target_revision);
        debug_assert!(!prepared.consumed);
        prepared.consumed = true;
        let config = Arc::clone(&prepared.config);
        let prepared_state = prepared.state.take();
        let mut active = GenerationData {
            attempt_id: prepared.id,
            bindings,
            local_bindings,
            activation_cancellation: activation_cancellation.clone(),
            retirement: None,
            effects: BTreeMap::new(),
            effect_budget: Arc::default(),
            services: BTreeMap::new(),
            local_services: BTreeMap::new(),
            local_listeners: BTreeMap::new(),
            children: Vec::new(),
            retired_owned_report: CleanupReport::default(),
            registration_closed: None,
            cleanup_phase: None,
            lease: Arc::new(AdmissionLease::default()),
            published: false,
            target_revision,
        };
        let issuer = Arc::clone(&active.lease);
        let label = diagnostics::bound_owned(
            "plugin activation root".to_owned(),
            self.inner.limits.payloads.maximum_diagnostic_bytes,
        );
        let transaction = self
            .begin_admission()
            .and_then(|_admission| self.install_effect(owner, label, &mut active));
        let factory = data
            .factory
            .as_ref()
            .expect("registered Fiber retains its factory")
            .clone();
        let bindings = active.bindings.clone();
        let local_bindings = active.local_bindings.clone();
        data.generation = owner.generation;
        data.state = FiberState::Loading;
        data.active = Some(active);
        fiber.publish_snapshot(&data);
        // Even failed setup owns opaque state whose destructor can reenter.
        drop(data);
        drop(state);
        Ok(Loading {
            generation: owner.generation,
            activation_lineage,
            activation_cancellation,
            factory,
            config,
            prepared_state,
            issuer,
            bindings,
            local_bindings,
            transaction: transaction?,
        })
    }

    pub(super) async fn rollback_activation(&self, fiber: &Arc<Fiber>, error: MetaError) {
        let maximum = self.inner.limits.payloads.maximum_diagnostic_bytes;
        let error = diagnostics::bound_formatted(format_args!("{error}"), maximum);
        let cleanup = self.cleanup_generation(fiber).await;
        let message = if cleanup.is_clean() {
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
        fiber.set_state(FiberState::Failed(message));
    }

    pub(super) async fn activate_generation(
        &self,
        fiber: &Arc<Fiber>,
        loading: Result<Loading>,
    ) -> Result<()> {
        let Loading {
            generation,
            activation_lineage,
            activation_cancellation,
            factory,
            config,
            prepared_state,
            issuer,
            bindings,
            local_bindings,
            transaction: mut activation_transaction,
        } = loading?;
        let owner = Owner {
            fiber: fiber.id,
            generation,
        };
        // This oldest record belongs to the complete generation, not to the
        // activation stack frame. If plugin code unwinds, outer generation
        // rollback must dispose children and later effects before this root.
        activation_transaction.defer_drop_to_generation_rollback();
        let mut context = fiber.context(generation);
        context.install_activation_lineage(fiber.id, activation_lineage);
        context.setup_effect = Some(activation_transaction.setup_record());
        let inject = bindings
            .into_iter()
            .map(|(key, binding)| {
                self.mint_capability(&context, owner, Arc::clone(&issuer), binding)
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
                    local_bindings,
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
        if let Err(error) = result {
            activation_transaction.close_for_runtime_rollback();
            return Err(error);
        }
        self.publish_generation(fiber, owner, activation_transaction)
    }

    fn publish_generation(
        &self,
        fiber: &Arc<Fiber>,
        owner: Owner,
        activation_transaction: EffectTxn,
    ) -> Result<()> {
        let mut state = self.inner.state.lock().expect("runtime state poisoned");
        if let Some(reason) = self.inner.terminal.get() {
            return Err(MetaError::RuntimeTerminal(reason.clone()));
        }
        let mut data = fiber.data.lock().expect("fiber state poisoned");
        if fiber.disposal_started() || data.generation != owner.generation {
            return Err(owner.stale());
        }
        let FiberData {
            active,
            attempt,
            target_revision,
            ..
        } = &mut *data;
        let active = active.as_mut().ok_or_else(|| owner.stale())?;
        if active.target_revision != *target_revision
            || !attempt.as_ref().is_some_and(|attempt| {
                attempt.id == active.attempt_id
                    && attempt.desired_revision == *target_revision
                    && attempt.consumed
            })
        {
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
        self.start_reconciliation_requests(wake);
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
