#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

#[derive(Clone, Copy)]
enum LocalKey {
    Contract(TypeId),
    Event(TypeId),
}

impl Context {
    pub(crate) fn ensure_same_authority(&self, other: &Self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if !Arc::ptr_eq(&self.runtime.inner, &other.runtime.inner) {
            return Err(MetaError::CapabilityFromDifferentRuntime);
        }
        if self.owner != other.owner {
            return Err(MetaError::StaleCapability);
        }
        Ok(())
    }

    /// Returns the retained Runtime that owns this scope.
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// Returns the owning Fiber generation, or `None` for a root Context.
    pub fn owner(&self) -> Option<(FiberId, FiberGeneration)> {
        self.owner.map(|owner| (owner.fiber, owner.generation))
    }

    /// Observes this exact owner's admission closure, before calls and effects drain.
    ///
    /// A root Context observes Runtime admission. Capturing from a stale generation
    /// fails. The observer retains no Runtime or admission lease and cannot cancel
    /// the owner; adapters still join their work through ordinary owned cleanup.
    pub fn retirement_observer(&self) -> Result<crate::CancellationObserver> {
        let Some(owner) = self.owner else {
            return Ok(crate::CancellationObserver::new(
                self.runtime.inner.terminal_cancellation.clone(),
            ));
        };
        let state = self
            .runtime
            .inner
            .state
            .lock()
            .expect("runtime state poisoned");
        let (_, mut data) = owner.live_in(&state.fibers)?;
        let active = data.active.as_mut().expect("live owner has a generation");
        let token = active.retirement.get_or_insert_with(CancellationToken::new);
        Ok(crate::CancellationObserver::new(token.clone()))
    }

    /// Returns the currently visible safe-Rust Local object, if any.
    ///
    /// This point-in-time lookup does not create a managed dependency edge.
    /// An escaped `Arc` continues to name that ordinary Rust value after its
    /// supply is withdrawn.
    pub fn lookup_local<C: LocalContract>(&self) -> Option<Arc<C::Service>> {
        self.runtime.lookup_local::<C>(self)
    }

    /// Supplies one generation-owned safe-Rust Local object directly.
    pub fn provide_local<C: LocalContract>(
        &self,
        service: Arc<C::Service>,
    ) -> Result<LocalSupplyHandle> {
        self.runtime.provide_local::<C>(self, service)
    }

    /// Shares an existing isolation selection within this exact parent generation.
    /// The child position, setup effect and Portable call trace stay with the receiver.
    pub fn with_isolations_from(mut self, source: &Self) -> Result<Self> {
        self.ensure_same_authority(source)?;
        self.scope.isolation.clone_from(&source.scope.isolation);
        self.scope
            .local_isolation
            .clone_from(&source.scope.local_isolation);
        self.scope
            .event_isolation
            .clone_from(&source.scope.event_isolation);
        self.scope.retained.clone_from(&source.scope.retained);
        Ok(self)
    }

    /// Consumes this value and selects an explicit isolation for one Local contract.
    pub fn isolate_local<C: LocalContract>(self, isolation: LocalIsolationId) -> Result<Self> {
        self.isolate_local_type(TypeId::of::<C>(), C::KEY, isolation)
    }

    /// Selects an explicit isolation for one resolver-validated Local type.
    ///
    /// Generic Hosts use this after mapping `catalog_key` to its frozen nominal
    /// [`TypeId`]. The Runtime derives accounting from that exact key. Product plugins should prefer
    /// [`Self::isolate_local`].
    pub fn isolate_local_type(
        self,
        contract: TypeId,
        catalog_key: &str,
        isolation: LocalIsolationId,
    ) -> Result<Self> {
        self.select_local(LocalKey::Contract(contract), catalog_key, Some(isolation))
            .map(|(context, _)| context)
    }

    /// Consumes this value and selects a newly allocated Local isolation identity.
    pub fn isolate_local_fresh<C: LocalContract>(self) -> Result<(Self, LocalIsolationId)> {
        self.isolate_local_type_fresh(TypeId::of::<C>(), C::KEY)
    }

