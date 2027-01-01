use crate::{
    Item, Observe, UiBinding,
    state::{Presentation, Session, State, Ticket, key, name, scope},
    ui_error,
};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use rsi_api_protocol::{
    ApiContext, ApiError, ApiMessage, ApiOutput, ApiResponseCapacity, ApiStream, ByteBudget, Result,
};
use rsi_counters::Mutex;
use std::sync::{Arc, OnceLock, atomic::Ordering};
use tokio::sync::{Notify, OwnedSemaphorePermit, watch};
use tokio_util::task::task_tracker::TaskTrackerToken;

impl State {
    pub fn observe(
        self: &Arc<Self>,
        context: ApiContext,
        request: Observe,
        capacity: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        name(&request.application)?;
        if request.selections.is_empty() || request.selections.len() > 16 {
            return Err(ApiError::Capacity);
        }
        for selection in &request.selections {
            scope(&selection.scope)?;
            name(&selection.bundle)?;
            name(&selection.surface)?;
        }
        let ApiResponseCapacity::Subscription { budget, maximum } = capacity else {
            return Err(ApiError::Unavailable);
        };
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Capacity)?;
        let session = Arc::new(Session {
            selections: request.selections.iter().map(|_| OnceLock::new()).collect(),
            stop: self.stop.child_token(),
        });
        let key = key(&context.origin, &request.application)?;
        {
            let mut sessions = self.sessions.lock().expect("UI applications poisoned");
            if self.stop.is_cancelled() {
                return Err(ApiError::ShuttingDown);
            }
            if sessions
                .get(&key)
                .and_then(std::sync::Weak::upgrade)
                .is_some()
            {
                return Err(ApiError::Capacity);
            }
            sessions.insert(key.clone(), Arc::downgrade(&session));
        }
        let owner = Owner(Some(Observation {
            state: self.clone(),
            session,
            key,
            bindings: Vec::with_capacity(request.selections.len()),
            _slot: slot,
            _token: self.tasks.token(),
        }));
        Ok(ApiOutput::Stream(ApiStream::new(
            owner.stream(context, request, budget, maximum),
        )))
    }
}

struct Selection<'a> {
    index: usize,
    presentation: &'a Presentation,
    status: watch::Receiver<rsi_ui::PresentationStatus>,
}
impl Selection<'_> {
    async fn changed(mut self) -> Result<Self> {
        tokio::select! {
            biased;
            () = self.presentation.settled.notified() => {}
            result = self.status.changed() => result.map_err(|_| ApiError::Unavailable)?,
        }
        // Settlement and publication can be pending together.
        if self.status.borrow_and_update().stopped {
            return Err(ApiError::Unavailable);
        }
        Ok(self)
    }

    fn delivery(&self, budget: &ByteBudget, maximum: usize) -> Result<Option<ApiMessage>> {
        let snapshot = self
            .presentation
            .lease
            .snapshot()
            .map_err(|error| ui_error(&error))?
            .ok_or(ApiError::Unavailable)?;
        let mut shown = self
            .presentation
            .displayed
            .lock()
            .expect("UI ticket poisoned");
        if shown.revision == snapshot.revision()
            && matches!(
                shown.ticket,
                Ticket::Available(_) | Ticket::Busy { announced: true }
            )
        {
            return Ok(None);
        }
        let revision = snapshot.revision();
        let ticket = match shown.ticket {
            Ticket::Busy { .. } => Ticket::Busy { announced: true },
            _ => Ticket::Available(rsi_ui::fresh_identity("input").map_err(ApiError::Backend)?),
        };
        let json = Item::encode(budget, maximum, self.index, snapshot, ticket.value())?;
        shown.revision = revision;
        shown.ticket = ticket;
        Ok(Some(ApiMessage { json, binary: None }))
    }
}

// The API driver polls this source only after reserving its one handoff slot.
// Target cleanup must outlive cancellation even during partial binding.
struct Observation {
    state: Arc<State>,
    session: Arc<Session>,
    key: crate::state::Key,
    bindings: Vec<UiBinding>,
    _slot: OwnedSemaphorePermit,
    _token: TaskTrackerToken,
}
impl Observation {
    async fn bind(&mut self, context: ApiContext, request: Observe) -> Result<()> {
        for (slot, selection) in self.session.selections.iter().zip(request.selections) {
            let binding = self
                .state
                .binder
                .bind(
                    context.origin.clone(),
                    selection.scope,
                    &selection.bundle,
                    &selection.surface,
                    self.session.stop.clone(),
                )
                .await?;
            // Retain each acquired owner before the next fallible operation.
            self.bindings.push(binding);
            let binding = self.bindings.last().expect("binding just inserted");
            let lease = binding
                .ui
                .present_named(&binding.target, &selection.bundle, &selection.surface)
                .map_err(|error| ui_error(&error))?;
            // Store the lease before awaiting its source, so cancellation joins it.
            let presentation = slot.get_or_init(|| Presentation {
                lease,
                displayed: Mutex::default(),
                settled: Notify::new(),
            });
            presentation
                .lease
                .ready()
                .await
                .map_err(|error| ui_error(&error))?;
        }
        Ok(())
    }

    async fn close(self) -> Result<()> {
        let mut result = Ok(());
        for presentation in self.session.presentations() {
            if let Err(error) = presentation.lease.close().await {
                result = Err(ui_error(&error));
            }
        }
        for binding in self.bindings {
            if let Err(error) = binding.close().await {
                result = Err(error);
            }
        }
        if result.is_err() {
            self.state.failed.store(true, Ordering::Release);
        }
        self.state
            .sessions
            .lock()
            .expect("UI applications poisoned")
            .remove(&self.key);
        result
    }
}

struct Owner(Option<Observation>);
impl Owner {
    fn stream(
        mut self,
        context: ApiContext,
        request: Observe,
        budget: ByteBudget,
        maximum: usize,
    ) -> impl futures_util::Stream<Item = Result<ApiMessage>> {
        async_stream::stream! {
            let owner = self.0.as_mut().expect("live observation");
            let error = if let Err(error) = owner.bind(context, request).await {
                error
            } else {
                let mut initial = owner.session.presentations().enumerate().map(|(index, presentation)| Selection {
                    index,
                    presentation,
                    status: presentation.lease.changes(),
                });
                let mut changes = FuturesUnordered::new();
                loop {
                    let selection = match initial.next() {
                        Some(selection) => selection,
                        None => match changes.next().await.expect("at least one bound selection") {
                            Ok(selection) => selection,
                            Err(error) => break error,
                        },
                    };
                    match selection.delivery(&budget, maximum) {
                        Ok(Some(message)) => yield Ok(message),
                        Ok(None) => {}
                        Err(error) => break error,
                    }
                    changes.push(selection.changed());
                }
            };
            let owner = self.0.take().expect("live observation");
            owner.session.stop.cancel();
            let execution = owner.state.execution.clone();
            let result = execution.spawn(owner.close()).await.unwrap_or_else(|_| {
                Err(ApiError::Backend("UI target cleanup stopped".into()))
            });
            yield Err(result.err().unwrap_or(error));
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(owner) = self.0.take() {
            owner.session.stop.cancel();
            let execution = owner.state.execution.clone();
            execution.spawn_detached(async move {
                let _ = owner.close().await;
            });
        }
    }
}
