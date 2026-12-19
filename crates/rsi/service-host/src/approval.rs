use async_trait::async_trait;
use rsi_agent_session_protocol::SessionId;
use rsi_approval_protocol::{
    ApprovalAnswerer, ApprovalDecision, ApprovalError, ApprovalOutcome, ApprovalRequest,
};
use rsi_session_protocol::{Result as SessionResult, SessionApprovalControl, SessionError};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAXIMUM_PENDING_APPROVALS: usize = 1024;
const MAXIMUM_PENDING_APPROVAL_BYTES: usize = 16 * 1024 * 1024;
const MAXIMUM_SETTLED_APPROVALS: usize = 1024;

/// Native host lifecycle access to its one plugin-owned broker.
#[derive(Debug)]
pub struct ApprovalBrokerContract;
impl rsi_meta::LocalContract for ApprovalBrokerContract {
    const KEY: &'static str = "rsi.approval.broker";
    type Service = ApprovalBroker;
}

/// Ordinary lifecycle owner of live approval control and answerer registration.
#[derive(Clone, Debug, Default)]
pub struct ApprovalBrokerFactory;

#[async_trait]
impl rsi_meta::PluginFactory for ApprovalBrokerFactory {
    fn prepare(
        &self,
        desired: &rsi_meta::ConfigValue,
    ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
        if !desired.is_null() {
            return Err(rsi_meta::MetaError::InvalidInput(
                "approval broker configuration must be null".into(),
            ));
        }
        Ok(rsi_meta::PreparedActivation::unchanged()
            .requiring_local::<rsi_approval_protocol::ApprovalAnswerersContract>())
    }

    async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
        let broker = Arc::new(ApprovalBroker::new());
        let cleanup = broker.clone();
        plan.defer(
            "stop approval broker",
            Box::new(move || {
                Box::pin(async move {
                    cleanup.stop();
                    Ok(())
                })
            }),
        )?;
        let lease = plan
            .local::<rsi_approval_protocol::ApprovalAnswerersContract>()?
            .register(&plan.context().registration_context()?, broker.clone())
            .map_err(|error| rsi_meta::MetaError::Activation(error.to_string()))?;
        plan.defer(
            "unregister approval broker",
            Box::new(move || {
                Box::pin(async move {
                    drop(lease);
                    Ok(())
                })
            }),
        )?;
        let control = plan
            .context()
            .provide_local::<rsi_session_protocol::SessionApprovalControlContract>(
                broker.clone(),
            )?;
        plan.defer(
            "withdraw Session approval control",
            Box::new(move || {
                Box::pin(async move {
                    drop(control);
                    Ok(())
                })
            }),
        )?;
        let owner = plan
            .context()
            .provide_local::<ApprovalBrokerContract>(broker)?;
        plan.defer(
            "withdraw approval broker",
            Box::new(move || {
                Box::pin(async move {
                    drop(owner);
                    Ok(())
                })
            }),
        )
    }
}

/// Host-generation approval broker shared by every capable Session client.
#[derive(Clone, Debug)]
pub struct ApprovalBroker {
    inner: Arc<Mutex<Inner>>,
    stopped: CancellationToken,
    changes: crate::changes::Changes,
}

#[derive(Debug, Default)]
struct Inner {
    pending_bytes: usize,
    pending: BTreeMap<(String, String), Pending>,
    settled: BTreeMap<(String, String), ApprovalDecision>,
    settled_order: VecDeque<(String, String)>,
}

#[derive(Debug)]
struct Pending {
    deadline: crate::deadline::Deadline,
    encoded_len: usize,
    request: ApprovalRequest,
    answer: oneshot::Sender<ApprovalOutcome>,
}

struct PendingRegistration<'a> {
    broker: &'a ApprovalBroker,
    key: (String, String),
    receiver: oneshot::Receiver<ApprovalOutcome>,
}

impl Drop for PendingRegistration<'_> {
    fn drop(&mut self) {
        if self.receiver.is_terminated() {
            return;
        }
        rsi_counters::observe!(Locking);
        let mut inner = self
            .broker
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A completed delivery can outlive its receipt and a replacement with the same key.
        if matches!(
            self.receiver.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) {
            let pending = inner
                .pending
                .remove(&self.key)
                .expect("live sender belongs to pending approval");
            inner.pending_bytes -= pending.encoded_len;
            self.broker.changes.notify(&self.key.0);
        }
    }
}