    /// Allocates and selects an isolation for one resolver-validated Local type.
    pub fn isolate_local_type_fresh(
        self,
        contract: TypeId,
        catalog_key: &str,
    ) -> Result<(Self, LocalIsolationId)> {
        self.select_local(LocalKey::Contract(contract), catalog_key, None)
    }

    /// Consumes this value and selects an explicit isolation for one typed Local event.
    pub fn isolate_event<E: LocalEvent>(self, isolation: LocalIsolationId) -> Result<Self> {
        self.isolate_event_type(TypeId::of::<E>(), E::KEY, isolation)
    }

    /// Selects an explicit isolation for one resolver-validated Local event type.
    /// The Runtime derives accounting from the exact resolver-owned `catalog_key`.
    pub fn isolate_event_type(
        self,
        event: TypeId,
        catalog_key: &str,
        isolation: LocalIsolationId,
    ) -> Result<Self> {
        self.select_local(LocalKey::Event(event), catalog_key, Some(isolation))
            .map(|(context, _)| context)
    }

    /// Consumes this value and selects a newly allocated typed-event isolation.
    pub fn isolate_event_fresh<E: LocalEvent>(self) -> Result<(Self, LocalIsolationId)> {
        self.isolate_event_type_fresh(TypeId::of::<E>(), E::KEY)
    }

    /// Allocates and selects an isolation for one resolver-validated event type.
    pub fn isolate_event_type_fresh(
        self,
        event: TypeId,
        catalog_key: &str,
    ) -> Result<(Self, LocalIsolationId)> {
        self.select_local(LocalKey::Event(event), catalog_key, None)
    }

    /// Selects fresh isolations for a resolver's frozen Local catalog.
    ///
    /// Both maps must identify each marker by its registered key. One admission
    /// covers the contracts followed by the events, each in key order. Every
    /// selection uses the Runtime's identifier, entry and byte limits.
    pub fn isolate_local_catalog(
        mut self,
        contracts: &BTreeMap<&str, TypeId>,
        events: &BTreeMap<&str, TypeId>,
    ) -> Result<Self> {
        let admission = self.runtime.begin_admission()?;
        let mut previous = self
            .runtime
            .reserve_local_isolations(contracts.len() + events.len())?;
        for (lane, catalog) in [
            (&mut self.scope.local_isolation, contracts),
            (&mut self.scope.event_isolation, events),
        ] {
            if catalog.is_empty() {
                continue;
            }
            let lane = Arc::make_mut(lane.get_or_insert_with(Arc::default));
            let limits = &self.runtime.inner.limits;
            for (&key, &marker) in catalog {
                limits.payloads.check_identifier("isolation", key.len())?;
                let entry = lane.entry(marker);
                if matches!(entry, std::collections::btree_map::Entry::Vacant(_)) {
                    self.scope
                        .retained
                        .charge::<LocalIsolationId>(key.len(), limits)?;
                }
                previous += 1;
                entry.insert_entry(LocalIsolationId(previous));
            }
        }
        drop(admission);
        Ok(self)
    }

    fn select_local(
        mut self,
        key: LocalKey,
        catalog_key: &str,
        isolation: Option<LocalIsolationId>,
    ) -> Result<(Self, LocalIsolationId)> {
        let admission = self.runtime.begin_admission()?;
        let isolation = match isolation {
            Some(id) => id,
            None => self.runtime.next_local_isolation_id()?,
        };
        let (lane, marker) = match key {
            LocalKey::Contract(contract) => (&mut self.scope.local_isolation, contract),
            LocalKey::Event(event) => (&mut self.scope.event_isolation, event),
        };
        self.scope.retained.select(
            lane,
            &marker,
            isolation,
            catalog_key.len(),
            &self.runtime.inner.limits,
        )?;
        drop(admission);
        Ok((self, isolation))
    }

