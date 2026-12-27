//! Session-owned live model streams and coalescing snapshot channels.
use super::*;
use rsi_agent_session_protocol::{ModelAttemptPrefix, ModelEventPurpose};
use rsi_agent_turn_protocol::{
    ModelAttemptLease, ModelLiveSnapshot, ModelLiveStatus, ModelLiveStream,
};

use std::sync::atomic::AtomicBool;

struct Channel {
    snapshots: watch::Sender<Option<Arc<ModelLiveSnapshot>>>,
    publishing: AtomicBool,
}
#[derive(Default)]
pub(super) struct Models {
    channels: Mutex<BTreeMap<SessionId, Weak<Channel>>>,
}
impl Models {
    fn channel(&self, session: &SessionId) -> Arc<Channel> {
        let mut channels = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(channel) = channels.get(session).and_then(Weak::upgrade) {
            return channel;
        }
        channels.retain(|_, channel| channel.strong_count() > 0);
        let channel = Arc::new(Channel {
            snapshots: watch::Sender::new(None),
            publishing: AtomicBool::new(false),
        });
        channels.insert(session.clone(), Arc::downgrade(&channel));
        channel
    }
}
struct Lease {
    kernel: AgentKernel,
    claim: TurnClaim,
    channel: Arc<Channel>,
    effect_id: EffectId,
    purpose: ModelEventPurpose,
    revision: u64,
    after_seq: u64,
    events: u64,
    began: Option<u64>,
    fences: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    elapsed: u64,
    committed: bool,
}
impl fmt::Debug for Lease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelAttemptLease")
            .field("effect", &self.effect_id)
            .finish_non_exhaustive()
    }
}
impl Lease {
    fn announce(&mut self, status: ModelLiveStatus, prefix: ModelAttemptPrefix) -> TurnResult<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| TurnError::Invariant("live model revision overflow".into()))?;
        self.events = prefix.event_count();
        self.channel
            .snapshots
            .send_replace(Some(Arc::new(ModelLiveSnapshot {
                session_id: self.claim.session_id().clone(),
                turn_id: self.claim.turn_id().clone(),
                effect_id: self.effect_id.clone(),
                purpose: self.purpose,
                after_seq: self.after_seq,
                revision: self.revision,
                prefix,
                status,
            })));
        Ok(())
    }
    fn bind_started_fences(&self) -> TurnResult<(Arc<AtomicBool>, Arc<AtomicBool>)> {
        let state = lock_state(&self.kernel.inner);
        let turn = self.kernel.validate_claim(&state, &self.claim)?;
        let claim_fence = turn
            .claim
            .as_ref()
            .ok_or(TurnError::StaleClaim)?
            .mutations
            .live_fence
            .clone();
        match turn.effects.get(&self.effect_id) {
            Some(ActiveEffect::Model {
                started: true,
                purpose,
                started_fence: Some(effect_fence),
            }) if purpose == &self.purpose => Ok((claim_fence, effect_fence.clone())),
            _ => Err(TurnError::Invalid(
                "live model attempt requires its exact started effect".into(),
            )),
        }
    }
    fn validate_started_lock_free(&self) -> TurnResult<()> {
        let Some((claim_fence, effect_fence)) = &self.fences else {
            return Err(TurnError::Invalid("model clock has not started".into()));
        };
        if !claim_fence.load(Ordering::Acquire) {
            return Err(TurnError::StaleClaim);
        }
        if !effect_fence.load(Ordering::Acquire) {
            return Err(TurnError::Invalid(
                "live model attempt requires its exact started effect".into(),
            ));
        }
        Ok(())
    }
}
impl ModelAttemptLease for Lease {
    fn started(&mut self) -> TurnResult<()> {
        if self.began.is_some() {
            return Err(TurnError::Invalid("model clock already started".into()));
        }
        self.fences = Some(self.bind_started_fences()?);
        self.began = Some(self.kernel.inner.clock.now_ms());
        Ok(())
    }
    fn elapsed_ms(&mut self) -> u64 {
        if let Some(began) = self.began {
            self.elapsed = self
                .elapsed
                .max(self.kernel.inner.clock.now_ms().saturating_sub(began));
        }
        self.elapsed
    }
    fn publish(&mut self, prefix: ModelAttemptPrefix) -> TurnResult<()> {
        self.validate_started_lock_free()?;
        if prefix.event_count() < self.events || self.committed {
            return Err(TurnError::Invalid(
                "live prefix revision moved backwards or followed commit".into(),
            ));
        }
        self.announce(ModelLiveStatus::Streaming, prefix)
    }
    fn committed(&mut self, receipt: &rsi_agent_turn_protocol::PublishedFacts) -> TurnResult<()> {
        if receipt.claim() != &self.claim {
            return Err(TurnError::StaleClaim);
        }
        let fact_seq = {
            let state = lock_state(&self.kernel.inner);
            // Equality binds this lease; validate the receipt's issuer and resident
            // header identity once under the same lock as the durable watermark.
            self.kernel.validate_claim(&state, receipt.claim())?;
            let mut matches = receipt.facts().iter().filter(|fact| matches!(fact.body(),
                SessionFactBody::ModelAttemptSettled { turn_id, effect_id, purpose, .. }
                if turn_id == self.claim.turn_id() && effect_id == &self.effect_id && purpose == &self.purpose));
            let fact = matches.next().ok_or_else(|| {
                TurnError::Invalid("model completion has no exact settlement".into())
            })?;
            if self.committed
                || matches.next().is_some()
                || state.sessions[self.claim.session_id()].durable_seq < fact.seq()
            {
                return Err(TurnError::Invalid(
                    "model completion has no exact durable settlement".into(),
                ));
            }
            fact.seq()
        };
        self.announce(
            ModelLiveStatus::Committed { fact_seq },
            ModelAttemptPrefix::default(),
        )?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.announce(ModelLiveStatus::Abandoned, ModelAttemptPrefix::default());
        }
        self.channel.publishing.store(false, Ordering::Release);
    }
}
pub(super) fn open(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    effect_id: EffectId,
    purpose: ModelEventPurpose,
) -> TurnResult<Box<dyn ModelAttemptLease>> {
    let after_seq = {
        let state = lock_state(&kernel.inner);
        kernel.validate_claim(&state, claim)?;
        state.sessions[claim.session_id()]
            .live_seq()
            .map_err(turn_kernel_error)?
    };
    let channel = kernel.inner.model_live.channel(claim.session_id());
    if channel.publishing.swap(true, Ordering::AcqRel) {
        return Err(TurnError::Invalid(
            "Session already has a live model attempt".into(),
        ));
    }
    let mut lease = Lease {
        kernel: kernel.clone(),
        claim: claim.clone(),
        channel,
        effect_id,
        purpose,
        revision: 0,
        after_seq,
        events: 0,
        began: None,
        fences: None,
        elapsed: 0,
        committed: false,
    };
    lease.announce(ModelLiveStatus::Streaming, ModelAttemptPrefix::default())?;
    Ok(Box::new(lease))
}
pub(super) fn observe(
    inner: &Arc<KernelInner>,
    session: &SessionId,
) -> TurnResult<ModelLiveStream> {
    let lease = ObserverLease::acquire(inner, ObserverKind::Session)?;
    let channel = inner.model_live.channel(session);
    let receiver = channel.snapshots.subscribe();
    let state = (Arc::downgrade(inner), channel, receiver, lease, true);
    Ok(stream::unfold(
        state,
        |(weak, channel, mut receiver, lease, mut initial)| async move {
            loop {
                let inner = weak.upgrade()?;
                if !initial {
                    tokio::select! {
                        () = inner.stop_worker.cancelled() => return None,
                        result = receiver.changed() => { if result.is_err() { return None; } }
                    }
                }
                initial = false;
                let snapshot = receiver.borrow_and_update().clone();
                if let Some(snapshot) = snapshot {
                    let item = inner.observation_retention.retain_model(snapshot);
                    return Some((item, (weak, channel, receiver, lease, false)));
                }
            }
        },
    )
    .boxed())
}