impl ApprovalBroker {
    /// Creates an empty accepting broker.
    pub fn new() -> Self {
        Self {
            inner: Arc::default(),
            stopped: CancellationToken::new(),
            changes: crate::changes::Changes::default(),
        }
    }

    /// Cancels every pending request and rejects later admissions.
    pub fn stop(&self) {
        self.stopped.cancel();
        rsi_counters::observe!(Locking);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.pending.clear();
        inner.pending_bytes = 0;
        self.changes.notify_all();
    }
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ApprovalAnswerer for ApprovalBroker {
    async fn answer(
        &self,
        request: ApprovalRequest,
        cancellation: CancellationToken,
    ) -> rsi_approval_protocol::Result<Option<ApprovalOutcome>> {
        request.validate()?;
        let encoded_len = request.encoded_len()?;
        if self.stopped.is_cancelled() {
            return Err(ApprovalError::Cancelled);
        }
        let key = (request.subject.session_id().to_owned(), request.id.clone());
        let (receiver, deadline) = {
            rsi_counters::observe!(Locking);
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.stopped.is_cancelled() || cancellation.is_cancelled() {
                return Err(ApprovalError::Cancelled);
            }
            if rsi_counters::observe!(Budgets, inner.pending.len() >= MAXIMUM_PENDING_APPROVALS)
                || rsi_counters::observe!(
                    Budgets,
                    encoded_len > MAXIMUM_PENDING_APPROVAL_BYTES - inner.pending_bytes
                )
            {
                return Err(ApprovalError::Answerer(
                    "Service Host pending approval capacity is exhausted".into(),
                ));
            }
            if inner.pending.contains_key(&key) || inner.settled.contains_key(&key) {
                return Err(ApprovalError::Answerer(
                    "Service Host received a duplicate pending approval identity".into(),
                ));
            }
            let (sender, receiver) = oneshot::channel();
            let deadline = crate::deadline::Deadline::new();
            inner.pending_bytes += encoded_len;
            inner.pending.insert(
                key.clone(),
                Pending {
                    deadline,
                    encoded_len,
                    request,
                    answer: sender,
                },
            );
            self.changes.notify(&key.0);
            (receiver, deadline)
        };
        let mut registration = PendingRegistration {
            broker: self,
            key,
            receiver,
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ApprovalError::Cancelled),
            () = self.stopped.cancelled() => Err(ApprovalError::Cancelled),
            result = deadline.wait(&mut registration.receiver, || {
                rsi_counters::observe!(Locking, self.inner.lock())
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending.get(&registration.key).is_some_and(|p| p.deadline.expired())
            }) => result.map(|answer| Some(answer.unwrap_or_else(|| ApprovalOutcome {
                decision: ApprovalDecision::Deny,
                answerer: "rsi.service-host".into(),
                reason: Some("Approval timed out".into()),
            }))).map_err(|_| ApprovalError::Cancelled),
        }
    }
}

fn approval_key(session_id: &SessionId, approval_id: &str) -> SessionResult<(String, String)> {
    if approval_id.is_empty()
        || rsi_counters::observe!(
            Budgets,
            approval_id.len() > rsi_approval_protocol::MAXIMUM_APPROVAL_FIELD_BYTES
        )
    {
        return Err(SessionError::Invalid(
            "approval id is empty or exceeds its byte limit".into(),
        ));
    }
    Ok((session_id.as_str().to_owned(), approval_id.to_owned()))
}