    /// Registers one effect-owned synchronous [`crate::Emit`] listener.
    pub fn on_emit<E, H>(
        &self,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent<Mode = crate::Emit>,
        H: crate::EmitEventHandler<E>,
    {
        self.validate_local_event_key::<E>()?;
        let handler: Arc<dyn crate::EmitEventHandler<E>> = handler;
        self.runtime
            .add_local_listener::<E, _>(self, handler, options)
    }

    /// Registers one effect-owned panic-contained synchronous [`crate::ContainedEmit`] listener.
    pub fn on_contained_emit<E, H>(
        &self,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent<Mode = crate::ContainedEmit>,
        H: crate::ContainedEmitEventHandler<E>,
    {
        self.validate_local_event_key::<E>()?;
        let handler: Arc<dyn crate::ContainedEmitEventHandler<E>> = handler;
        self.runtime
            .add_local_listener::<E, _>(self, handler, options)
    }

    /// Registers one effect-owned asynchronous [`crate::Parallel`] listener.
    pub fn on_parallel<E, H>(
        &self,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent<Mode = crate::Parallel>,
        H: crate::ParallelEventHandler<E>,
    {
        self.validate_local_event_key::<E>()?;
        let handler: Arc<dyn crate::ParallelEventHandler<E>> = handler;
        self.runtime
            .add_local_listener::<E, _>(self, handler, options)
    }

    /// Registers one effect-owned asynchronous [`crate::Serial`] listener.
    pub fn on_serial<E, H>(
        &self,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent<Mode = crate::Serial>,
        H: crate::SerialEventHandler<E>,
    {
        self.validate_local_event_key::<E>()?;
        let handler: Arc<dyn crate::SerialEventHandler<E>> = handler;
        self.runtime
            .add_local_listener::<E, _>(self, handler, options)
    }

    /// Registers one effect-owned synchronous [`crate::Bail`] listener.
    pub fn on_bail<E, H>(
        &self,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent<Mode = crate::Bail>,
        H: crate::BailEventHandler<E>,
    {
        self.validate_local_event_key::<E>()?;
        let handler: Arc<dyn crate::BailEventHandler<E>> = handler;
        self.runtime
            .add_local_listener::<E, _>(self, handler, options)
    }

    /// Registers one effect-owned synchronous [`crate::Waterfall`] middleware.
    pub fn on_waterfall<E, H>(
        &self,
        handler: Arc<H>,
        options: LocalEventOptions,
    ) -> Result<LocalEventHandle>
    where
        E: LocalEvent<Mode = crate::Waterfall>,
        H: crate::WaterfallEventHandler<E>,
    {
        self.validate_local_event_key::<E>()?;
        let handler: Arc<dyn crate::WaterfallEventHandler<E>> = handler;
        self.runtime
            .add_local_listener::<E, _>(self, handler, options)
    }

    /// Dispatches one typed Local event using the mode fixed by its marker.
    pub fn dispatch_local<E: LocalEvent>(
        &self,
        value: E::Value,
    ) -> Result<<E::Mode as LocalEventMode<E>>::Dispatch> {
        let snapshot = self.runtime.snapshot_local_event::<E>(self)?;
        Ok(E::Mode::dispatch(snapshot, value))
    }

    fn validate_local_event_key<E: LocalEvent>(&self) -> Result<()> {
        self.runtime
            .inner
            .limits
            .payloads
            .check_identifier("Local event", E::KEY.len())
    }

    /// Consumes this value and selects an explicit isolation for one service.
    ///
    /// Unbranched scope chains mutate their uniquely owned map in place; a
    /// cloned sibling causes copy-on-write and remains unchanged.
    pub fn isolate(self, service: impl AsRef<str>, isolation: IsolationId) -> Result<Self> {
        self.select_service(service, Some(isolation))
            .map(|(context, _)| context)
    }

    /// Consumes this value and selects a newly allocated isolation identity.
    pub fn isolate_fresh(self, service: impl AsRef<str>) -> Result<(Self, IsolationId)> {
        self.select_service(service, None)
    }

    fn select_service(
        mut self,
        service: impl AsRef<str>,
        isolation: Option<IsolationId>,
    ) -> Result<(Self, IsolationId)> {
        let admission = self.runtime.begin_admission()?;
        let isolation = match isolation {
            Some(id) => id,
            None => self.runtime.next_isolation_id()?,
        };
        let service = service.as_ref();
        self.scope.retained.select(
            &mut self.scope.isolation,
            service,
            isolation,
            service.len(),
            &self.runtime.inner.limits,
        )?;
        drop(admission);
        Ok((self, isolation))
    }

    /// Prepares and applies a factory as a child of this Context.
    ///
    /// Owned work uses the Runtime's explicit execution dependency. One absolute
    /// transition deadline includes preparation and convergence. Timeout or
    /// caller cancellation cannot stop blocking work or Runtime-owned rollback.
    pub fn apply(
        &self,
        factory: ResolvedFactory,
        config: ConfigValue,
    ) -> impl std::future::Future<Output = Result<FiberHandle>> + '_ {
        let config = configuration::OwnedJsonValue::new(config);
        async move {
            let maximum_diagnostic_bytes =
                self.runtime.inner.limits.payloads.maximum_diagnostic_bytes;
            let runtime = self.runtime.clone();
            let preparation = runtime.begin_plugin_preparation()?;
            let (identity, update_mode, implementation) = factory.into_parts();
            let factory = RetainedFactory::new(implementation);
            let deadline = self
                .runtime
                .inner
                .execution
                .deadline_after(self.runtime.inner.limits.deadlines.transition);
            let preparation = self.runtime.yield_reconciliation_slot(async move {
                runtime
                    .execution()
                    .clone()
                    .prepare(move || {
                        runtime.prepare_admitted(
                            identity,
                            update_mode,
                            factory,
                            config,
                            preparation,
                        )
                    })
                    .await
                    .map_err(|error| {
                        MetaError::Activation(super::diagnostics::bound_formatted(
                            format_args!("plugin preparation task failed: {error}"),
                            maximum_diagnostic_bytes,
                        ))
                    })?
                    .map_err(|error| {
                        super::diagnostics::bound_error(error, maximum_diagnostic_bytes)
                    })
            });
            let prepared = deadline
                .timeout(std::pin::pin!(preparation))
                .await
                .map_err(|_| MetaError::Timeout("plugin transition"))??;
            let registration = self.runtime.apply_prepared(self, prepared);
            PendingApplyOwnership::finish(&deadline, std::pin::pin!(registration)).await
        }
    }

    /// Applies an already validated and normalized preparation proof.
    ///
    /// Owned work uses the Runtime's explicit execution dependency. Its absolute
    /// transition deadline drops only the waiter; an inserted unacknowledged
    /// Fiber remains Runtime-owned through disposal.
    pub async fn apply_prepared(&self, prepared: PreparedPlugin) -> Result<FiberHandle> {
        let prepared = prepared.for_runtime(&self.runtime)?;
        let deadline = self
            .runtime
            .inner
            .execution
            .deadline_after(self.runtime.inner.limits.deadlines.transition);
        let registration = self.runtime.apply_prepared(self, prepared);
        PendingApplyOwnership::finish(&deadline, std::pin::pin!(registration)).await
    }

    /// Begins one wrapper-first effect transaction on the owning generation.
    ///
    /// The wrapper is owned by the generation before this method returns.
    /// Fiber retirement waits for an open transaction to commit, abort, or be
    /// dropped before it runs the transaction's reverse-ordered cleanups.
    pub fn begin_effect(&self, label: impl Into<Cow<'static, str>>) -> Result<EffectTxn> {
        let owner = self.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot own an effect".to_owned())
        })?;
        if self
            .setup_effect
            .as_ref()
            .is_some_and(|setup| setup.is_open())
        {
            return Err(MetaError::InvalidInput(
                "activation setup already owns the open effect transaction".to_owned(),
            ));
        }
        let label = label.into();
        self.runtime.validate_effect_label(&label)?;
        self.runtime.begin_effect(owner, label)
    }

    /// Registers one reverse-ordered cleanup effect on the owning generation.
    ///
    /// Setup appends to the activation transaction. An Active owner installs
    /// the committed cleanup directly. Use [`Self::begin_effect`] for setup
    /// that can fail or yield.
    pub fn defer(&self, label: impl Into<Cow<'static, str>>, cleanup: Cleanup) -> Result<()> {
        let label = label.into();
        if let Some(setup) = &self.setup_effect
            && setup.is_open()
        {
            return setup.defer(&self.runtime, label, cleanup);
        }
        let owner = self.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot own an effect".to_owned())
        })?;
        self.runtime.validate_effect_label(&label)?;
        let _admission = self.runtime.begin_admission()?;
        self.runtime.defer_active(
            owner,
            label,
            effects::EffectCleanup::Callback(None, cleanup),
        )?;
        Ok(())
    }

