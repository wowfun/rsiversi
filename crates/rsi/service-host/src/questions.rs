use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_user_questions_protocol::{
    QuestionAnswer, QuestionError, QuestionRequest, Result, UserQuestions, UserQuestionsContract,
    validate_identity,
};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const CAPACITY: usize = 256;
type Key = (String, String);

/// One Host-generation live question broker.
#[derive(Clone, Debug, Default)]
pub struct QuestionBroker {
    inner: Arc<Mutex<State>>,
    stopped: CancellationToken,
    changes: crate::changes::Changes,
}

#[derive(Debug, Default)]
struct State {
    pending: BTreeMap<Key, Pending>,
    receipts: BTreeMap<Key, QuestionAnswer>,
    order: VecDeque<Key>,
}

#[derive(Debug)]
struct Pending {
    deadline: crate::deadline::Deadline,
    request: QuestionRequest,
    sender: oneshot::Sender<QuestionAnswer>,
}

struct Registration<'a> {
    broker: &'a QuestionBroker,
    key: Key,
    receiver: oneshot::Receiver<QuestionAnswer>,
}
impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if self.receiver.is_terminated() {
            return;
        }
        rsi_counters::observe!(Locking);
        let mut state = self
            .broker
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Only a pending entry can still hold this receiver's sender under the lock.
        if matches!(
            self.receiver.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) {
            state.pending.remove(&self.key);
            self.broker.changes.notify(&self.key.0);
        }
    }
}

impl QuestionBroker {
    /// Cancels pending waiters and rejects new operations.
    pub fn stop(&self) {
        self.stopped.cancel();
        *rsi_counters::observe!(Locking, self.inner.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner) = State::default();
        self.changes.notify_all();
    }
}

#[async_trait]
impl UserQuestions for QuestionBroker {
    async fn ask(
        &self,
        request: QuestionRequest,
        cancellation: CancellationToken,
    ) -> Result<QuestionAnswer> {
        let key = (request.session_id().to_owned(), request.id().to_owned());
        let (receiver, deadline) = {
            rsi_counters::observe!(Locking);
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.stopped.is_cancelled() || cancellation.is_cancelled() {
                return Err(QuestionError::Cancelled);
            }
            if state.pending.contains_key(&key) || state.receipts.contains_key(&key) {
                return Err(QuestionError::Conflict);
            }
            rsi_counters::observe!(Budgets);
            if state.pending.len() >= CAPACITY {
                return Err(QuestionError::Capacity);
            }
            let (sender, receiver) = oneshot::channel();
            let deadline = crate::deadline::Deadline::new();
            state.pending.insert(
                key.clone(),
                Pending {
                    request,
                    sender,
                    deadline,
                },
            );
            self.changes.notify(&key.0);
            (receiver, deadline)
        };
        let mut registration = Registration {
            broker: self,
            key,
            receiver,
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(QuestionError::Cancelled),
            () = self.stopped.cancelled() => Err(QuestionError::Cancelled),
            answer = deadline.wait(&mut registration.receiver, || {
                rsi_counters::observe!(Locking, self.inner.lock())
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending.get(&registration.key).is_some_and(|p| p.deadline.expired())
            }) => answer.map_err(|_| QuestionError::Cancelled)?.ok_or(QuestionError::TimedOut),
        }
    }

    fn watch_pending(
        &self,
        sessions: &[String],
    ) -> Result<rsi_user_questions_protocol::PendingChanges> {
        for session in sessions {
            validate_identity(session)?;
        }
        self.changes
            .subscribe(sessions)
            .ok_or(QuestionError::Capacity)
    }
    async fn pending(
        &self,
        session_id: &str,
    ) -> Result<Vec<rsi_user_questions_protocol::PendingQuestion>> {
        validate_identity(session_id)?;
        rsi_counters::observe!(Locking);
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(QuestionError::Cancelled);
        }
        Ok(state
            .pending
            .iter()
            .filter(|((owner, _), _)| owner == session_id)
            .map(|(_, pending)| pending.deadline.snapshot(pending.request.clone()))
            .collect())
    }
    async fn pending_identities(
        &self,
        sessions: &[&str],
    ) -> Result<Vec<rsi_user_questions_protocol::PendingIdentity>> {
        rsi_counters::observe!(Locking);
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(QuestionError::Cancelled);
        }
        Ok(crate::changes::pending_identities(
            sessions,
            state.pending.iter().map(|((session, id), pending)| {
                (session.as_str(), pending.request.turn_id(), id.as_str())
            }),
        ))
    }

    async fn hold(&self, session_id: &str, request_id: &str) -> Result<bool> {
        validate_identity(session_id)?;
        validate_identity(request_id)?;
        let key = (session_id.to_owned(), request_id.to_owned());
        let mut state = rsi_counters::observe!(Locking, self.inner.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(QuestionError::Cancelled);
        }
        Ok(state
            .pending
            .get_mut(&key)
            .is_some_and(|p| p.deadline.hold(|| self.changes.notify(&key.0))))
    }

    async fn answer(
        &self,
        session_id: &str,
        request_id: &str,
        answer: QuestionAnswer,
    ) -> Result<bool> {
        validate_identity(session_id)?;
        validate_identity(request_id)?;
        let key = (session_id.to_owned(), request_id.to_owned());
        rsi_counters::observe!(Locking);
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(QuestionError::Cancelled);
        }
        if let Some(prior) = state.receipts.get(&key) {
            return if *prior == answer {
                Ok(true)
            } else {
                Err(QuestionError::Conflict)
            };
        }
        let std::collections::btree_map::Entry::Occupied(pending) = state.pending.entry(key) else {
            return Ok(false);
        };
        if pending.get().deadline.expired() {
            return Ok(false);
        }
        answer.validate_for(&pending.get().request)?;
        let (key, pending) = pending.remove_entry();
        self.changes.notify(&key.0);
        if pending.sender.send(answer.clone()).is_err() {
            return Ok(false);
        }
        if state.order.len() == CAPACITY
            && let Some(expired) = state.order.pop_front()
        {
            state.receipts.remove(&expired);
        }
        state.order.push_back(key.clone());
        state.receipts.insert(key, answer);
        Ok(true)
    }
}

/// Ordinary lifecycle owner for the standard Host's question broker.
#[derive(Clone, Debug, Default)]
pub struct QuestionBrokerFactory;

#[async_trait]
impl PluginFactory for QuestionBrokerFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "question broker configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let broker = Arc::new(QuestionBroker::default());
        let cleanup = broker.clone();
        plan.defer(
            "stop human questions",
            Box::new(move || {
                Box::pin(async move {
                    cleanup.stop();
                    Ok(())
                })
            }),
        )?;
        let supply = plan
            .context()
            .provide_local::<UserQuestionsContract>(broker)?;
        plan.defer(
            "withdraw human questions",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