#[async_trait]
impl SessionApprovalControl for ApprovalBroker {
    fn watch_pending(
        &self,
        sessions: &[SessionId],
    ) -> SessionResult<rsi_user_questions_protocol::PendingChanges> {
        self.changes
            .subscribe(sessions)
            .ok_or(SessionError::Capacity)
    }
    async fn pending_identities(
        &self,
        sessions: &[&str],
    ) -> SessionResult<Vec<rsi_user_questions_protocol::PendingIdentity>> {
        rsi_counters::observe!(Locking);
        let state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        Ok(crate::changes::pending_identities(
            sessions,
            state.pending.iter().map(|((session, id), pending)| {
                (
                    session.as_str(),
                    pending.request.subject.turn_id(),
                    id.as_str(),
                )
            }),
        ))
    }
    async fn pending_for_sessions(
        &self,
        sessions: &[SessionId],
    ) -> SessionResult<Vec<rsi_session_protocol::PendingApproval>> {
        if self.stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        rsi_counters::observe!(Budgets);
        if sessions.len() > rsi_agent_session_protocol::MAXIMUM_DURABLE_AGENT_TREE_NODES {
            return Err(SessionError::Capacity);
        }
        let selected = sessions
            .iter()
            .map(SessionId::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        Ok(rsi_counters::observe!(Locking, self.inner.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
            .iter()
            .filter(|((session, _), _)| selected.contains(session.as_str()))
            .map(|(_, pending)| pending.deadline.snapshot(pending.request.clone()))
            .collect())
    }

    async fn hold(&self, owner: &SessionId, id: &str) -> SessionResult<bool> {
        let key = approval_key(owner, id)?;
        let mut inner = rsi_counters::observe!(Locking, self.inner.lock())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        Ok(inner
            .pending
            .get_mut(&key)
            .is_some_and(|p| p.deadline.hold(|| self.changes.notify(&key.0))))
    }

    async fn answer(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> SessionResult<bool> {
        if self.stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let key = approval_key(session_id, approval_id)?;
        rsi_counters::observe!(Locking);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prior) = inner.settled.get(&key) {
            return if *prior == decision {
                Ok(true)
            } else {
                Err(SessionError::Invalid(
                    "approval answer conflicts with its settled receipt".into(),
                ))
            };
        }
        let std::collections::btree_map::Entry::Occupied(entry) = inner.pending.entry(key) else {
            return Ok(false);
        };
        if entry.get().deadline.expired() {
            return Ok(false);
        }
        let (key, pending) = entry.remove_entry();
        inner.pending_bytes -= pending.encoded_len;
        self.changes.notify(&key.0);
        let outcome = ApprovalOutcome {
            decision,
            answerer: "rsi.service-host".into(),
            reason: None,
        };
        if pending.answer.send(outcome).is_err() {
            return Ok(false);
        }
        if inner.settled_order.len() == MAXIMUM_SETTLED_APPROVALS
            && let Some(expired) = inner.settled_order.pop_front()
        {
            inner.settled.remove(&expired);
        }
        inner.settled_order.push_back(key.clone());
        inner.settled.insert(key, decision);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{FutureExt as _, StreamExt as _};
    use rsi_approval_protocol::ApprovalSubject;

    fn request(id: String) -> ApprovalRequest {
        ApprovalRequest {
            subject: ApprovalSubject::new("session", "turn", "effect").unwrap(),
            id,
            action: "test".into(),
            reason: "continue?".into(),
            review: None,
        }
    }

    #[tokio::test]
    async fn absent_approvals_and_retries_do_not_wake_observers() {
        let broker = ApprovalBroker::new();
        let owner = SessionId::new("session").unwrap();
        let mut watch = broker.watch_pending(std::slice::from_ref(&owner)).unwrap();
        let submit =
            || SessionApprovalControl::answer(&broker, &owner, "one", ApprovalDecision::AllowOnce);
        assert!(!submit().await.unwrap());
        assert!(watch.next().now_or_never().is_none());
        let mut waiter =
            ApprovalAnswerer::answer(&broker, request("one".into()), CancellationToken::new());
        assert!(futures_util::poll!(&mut waiter).is_pending());
        assert_eq!(watch.next().now_or_never(), Some(Some(())));
        assert!(submit().await.unwrap());
        assert_eq!(watch.next().now_or_never(), Some(Some(())));
        waiter.await.unwrap().unwrap();
        assert!(submit().await.unwrap());
        assert!(watch.next().now_or_never().is_none());
    }

    #[tokio::test]
    async fn dropping_an_unpolled_delivery_preserves_a_replacement_and_its_charge() {
        let broker = ApprovalBroker::new();
        let owner = SessionId::new("session").unwrap();
        let start =
            |id: String| ApprovalAnswerer::answer(&broker, request(id), CancellationToken::new());
        let mut old = start("reused".into());
        assert!(futures_util::poll!(&mut old).is_pending());
        assert!(
            SessionApprovalControl::answer(&broker, &owner, "reused", ApprovalDecision::AllowOnce)
                .await
                .unwrap()
        );
        for i in 0..MAXIMUM_SETTLED_APPROVALS {
            let id = i.to_string();
            let mut waiter = start(id.clone());
            assert!(futures_util::poll!(&mut waiter).is_pending());
            assert!(
                SessionApprovalControl::answer(&broker, &owner, &id, ApprovalDecision::AllowOnce)
                    .await
                    .unwrap()
            );
            waiter.await.unwrap().unwrap();
        }
        let mut new = start("reused".into());
        assert!(futures_util::poll!(&mut new).is_pending());
        drop(old);
        let expected = request("reused".into());
        assert_eq!(
            broker.inner.lock().unwrap().pending_bytes,
            expected.encoded_len().unwrap()
        );
        assert_eq!(
            broker.pending_for_sessions(&[owner]).await.unwrap()[0].request,
            expected
        );
        drop(new);
        assert_eq!(broker.inner.lock().unwrap().pending_bytes, 0);
    }

    #[tokio::test]
    async fn approval_broker_admits_4096_tree_members_and_surfaces_257th_descendant() {
        let broker = ApprovalBroker::new();
        let members_257: Vec<SessionId> = (0..257)
            .map(|i| SessionId::new(format!("sess-tree-{i}")).unwrap())
            .collect();
        let mut watch = broker.watch_pending(&members_257).unwrap();
        assert!(
            broker
                .pending_for_sessions(&members_257)
                .await
                .unwrap()
                .is_empty()
        );

        let last_member = members_257[256].clone();
        let req = ApprovalRequest {
            subject: ApprovalSubject::new(last_member.as_str(), "turn-257", "eff-257").unwrap(),
            id: "appr-257".into(),
            action: "run_command".into(),
            reason: "confirm command on 257th descendant".into(),
            review: None,
        };
        let broker_task = {
            let b = broker.clone();
            let r = req.clone();
            tokio::spawn(
                async move { ApprovalAnswerer::answer(&b, r, CancellationToken::new()).await },
            )
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), watch.next())
            .await
            .unwrap()
            .unwrap();
        assert!(
            broker
                .pending_identities(&["other"])
                .await
                .unwrap()
                .is_empty()
        );
        let ids = broker
            .pending_identities(&["other", last_member.as_str()])
            .await
            .unwrap();
        assert_eq!(
            ids,
            [rsi_user_questions_protocol::PendingIdentity {
                session_index: 1,
                turn_id: "turn-257".into(),
                id: "appr-257".into()
            }]
        );
        let listed = broker.pending_for_sessions(&members_257).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].request.id, "appr-257");
        assert!(
            SessionApprovalControl::answer(
                &broker,
                &last_member,
                "appr-257",
                ApprovalDecision::AllowOnce,
            )
            .await
            .unwrap()
        );
        assert_eq!(
            broker_task.await.unwrap().unwrap().unwrap().decision,
            ApprovalDecision::AllowOnce
        );
        assert!(
            broker
                .pending_identities(&[last_member.as_str()])
                .await
                .unwrap()
                .is_empty()
        );

        let members_4096: Vec<SessionId> = (0..4_096)
            .map(|i| SessionId::new(format!("sess-max-{i}")).unwrap())
            .collect();
        let _w4096 = broker.watch_pending(&members_4096).unwrap();
        assert!(broker.pending_for_sessions(&members_4096).await.is_ok());

        let members_4097: Vec<SessionId> = (0..4_097)
            .map(|i| SessionId::new(format!("sess-over-{i}")).unwrap())
            .collect();
        assert!(matches!(
            broker.watch_pending(&members_4097),
            Err(SessionError::Capacity)
        ));
        assert!(matches!(
            broker.pending_for_sessions(&members_4097).await,
            Err(SessionError::Capacity)
        ));
    }
}
