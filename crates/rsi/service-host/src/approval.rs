use async_trait::async_trait;
use rsi_agent_session_protocol::SessionId;
use rsi_agent_turn_protocol::{ResponseFallback, ResponseFallbackContract, ResponseFallbackPrompt};
use rsi_approval_protocol::{
    ApprovalAnswerer, ApprovalDecision, ApprovalError, ApprovalOutcome, ApprovalRequest,
};
use rsi_counters::Mutex;
use rsi_meta::LocalService;
use rsi_session_protocol::{
    ApprovalSessions, MAXIMUM_PENDING_APPROVAL_BYTES, MAXIMUM_PENDING_APPROVALS,
    Result as SessionResult, SessionApprovalControl, SessionError,
};
use rsi_session_protocol::{PendingResponse, ResponseAnswer};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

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
        plan.provide_locals([
            LocalService::new::<rsi_session_protocol::SessionApprovalControlContract>(
                broker.clone(),
            ),
            LocalService::new::<ResponseFallbackContract>(broker.clone()),
            LocalService::new::<ApprovalBrokerContract>(broker),
        ])
    }
}

/// Host-generation approval broker shared by every capable Session client.
#[derive(Clone, Debug)]
pub struct ApprovalBroker {
    inner: Arc<Mutex<Inner>>,
    stopped: CancellationToken,
    changes: crate::changes::Changes<SessionId>,
}

#[derive(Debug, Default)]
struct Inner {
    responses: BTreeMap<SessionId, Response>,
    pending_bytes: usize,
    pending: BTreeMap<(String, String), Pending>,
    settled: BTreeMap<(String, String), ApprovalDecision>,
    settled_order: VecDeque<(String, String)>,
}

#[derive(Debug)]
struct Response {
    prompt: Arc<ResponseFallbackPrompt>,
    deadline: crate::deadline::Deadline,
    answer: oneshot::Sender<bool>,
}

struct LiveChoice<'a> {
    broker: &'a ApprovalBroker,
    prompt: Arc<ResponseFallbackPrompt>,
}

impl Drop for LiveChoice<'_> {
    fn drop(&mut self) {
        let id = &self.prompt.session_id;
        let mut inner = self
            .broker
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner
            .responses
            .get(id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.prompt, &self.prompt))
        {
            inner.responses.remove(id);
            self.broker.changes.notify(id.as_str());
        }
    }
}

#[async_trait]
impl ResponseFallback for ApprovalBroker {
    async fn request(&self, prompt: ResponseFallbackPrompt) -> Option<bool> {
        let deadline = crate::deadline::Deadline::new();
        let (answer, mut reply) = oneshot::channel();
        let prompt = Arc::new(prompt);
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = &prompt.session_id;
            if self.stopped.is_cancelled() || inner.responses.contains_key(id) {
                return None;
            }
            inner.responses.insert(
                id.clone(),
                Response {
                    prompt: prompt.clone(),
                    deadline,
                    answer,
                },
            );
            self.changes.notify(id.as_str());
        }
        let _live = LiveChoice {
            broker: self,
            prompt,
        };
        deadline.wait(&mut reply, || true).await.ok().flatten()
    }
}

#[derive(Debug)]
struct Pending {
    deadline: crate::deadline::Deadline,
    request: ApprovalRequest,
    answer: oneshot::Sender<Delivery>,
}

#[derive(Debug)]
struct Delivery {
    outcome: ApprovalOutcome,
    release: Option<oneshot::Receiver<()>>,
}

enum Settlement {
    Unavailable,
    Repeated,
    Accepted(ApprovalRequest),
}

struct PendingRegistration<'a> {
    broker: &'a ApprovalBroker,
    key: (String, String),
    receiver: oneshot::Receiver<Delivery>,
}