    /// Dynamically supplies one endpoint from the owning generation.
    ///
    /// A Loading supply immediately occupies its isolated slot and is visible
    /// to its own Context, but external injection observes it only after the
    /// provider generation becomes Active. The returned handle can withdraw
    /// only this exact non-repeating supply.
    pub fn provide(
        &self,
        key: impl AsRef<str>,
        contract: impl AsRef<str>,
        version: ContractVersion,
        endpoint: Arc<dyn ServiceEndpoint>,
    ) -> Result<SupplyHandle> {
        let (supply, _) = self.runtime.provide(
            self,
            key.as_ref(),
            contract.as_ref(),
            version,
            endpoint,
            false,
        )?;
        Ok(supply)
    }

    /// Dynamically supplies one endpoint and captures its self-visible authority.
    ///
    /// Capability admission completes before the supply can occupy its slot. If
    /// capture fails, no supply is registered and no withdrawal handle is
    /// required.
    pub fn provide_and_capture(
        &self,
        key: impl AsRef<str>,
        contract: impl AsRef<str>,
        version: ContractVersion,
        endpoint: Arc<dyn ServiceEndpoint>,
    ) -> Result<(SupplyHandle, Capability)> {
        let (supply, capability) = self.runtime.provide(
            self,
            key.as_ref(),
            contract.as_ref(),
            version,
            endpoint,
            true,
        )?;
        Ok((supply, capability.expect("capture returns a capability")))
    }

