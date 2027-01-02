//! Bounded extension reads retain the authoritative Session generation without a claim.

use super::*;
use futures_util::future::{BoxFuture, Shared, WeakShared};
use futures_util::stream::BoxStream;
use rsi_agent_composition_protocol::{SessionProjectionAdapter, SessionProjectionContext};
use rsi_agent_session_protocol::{DomainStateView, ProjectionCursor, SessionProjectionSnapshot};
use rsi_agent_turn_protocol::SessionProjections;

pub(super) const MAXIMUM_CAPTURES: usize = 16;

type Capture = BoxFuture<'static, TurnResult<SessionProjectionSnapshot>>;
pub(super) struct Flight {
    identity: Arc<()>,
    header: Arc<SessionHeader>,
    pin: Option<AgentCompositionPin>,
    minimum: ObservationCursor,
    capture: WeakShared<Capture>,
}
struct FlightCleanup {
    registry: Weak<Mutex<Vec<Flight>>>,
    identity: Arc<()>,
}
impl Drop for FlightCleanup {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            // Drop the pin outside the registry: generation cleanup is not ours to poll.
            let removed = {
                let mut entries = registry.lock().expect("projection flights");
                entries
                    .iter()
                    .position(|entry| Arc::ptr_eq(&entry.identity, &self.identity))
                    .map(|index| entries.swap_remove(index))
            };
            drop(removed);
        }
    }
}

#[allow(clippy::large_enum_variant)] // This transient stack transfer avoids a heap allocation for each resident projection lookup.
enum Selection {
    Resident(Arc<SessionHeader>, AgentCompositionPin),
    Loading(Arc<SessionLoad>),
    Cold,
}

enum ProjectionSource {
    Resident(Arc<SessionHeader>, AgentCompositionPin),
    Stored(rsi_agent_store_protocol::StoreRecentSession),
}

fn select_generation(inner: &KernelInner, session_id: &SessionId) -> TurnResult<Selection> {
    let state = lock_state(inner);
    if !state.accepting {
        return Err(TurnError::ShuttingDown);
    }
    if let Some(session) = state.sessions.get(session_id) {
        return Ok(Selection::Resident(
            session.header.clone(),
            session.composition.clone(),
        ));
    }
    if state.fresh_reservations.contains(session_id) {
        return Err(TurnError::Invalid(
            "projection selected an unpublished Session".into(),
        ));
    }
    Ok(state
        .loading_sessions
        .get(session_id)
        .map_or(Selection::Cold, |load| Selection::Loading(load.clone())))
}

#[async_trait]
impl SessionProjections for AgentKernel {
    fn activity_revision(&self) -> Option<rsi_agent_turn_protocol::ActivityRevision> {
        self.inner.session_changes.revision()
    }
    fn resident_activity(&self) -> TurnResult<rsi_agent_turn_protocol::ResidentActivityPage> {
        let state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        Ok(rsi_agent_turn_protocol::ResidentActivityPage {
            entries: state
                .sessions
                .iter()
                .take(64)
                .map(|(id, session)| rsi_agent_turn_protocol::ResidentActivity {
                    session: id.clone(),
                    root: (session.header.agent_root_id() != id)
                        .then(|| session.header.agent_root_id().clone()),
                    running: session.has_open_turn(),
                })
                .collect(),
            has_more: state.sessions.len() > 64,
        })
    }
    fn running_count(&self) -> usize {
        lock_state(&self.inner)
            .sessions
            .values()
            .filter(|session| session.has_open_turn())
            .count()
    }
    fn running_sessions(&self, sessions: &[SessionId]) -> TurnResult<BTreeSet<SessionId>> {
        let state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        Ok(sessions
            .iter()
            .filter(|id| {
                state
                    .sessions
                    .get(*id)
                    .is_some_and(SessionRuntime::has_open_turn)
            })
            .cloned()
            .collect())
    }
    fn resident_composition(
        &self,
        session_id: &SessionId,
    ) -> TurnResult<rsi_agent_turn_protocol::ResidentComposition> {
        use rsi_agent_turn_protocol::ResidentComposition;
        Ok(match select_generation(&self.inner, session_id)? {
            Selection::Resident(header, pin) => ResidentComposition::Resident {
                header,
                source_digest: pin.source_digest().into(),
                manifest: pin.manifest(),
            },
            Selection::Loading(_) => ResidentComposition::Loading,
            Selection::Cold => ResidentComposition::NotResident,
        })
    }
    fn watch_projection_changes(
        &self,
        session_id: &SessionId,
    ) -> TurnResult<rsi_agent_turn_protocol::SessionProjectionChanges> {
        self.watch_changes(
            self.inner.session_changes.session(session_id),
            notifications::SessionWatch::mark_seen,
        )
    }