impl Drop for PendingRegistration<'_> {
    fn drop(&mut self) {
        if self.receiver.is_terminated() {
            return;
        }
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
            inner.pending_bytes -= pending.request.encoded_len();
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
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.responses.clear();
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
        let encoded_len = request.encoded_len();
        if self.stopped.is_cancelled() {
            return Err(ApprovalError::Cancelled);
        }
        let key = (
            request.subject().session_id().to_owned(),
            request.id().to_owned(),
        );
        let (receiver, deadline) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.stopped.is_cancelled() || cancellation.is_cancelled() {
                return Err(ApprovalError::Cancelled);
            }
            if inner.pending.len() >= MAXIMUM_PENDING_APPROVALS
                || encoded_len > MAXIMUM_PENDING_APPROVAL_BYTES - inner.pending_bytes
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
        let receive = async {
            let answer = deadline
                .wait(&mut registration.receiver, || {
                    self.inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pending
                        .get(&registration.key)
                        .is_some_and(|p| p.deadline.expired())
                })
                .await
                .map_err(|_| ApprovalError::Cancelled)?;
            let Some(delivery) = answer else {
                return Ok(Some(ApprovalOutcome {
                    decision: ApprovalDecision::Deny,
                    answerer: "rsi.service-host".into(),
                    reason: Some("Approval timed out".into()),
                }));
            };
            if let Some(release) = delivery.release {
                let _ = release.await;
            }
            Ok(Some(delivery.outcome))
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ApprovalError::Cancelled),
            () = self.stopped.cancelled() => Err(ApprovalError::Cancelled),
            result = receive => result,
        }
    }
}

fn approval_key(session_id: &SessionId, approval_id: &str) -> SessionResult<(String, String)> {
    if approval_id.is_empty()
        || approval_id.len() > rsi_approval_protocol::MAXIMUM_APPROVAL_FIELD_BYTES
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
        sessions: &ApprovalSessions,
    ) -> SessionResult<rsi_user_questions_protocol::PendingChanges> {
        self.changes
            .subscribe(Arc::clone(sessions.members()))
            .ok_or(SessionError::Capacity)
    }
    async fn pending_identities(
        &self,
        sessions: &[&str],
    ) -> SessionResult<Vec<rsi_user_questions_protocol::PendingIdentity>> {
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
                    pending.request.subject().turn_id(),
                    id.as_str(),
                )
            }),
        ))
    }
    async fn pending_for_sessions(
        &self,
        sessions: &ApprovalSessions,
        response_owner: Option<&SessionId>,
    ) -> SessionResult<(
        Vec<rsi_session_protocol::PendingApproval>,
        Option<PendingResponse>,
    )> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let response = response_owner
            .and_then(|id| inner.responses.get(id))
            .map(|entry| entry.deadline.snapshot(entry.prompt.clone()));
        Ok((
            inner
                .pending
                .iter()
                .filter(|((session, _), _)| {
                    sessions
                        .members()
                        .binary_search_by(|s| s.as_str().cmp(session))
                        .is_ok()
                })
                .map(|(_, pending)| pending.deadline.snapshot(pending.request.clone()))
                .collect(),
            response,
        ))
    }

    fn answer_response(&self, owner: &SessionId, answer: ResponseAnswer) -> SessionResult<bool> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = inner.responses.get(owner) else {
            return Ok(false);
        };
        if self.stopped.is_cancelled()
            || entry.deadline.expired()
            || entry.prompt.claim_id != answer.claim_id
            || entry.prompt.source_model_effect_id != answer.source_model_effect_id
        {
            return Ok(false);
        }
        let entry = inner.responses.remove(owner).unwrap();
        let accepted = entry.answer.send(answer.allow).is_ok();
        self.changes.notify(owner.as_str());
        Ok(accepted)
    }

    async fn hold(&self, owner: &SessionId, id: &str) -> SessionResult<bool> {
        let key = approval_key(owner, id)?;
        let mut inner = self
            .inner
            .lock()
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
        Ok(!matches!(
            self.settle(session_id, approval_id, decision, None)?,
            Settlement::Unavailable
        ))
    }

    fn answer_for_rule(
        &self,
        owner: &SessionId,
        answer: &rsi_session_protocol::RememberApproval,
        release: oneshot::Receiver<()>,
    ) -> SessionResult<Option<ApprovalRequest>> {
        match self.settle(
            owner,
            &answer.id,
            answer.decision,
            Some((&answer.request_sha256, release)),
        )? {
            Settlement::Accepted(request) => Ok(Some(request)),
            Settlement::Unavailable | Settlement::Repeated => Ok(None),
        }
    }
}