    /// Captures the exact service binding resolved for the owning generation.
    pub fn service(&self, key: impl AsRef<str>) -> Result<Capability> {
        let key = key.as_ref();
        self.runtime
            .inner
            .limits
            .payloads
            .check_identifier("service", key.len())?;
        self.runtime.service(self, key)
    }
}

struct Reconfiguration(Arc<Fiber>);

impl Drop for Reconfiguration {
    fn drop(&mut self) {
        self.0.reconfiguring.store(false, Ordering::Release);
    }
}

impl FiberHandle {
    /// Returns the stable Runtime-local Fiber identity.
    pub fn id(&self) -> FiberId {
        self.fiber.id
    }

    /// Returns the Fiber's current observable state.
    pub fn snapshot(&self) -> FiberSnapshot {
        self.fiber.snapshot()
    }

    /// Subscribes to later Fiber snapshots.
    pub fn subscribe(&self) -> watch::Receiver<FiberSnapshot> {
        self.fiber.watch.subscribe()
    }

    /// Waits until the Fiber is not loading or unloading.
    ///
    /// Owned work uses the Runtime's explicit execution dependency.
    pub async fn wait_settled(&self) -> FiberSnapshot {
        let mut receiver = self.subscribe();
        receiver
            .wait_for(|snapshot| !snapshot.state.is_transitioning())
            .await
            .expect("the Fiber handle retains its snapshot sender")
            .clone()
    }