    fn watch_edited_domain(&self, domain: &str) -> TurnResult<BoxStream<'static, ()>> {
        self.watch_changes(self.inner.session_changes.edited_domain(domain), |_| ())
    }

    fn watch_activity(&self) -> TurnResult<Option<BoxStream<'static, ()>>> {
        match self.watch_changes(self.inner.session_changes.directory(), |_| ()) {
            Err(TurnError::ObserverCapacity) => Ok(None),
            result => result.map(Some),
        }
    }

    async fn projection_snapshot(
        &self,
        session_id: &SessionId,
        observed: Option<ObservationCursor>,
    ) -> TurnResult<SessionProjectionSnapshot> {
        if self.inner.submission_admission.closed.is_cancelled() {
            return Err(TurnError::ShuttingDown);
        }
        rsi_counters::observe!(Budgets);
        let _admission = self
            .inner
            .projection_admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| TurnError::ProjectionCapacity)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        tokio::select! {
            biased;
            () = self.inner.submission_admission.closed.cancelled() => Err(TurnError::ShuttingDown),
            result = tokio::time::timeout_at(deadline, self.shared_projection(session_id, observed, deadline)) => result.map_err(|_| capture_timeout())?,
        }
    }
}

impl AgentKernel {
    fn watch_changes<T: Send + 'static>(
        &self,
        watch: notifications::SessionWatch,
        hint: fn(&mut notifications::SessionWatch) -> T,
    ) -> TurnResult<BoxStream<'static, T>> {
        let observer = ObserverLease::acquire(&self.inner, ObserverKind::Projection)?;
        let inner = Arc::downgrade(&self.inner);
        Ok(stream::unfold(
            (watch, inner, observer),
            move |(mut watch, owner, observer)| async move {
                let inner = owner.upgrade()?;
                tokio::select! {
                    () = inner.stop_worker.cancelled() => None,
                    () = watch.changed() => Some((hint(&mut watch), (watch, owner, observer))),
                }
            },
        )
        .boxed())
    }

    async fn shared_projection(
        &self,
        session: &SessionId,
        observed: Option<ObservationCursor>,
        deadline: tokio::time::Instant,
    ) -> TurnResult<SessionProjectionSnapshot> {
        let (header, pin, minimum) = match self.projection_selection(session).await? {
            ProjectionSource::Resident(header, pin) => {
                let minimum = if let Some(cut) = observed {
                    cut
                } else {
                    let cut = self
                        .inner
                        .store
                        .read_watermarks(session)
                        .await
                        .map_err(turn_store_error)?;
                    ObservationCursor {
                        fact_seq: cut.durable_fact_seq,
                        control_seq: cut.durable_control_seq,
                    }
                };
                (header, Some(pin), minimum)
            }
            ProjectionSource::Stored(row) => {
                let cut = observed.unwrap_or_default();
                (
                    Arc::new(row.header),
                    None,
                    ObservationCursor {
                        fact_seq: row.durable_fact_seq.max(cut.fact_seq),
                        control_seq: row.durable_control_seq.max(cut.control_seq),
                    },
                )
            }
        };
        let capture: Shared<Capture> = {
            let mut entries = self
                .inner
                .projection_flights
                .lock()
                .expect("projection flights");
            let existing = entries
                .iter()
                .find(|entry| {
                    entry.minimum == minimum
                        && rsi_counters::observe!(Verification, entry.header == header)
                        && match (&entry.pin, &pin) {
                            (Some(left), Some(right)) => {
                                rsi_counters::observe!(Verification, left.same_generation(right))
                            }
                            (None, None) => true,
                            _ => false,
                        }
                })
                .and_then(|entry| entry.capture.upgrade());
            if let Some(capture) = existing {
                capture
            } else {
                // Cancellation may release caller admission before its final cleanup locks
                // this registry. Bound those retiring entries as well as live captures.
                if rsi_counters::observe!(Budgets, entries.len() >= MAXIMUM_CAPTURES) {
                    return Err(TurnError::ProjectionCapacity);
                }
                let identity = Arc::new(());
                // Construct the guard outside the async body so an unpolled flight is cleaned too.
                let cleanup = FlightCleanup {
                    registry: Arc::downgrade(&self.inner.projection_flights),
                    identity: identity.clone(),
                };
                let kernel = self.clone();
                let capture_header = Arc::clone(&header);
                let capture_pin = pin.clone();
                let cancellation = self.inner.submission_admission.closed.child_token();
                let cancel = cancellation.clone().drop_guard();
                let capture = async move {
                    let _cancel = cancel;
                    let result = tokio::select! {
                        biased;
                        () = cancellation.cancelled() => Err(TurnError::ShuttingDown),
                        result = tokio::time::timeout_at(deadline, kernel.capture_projection(capture_header, capture_pin, minimum, cancellation.clone())) => result.map_err(|_| capture_timeout()).and_then(std::convert::identity),
                    };
                    // Remove before publishing Ready; outstanding waiters may retain Shared output.
                    drop(cleanup);
                    result
                }.boxed().shared();
                entries.push(Flight {
                    identity,
                    header,
                    pin,
                    minimum,
                    capture: capture.downgrade().expect("unpolled capture"),
                });
                capture
            }
        };
        let snapshot = capture.await?;
        let status = self.generation_status(session).await?;
        snapshot
            .with_generation_rebuilding(status.as_ref().is_some_and(|status| status.rebuilding))
            .with_generation_rejection(status.and_then(|status| status.rejection))
            .map_err(|error| TurnError::Invalid(error.to_string()))
    }

    pub(super) async fn projection_generation(
        &self,
        session_id: &SessionId,
    ) -> TurnResult<(Arc<SessionHeader>, AgentCompositionPin)> {
        loop {
            let header = match self.projection_selection(session_id).await? {
                ProjectionSource::Resident(header, pin) => return Ok((header, pin)),
                ProjectionSource::Stored(row) => Arc::new(row.header),
            };
            let prepared = async {
                let page = observation::read_domain_states_bounded(&self.inner, session_id, None)
                    .await
                    .map_err(turn_store_error)?;
                self.pin_projection_composition(&header, &page).await
            }
            .await;
            // Even failed cold resolution yields to a concurrently published resident pin.
            match select_generation(&self.inner, session_id)? {
                Selection::Resident(header, pin) => return Ok((header, pin)),
                Selection::Loading(load) => load.wait().await?,
                Selection::Cold => return Ok((header, prepared?)),
            }
        }
    }

    async fn pin_projection_composition(
        &self,
        header: &SessionHeader,
        page: &rsi_agent_store_protocol::StoreDomainStatePage,
    ) -> TurnResult<AgentCompositionPin> {
        let pin = self.pin_cold_composition(header, page).await?;
        // Read-only projections have no adoption step. Only declared owners interpret history.
        let domains = pin.domains();
        for state in &page.states {
            if domains.contains(state.snapshot.identity().id()) {
                domains
                    .validate_snapshot(&state.snapshot)
                    .map_err(|error| turn_composition_error(error.into()))?;
            }
        }
        Ok(pin)
    }

    async fn projection_selection(&self, session_id: &SessionId) -> TurnResult<ProjectionSource> {
        loop {
            match select_generation(&self.inner, session_id)? {
                Selection::Resident(header, pin) => {
                    return Ok(ProjectionSource::Resident(header, pin));
                }
                Selection::Loading(load) => {
                    load.wait().await?;
                    continue;
                }
                Selection::Cold => {}
            }
            let (row, _, _) = store_reads::read(
                &self.inner,
                session_id,
                MAXIMUM_SESSION_HEADER_BYTES,
                false,
                |store, id| async move { store.session_summary(&id).await },
            )
            .await
            .map_err(turn_store_error)?;
            match select_generation(&self.inner, session_id)? {
                Selection::Resident(header, pin) => {
                    return Ok(ProjectionSource::Resident(header, pin));
                }
                Selection::Loading(load) => {
                    load.wait().await?;
                }
                Selection::Cold if row.is_blank() => {
                    return Err(TurnError::SessionNotFound(session_id.to_string()));
                }
                Selection::Cold => return Ok(ProjectionSource::Stored(row)),
            }
        }
    }

    async fn capture_projection(
        &self,
        header: Arc<SessionHeader>,
        pin: Option<AgentCompositionPin>,
        minimum: ObservationCursor,
        cancellation: CancellationToken,
    ) -> TurnResult<SessionProjectionSnapshot> {
        let session_id = header.session_id();
        let page = observation::read_domain_states_bounded(&self.inner, session_id, None)
            .await
            .map_err(turn_store_error)?;
        if page.durable_fact_seq < minimum.fact_seq
            || page.durable_control_seq < minimum.control_seq
        {
            return Err(TurnError::Invalid(
                "projection capture precedes requested durable watermarks".into(),
            ));
        }
        let selection = &page
            .generation
            .as_ref()
            .ok_or_else(|| {
                TurnError::Invalid("Session projection has no executable selection".into())
            })?
            .selection;
        let pin = match pin {
            Some(pin) if rsi_counters::observe!(Verification, pin.selection() == selection) => pin,
            _ => {
                let prepared = self.pin_projection_composition(&header, &page).await;
                // Cold resolution can race a successful resume using an already retained pin.
                loop {
                    match select_generation(&self.inner, session_id)? {
                        Selection::Resident(_, pin)
                            if rsi_counters::observe!(
                                Verification,
                                pin.selection() == selection
                            ) =>
                        {
                            break pin;
                        }
                        Selection::Loading(load) if prepared.is_err() => {
                            load.wait().await?;
                        }
                        _ => break prepared?,
                    }
                }
            }
        };
        let context = SessionProjectionContext::new(
            header,
            ProjectionCursor::Durable {
                fact_seq: page.durable_fact_seq,
                control_seq: page.durable_control_seq,
            },
            page.states
                .into_iter()
                .map(|state| DomainStateView {
                    revision: state.head.revision,
                    snapshot: state.snapshot,
                })
                .collect(),
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
        SessionProjectionAdapter::new(pin)
            .snapshot(
                &context,
                &rsi_meta::Execution::native(tokio::runtime::Handle::current()),
                cancellation,
            )
            .await
            .map_err(|error| TurnError::Invalid(error.to_string()))?
            .with_import_origin(page.has_imported_exchange)
            .map_err(|error| TurnError::Invalid(error.to_string()))
    }
}

fn capture_timeout() -> TurnError {
    TurnError::Invalid("Session projection capture deadline elapsed".into())
}
