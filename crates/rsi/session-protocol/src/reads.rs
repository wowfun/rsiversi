use super::{Result, SessionError};
use async_trait::async_trait;
use rsi_agent_session_protocol::{SessionHeader, SessionId};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Revocation signals for idle resources, without retaining finite read activity.
#[derive(Clone, Debug)]
pub struct SessionReadFence {
    service: CancellationToken,
    lifecycle: CancellationToken,
    protection: Option<CancellationToken>,
}
impl SessionReadFence {
    /// Wait for service shutdown, Session retirement or protected View revocation.
    pub async fn retired(&self) {
        use futures_util::future::OptionFuture;
        tokio::select! {
            biased;
            () = self.service.cancelled() => {},
            () = self.lifecycle.cancelled() => {},
            Some(()) = OptionFuture::from(self.protection.as_ref().map(CancellationToken::cancelled)) => {},
        }
    }
    /// Check the owning signals before publishing a resource.
    pub fn is_retiring(&self) -> bool {
        self.service.is_cancelled()
            || self.lifecycle.is_cancelled()
            || self
                .protection
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
    }
}

/// Current Session/Header correlation, never an authentication credential.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionTarget {
    /// Exact Session identity.
    pub session_id: SessionId,
    /// Canonical Header fingerprint observed by the caller.
    pub header_key: String,
}
impl SessionTarget {
    /// Validate the bounded fingerprint before service or filesystem work.
    pub fn validate(&self) -> Result<()> {
        if self.header_key.len() != 64
            || !self
                .header_key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(SessionError::Invalid(
                "invalid Session Header fingerprint".into(),
            ));
        }
        Ok(())
    }
}

/// Finite read binding retaining the actual unpublished draft activity owner.
pub struct SessionReadLease {
    header: Arc<SessionHeader>,
    fence: SessionReadFence,
    _activity: Box<dyn Send + Sync>,
    lifecycle: crate::SessionLifecycleActivity,
}
impl fmt::Debug for SessionReadLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionReadLease")
            .field("session", self.header.session_id())
            .finish_non_exhaustive()
    }
}
impl SessionReadLease {
    /// Construct from an already validated Header and its provider-owned activity.
    pub fn new(
        header: Arc<SessionHeader>,
        service: CancellationToken,
        protection: Option<CancellationToken>,
        activity: impl Send + Sync + 'static,
        lifecycle: crate::SessionLifecycleActivity,
    ) -> Self {
        Self {
            header,
            fence: SessionReadFence {
                service,
                lifecycle: lifecycle.retiring().clone(),
                protection,
            },
            _activity: Box::new(activity),
            lifecycle,
        }
    }
    /// Exact Header held at read admission.
    pub fn header(&self) -> &SessionHeader {
        &self.header
    }
    /// Synchronously rejects a closed Session generation or revoked read scope.
    pub fn is_retiring(&self) -> bool {
        self.fence.is_retiring()
    }
    /// Borrow the retirement signals. A clone can outlive the finite read.
    pub fn fence(&self) -> &SessionReadFence {
        &self.fence
    }
    pub(crate) fn promote(&mut self) -> Result<()> {
        self.lifecycle.promote()
    }
}

/// Trusted server-side binding and finite lifetime service; it grants no API access.
#[async_trait]
pub trait SessionReads: fmt::Debug + Send + Sync + 'static {
    /// Acquire the Header/activity under the actual trusted ingress caller's location access.
    async fn acquire(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        target: SessionReadTarget<'_>,
    ) -> Result<SessionReadLease>;
}

/// Which Header the trusted read adapter needs at admission.
#[derive(Clone, Copy, Debug)]
pub enum SessionReadTarget<'a> {
    /// Current Header for the Session to which the server-side UI source is bound.
    Bound(&'a SessionId),
    /// Exact Session and Header previously observed by an external caller.
    Observed(&'a SessionTarget),
}
impl<'a> From<&'a SessionTarget> for SessionReadTarget<'a> {
    fn from(target: &'a SessionTarget) -> Self {
        Self::Observed(target)
    }
}

/// Nominal Local contract available to server-side read adapters.
#[derive(Debug)]
pub struct SessionReadContract;
impl rsi_meta_contract::LocalContract for SessionReadContract {
    const KEY: &'static str = "rsi.session.read";
    type Service = dyn SessionReads;
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt as _;
    use std::sync::Arc;

    #[tokio::test]
    async fn standing_waiter_observes_service_and_protection_revocation() {
        for protected in [false, true] {
            let service = CancellationToken::new();
            let protection = protected.then(CancellationToken::new);
            let fence = SessionReadFence {
                service: service.clone(),
                protection: protection.clone(),
                lifecycle: CancellationToken::new(),
            };
            let wait = fence.retired();
            tokio::pin!(wait);
            assert!(futures_util::poll!(&mut wait).is_pending());
            protection.as_ref().unwrap_or(&service).cancel();
            assert!(fence.is_retiring());
            assert_eq!(wait.now_or_never(), Some(()));
        }
    }

    #[test]
    fn session_retirement_is_immediately_visible_to_a_waiter() {
        use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings};
        let header = SessionHeader::new_local(
            SessionId::new("read-fence").unwrap(),
            1,
            "/workspace",
            AgentPresetId::new("test").unwrap(),
            FrozenAgentSettings::new(
                "test",
                "",
                rsi_ai_protocol::ModelRef::new("test", "model").unwrap(),
                rsi_sandbox::SandboxMode::ReadOnly,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let gate = Arc::new(crate::SessionLifecycle::default());
        let lease = SessionReadLease::new(
            Arc::new(header),
            CancellationToken::new(),
            None,
            (),
            gate.attach().unwrap().read().unwrap(),
        );
        assert!(!lease.is_retiring());
        assert!(lease.fence().retired().now_or_never().is_none());
        let closing = crate::SessionLifecycle::close_many(&[gate]).unwrap();
        assert!(lease.is_retiring());
        assert!(lease.fence().retired().now_or_never().is_some());
        drop(lease);
        drop(closing);
    }
}