    /// Waits for an active generation, terminal Fiber state, or cancellation.
    ///
    /// Owned work uses the Runtime's explicit execution dependency.
    pub async fn wait_active(&self, cancellation: &CancellationToken) -> Result<FiberSnapshot> {
        let mut receiver = self.subscribe();
        loop {
            {
                let snapshot = receiver.borrow_and_update();
                match &snapshot.state {
                    FiberState::Active => return Ok(snapshot.clone()),
                    FiberState::Failed(error) => {
                        return Err(MetaError::Activation(error.clone()));
                    }
                    FiberState::Disposed => {
                        return Err(MetaError::FiberDisposed { fiber: self.id() });
                    }
                    FiberState::Pending(_) | FiberState::Loading | FiberState::Unloading => {}
                }
            }
            tokio::select! {
                () = cancellation.cancelled() => return Err(MetaError::Cancelled),
                changed = receiver.changed() => changed.expect("the Fiber handle retains its snapshot sender"),
            }
        }
    }

    /// Replaces retained configuration and converges one serialized generation.
    ///
    /// Owned work uses the Runtime's explicit execution dependency. One absolute
    /// transition deadline includes normalization and convergence. Once
    /// admitted, timeout or caller cancellation detaches only the waiter.
    #[allow(clippy::too_many_lines)] // The returned future owns serialized preparation, installation, and convergence.
    pub fn reconfigure(
        &self,
        config: ConfigValue,
    ) -> impl std::future::Future<Output = Result<FiberSnapshot>> + '_ {
        let config = configuration::OwnedJsonValue::new(config);
        async move {
            let deadline = self
                .runtime
                .inner
                .execution
                .deadline_after(self.runtime.inner.limits.deadlines.transition);
            let maximum_diagnostic_bytes =
                self.runtime.inner.limits.payloads.maximum_diagnostic_bytes;
            let (claim, factory, desired_revision) = {
                let fiber = &self.fiber;
                let data = fiber.data.lock().expect("fiber state poisoned");
                if fiber.disposal_started() {
                    return Err(MetaError::FiberDisposed { fiber: fiber.id });
                }
                rsi_counters::observe!(Locking);
                if fiber.reconfiguring.swap(true, Ordering::Acquire) {
                    return Err(MetaError::Busy {
                        operation: "plugin reconfiguration",
                    });
                }
                let claim = Reconfiguration(Arc::clone(fiber));
                let revision = data
                    .desired
                    .as_ref()
                    .expect("registered Fiber retains its desired configuration")
                    .revision
                    .checked_add(1)
                    .ok_or(MetaError::CapacityExhausted {
                        resource: "desired configuration revisions",
                    })?;
                (
                    claim,
                    data.factory
                        .as_ref()
                        .expect("registered Fiber retains its factory")
                        .clone(),
                    revision,
                )
            };
            let preparation = self.runtime.begin_preparation()?;
            let runtime = self.runtime.clone();
            let operation = self.runtime.execution().spawn(async move {
                let fiber = &claim.0;
                let preparing_runtime = runtime.clone();
                let (desired, attempt) = runtime
                    .execution()
                    .prepare(move || {
                        preparing_runtime.prepare_attempt_admitted(
                            &factory,
                            config,
                            desired_revision,
                            preparation,
                        )
                    })
                    .await
                    .map_err(|error| {
                        MetaError::InvalidConfig(super::diagnostics::bound_formatted(
                            format_args!("validation task failed: {error}"),
                            maximum_diagnostic_bytes,
                        ))
                    })?
                    .map_err(|error| {
                        super::diagnostics::bound_error(error, maximum_diagnostic_bytes)
                    })?;
                let (retired, ticket, action) = {
                    let mut state = runtime.inner.state.lock().expect("runtime state poisoned");
                    let mut data = fiber.data.lock().expect("fiber state poisoned");
                    if fiber.disposal_started() {
                        return Err(MetaError::FiberDisposed { fiber: fiber.id });
                    }
                    data.target_revision = desired.revision;
                    let retired_desired = data.desired.replace(desired);
                    let retired_attempts = if data.active.is_some() {
                        (None, data.replacement.replace(attempt))
                    } else {
                        let previous = data
                            .attempt
                            .replace(attempt)
                            .expect("registered Fiber retains its prepared attempt");
                        Runtime::replace_dependent_requirements(
                            &mut state,
                            fiber,
                            &previous,
                            data.attempt
                                .as_ref()
                                .expect("replacement attempt was installed"),
                        );
                        (Some(previous), data.replacement.take())
                    };
                    if matches!(data.state, FiberState::Failed(_)) && data.active.is_none() {
                        data.state = FiberState::Pending(PendingReport::default());
                    }
                    fiber.publish_snapshot(&data);
                    let (ticket, action) = state.queue_reconfiguration(fiber.id, &data);
                    ((retired_desired, retired_attempts), ticket, action)
                };
                drop(retired);
                runtime.start_reconciliation_requests(action);
                Ok(ticket
                    .await
                    .expect("an admitted replacement receives its transition result"))
            });
            deadline
                .timeout(operation)
                .await
                .map_err(|_| MetaError::Timeout("plugin transition"))?
                .map_err(|error| {
                    MetaError::Activation(super::diagnostics::bound_formatted(
                        format_args!("reconfiguration task failed: {error}"),
                        maximum_diagnostic_bytes,
                    ))
                })?
                .map_err(|error| super::diagnostics::bound_error(error, maximum_diagnostic_bytes))
        }
    }

    /// Joins idempotent child/effect teardown and returns every cleanup failure.
    ///
    /// Owned work uses the Runtime's explicit execution dependency. Once initiated,
    /// disposal remains Runtime-owned if this future is dropped.
    pub async fn dispose(&self) -> CleanupReport {
        self.runtime.dispose_fiber_instance(&self.fiber).await
    }
}