impl ApprovalBroker {
    fn settle(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        decision: ApprovalDecision,
        rule: Option<(&str, oneshot::Receiver<()>)>,
    ) -> SessionResult<Settlement> {
        if self.stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let key = approval_key(session_id, approval_id)?;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prior) = inner.settled.get(&key) {
            return if *prior == decision || rule.is_some() {
                Ok(Settlement::Repeated)
            } else {
                Err(SessionError::Invalid(
                    "approval answer conflicts with its settled receipt".into(),
                ))
            };
        }
        let std::collections::btree_map::Entry::Occupied(entry) = inner.pending.entry(key) else {
            return Ok(Settlement::Unavailable);
        };
        if entry.get().deadline.expired() {
            return Ok(Settlement::Unavailable);
        }
        let release = if let Some((digest, release)) = rule {
            let Some(review) = entry
                .get()
                .request
                .review()
                .filter(|review| review.can_remember)
            else {
                return Err(SessionError::Invalid(
                    "approval cannot be remembered".into(),
                ));
            };
            if review.request_sha256 != digest {
                return Ok(Settlement::Unavailable);
            }
            Some(release)
        } else {
            None
        };
        let (key, pending) = entry.remove_entry();
        inner.pending_bytes -= pending.request.encoded_len();
        self.changes.notify(&key.0);
        let outcome = ApprovalOutcome {
            decision,
            answerer: "rsi.service-host".into(),
            reason: None,
        };
        if pending.answer.send(Delivery { outcome, release }).is_err() {
            return Ok(Settlement::Unavailable);
        }
        if inner.settled_order.len() == MAXIMUM_SETTLED_APPROVALS
            && let Some(expired) = inner.settled_order.pop_front()
        {
            inner.settled.remove(&expired);
        }
        inner.settled_order.push_back(key.clone());
        inner.settled.insert(key, decision);
        Ok(Settlement::Accepted(pending.request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{FutureExt as _, StreamExt as _};
    use rsi_approval_protocol::ApprovalSubject;
    use rsi_session_protocol::RememberApproval;

    fn request(id: String) -> ApprovalRequest {
        ApprovalRequest::new(
            ApprovalSubject::new("session", "turn", "effect").unwrap(),
            id,
            "test".into(),
            "continue?".into(),
            None,
        )
        .unwrap()
    }

    fn prepared(id: &str) -> (ApprovalRequest, RememberApproval) {
        let answer = RememberApproval {
            id: id.into(),
            decision: ApprovalDecision::Deny,
            request_sha256: "a".repeat(64),
            request_id: rsi_agent_session_protocol::DomainRequestId::new("save").unwrap(),
            control_seq: 7,
        };
        let request = ApprovalRequest::new(
            ApprovalSubject::new("session", "turn", "effect").unwrap(),
            answer.id.clone(),
            "run tool read".into(),
            "continue?".into(),
            Some(rsi_approval_protocol::ApprovalReview {
                can_remember: true,
                request_sha256: answer.request_sha256.clone(),
                arguments: serde_json::json!({"path":"README.md"}),
                cwd: "/work".into(),
                execution: None,
                sandbox: "read-only".into(),
            }),
        )
        .unwrap();
        (request, answer)
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_first_matching_answer_can_save_and_it_releases_on_drop() {
        let broker = ApprovalBroker::new();
        let owner = SessionId::new("session").unwrap();
        let (request, answer) = prepared("one");
        let mut waiter = ApprovalAnswerer::answer(&broker, request, CancellationToken::new());
        assert!(futures_util::poll!(&mut waiter).is_pending());
        let mut stale = answer.clone();
        stale.request_sha256 = "b".repeat(64);
        let attempt = |id: &SessionId, input: &RememberApproval| {
            broker
                .answer_for_rule(id, input, oneshot::channel().1)
                .unwrap()
        };
        assert!(attempt(&owner, &stale).is_none());
        assert!(attempt(&SessionId::new("other").unwrap(), &answer).is_none());
        let (release, wait) = oneshot::channel();
        let accepted = broker
            .answer_for_rule(&owner, &answer, wait)
            .unwrap()
            .unwrap();
        assert_eq!(accepted.action(), "run tool read");
        assert!(attempt(&owner, &answer).is_none());
        assert!(
            SessionApprovalControl::answer(&broker, &owner, "one", answer.decision)
                .await
                .unwrap()
        );
        assert!(!broker.hold(&owner, "one").await.unwrap());
        assert!(futures_util::poll!(&mut waiter).is_pending());
        tokio::time::advance(std::time::Duration::from_mins(1)).await;
        assert!(futures_util::poll!(&mut waiter).is_pending());
        drop(release);
        let result = waiter.now_or_never().unwrap().unwrap().unwrap();
        assert_eq!(result.decision, answer.decision);
        assert!(result.reason.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_live_rememberable_review_can_offer_its_rule() {
        let broker = ApprovalBroker::new();
        let owner = SessionId::new("session").unwrap();
        let (review, answer) = prepared("allowed");
        let mut expired = ApprovalAnswerer::answer(&broker, review, CancellationToken::new());
        assert!(futures_util::poll!(&mut expired).is_pending());
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
        assert!(
            broker
                .answer_for_rule(&owner, &answer, oneshot::channel().1)
                .unwrap()
                .is_none()
        );
        assert!(expired.await.unwrap().unwrap().reason.is_some());

        let mut ordinary = ApprovalAnswerer::answer(
            &broker,
            request(answer.id.clone()),
            CancellationToken::new(),
        );
        assert!(futures_util::poll!(&mut ordinary).is_pending());
        assert!(
            broker
                .answer_for_rule(&owner, &answer, oneshot::channel().1)
                .is_err()
        );
        assert!(
            SessionApprovalControl::answer(&broker, &owner, &answer.id, answer.decision)
                .await
                .unwrap()
        );
        assert_eq!(ordinary.await.unwrap().unwrap().decision, answer.decision);
    }

    #[tokio::test]
    async fn cancellation_and_shutdown_do_not_wait_for_a_rule_write() {
        for shutdown in [false, true] {
            let broker = ApprovalBroker::new();
            let owner = SessionId::new("session").unwrap();
            let cancellation = CancellationToken::new();
            let (request, answer) = prepared("cancel");
            let mut waiter = ApprovalAnswerer::answer(&broker, request, cancellation.clone());
            assert!(futures_util::poll!(&mut waiter).is_pending());
            let (release, wait) = oneshot::channel();
            assert!(
                broker
                    .answer_for_rule(&owner, &answer, wait)
                    .unwrap()
                    .is_some()
            );
            assert!(futures_util::poll!(&mut waiter).is_pending());
            if shutdown {
                broker.stop();
            } else {
                cancellation.cancel();
            }
            assert!(matches!(
                waiter.now_or_never(),
                Some(Err(ApprovalError::Cancelled))
            ));
            assert!(release.is_closed());
        }
    }

    #[tokio::test]
    async fn absent_approvals_and_retries_do_not_wake_observers() {
        let broker = ApprovalBroker::new();
        let owner = SessionId::new("session").unwrap();
        let selected = ApprovalSessions::new(vec![owner.clone()]).unwrap();
        let mut watch = broker.watch_pending(&selected).unwrap();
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
            expected.encoded_len()
        );
        assert_eq!(
            broker
                .pending_for_sessions(&ApprovalSessions::new(vec![owner]).unwrap(), None)
                .await
                .unwrap()
                .0[0]
                .request,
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
        let last_member = members_257[256].clone();
        let members_257 = ApprovalSessions::new(members_257).unwrap();
        let mut watch = broker.watch_pending(&members_257).unwrap();
        assert!(
            broker
                .pending_for_sessions(&members_257, None)
                .await
                .unwrap()
                .0
                .is_empty()
        );

        let req = ApprovalRequest::new(
            ApprovalSubject::new(last_member.as_str(), "turn-257", "eff-257").unwrap(),
            "appr-257".into(),
            "run_command".into(),
            "confirm command on 257th descendant".into(),
            None,
        )
        .unwrap();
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
        let listed = broker
            .pending_for_sessions(&members_257, None)
            .await
            .unwrap()
            .0;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].request.id(), "appr-257");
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
        let members_4096 = ApprovalSessions::new(members_4096).unwrap();
        let _w4096 = broker.watch_pending(&members_4096).unwrap();
        assert!(
            broker
                .pending_for_sessions(&members_4096, None)
                .await
                .is_ok()
        );

        let members_4097: Vec<SessionId> = (0..4_097)
            .map(|i| SessionId::new(format!("sess-over-{i}")).unwrap())
            .collect();
        assert!(matches!(
            ApprovalSessions::new(members_4097),
            Err(SessionError::Capacity)
        ));
    }
}