impl fmt::Debug for FiberHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FiberHandle")
            .field("snapshot", &self.snapshot())
            .finish()
    }
}

impl Fiber {
    pub(super) fn context(&self, generation: FiberGeneration) -> Context {
        Context {
            runtime: Runtime {
                inner: self.runtime.upgrade().expect("runtime outlives fibers"),
            },
            owner: Some(Owner {
                fiber: self.id,
                generation,
            }),
            setup_effect: None,
            child_position: None,
            scope: self.base_context.clone(),
        }
    }

    pub(super) fn snapshot(&self) -> FiberSnapshot {
        self.data
            .lock()
            .expect("fiber state poisoned")
            .snapshot(self.id)
    }

    pub(super) fn set_state(&self, state: FiberState) {
        let mut data = self.data.lock().expect("fiber state poisoned");
        self.set_state_locked(&mut data, state);
    }

    pub(super) fn set_state_locked(&self, data: &mut FiberData, state: FiberState) {
        if data.state != state {
            data.state = state;
            self.publish_snapshot(data);
        }
    }

    pub(super) fn publish_snapshot(&self, data: &FiberData) {
        // Clone and retire diagnostics outside the watch's write guard.
        let mut state = data.state.clone();
        self.watch.send_modify(|snapshot| {
            snapshot.generation = data.generation;
            std::mem::swap(&mut snapshot.state, &mut state);
        });
        if let Some(runtime) = self.runtime.upgrade() {
            runtime
                .revision
                .send_modify(|revision| *revision = revision.saturating_add(1));
        }
        if let Some(notify) = &self.notify {
            notify.notify_one();
        }
    }
}

impl FiberData {
    pub(super) fn snapshot(&self, id: FiberId) -> FiberSnapshot {
        FiberSnapshot {
            id,
            generation: self.generation,
            factory: self.identity.clone(),
            update_mode: self.update_mode,
            state: self.state.clone(),
        }
    }
}
