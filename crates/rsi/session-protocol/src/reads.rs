use super::Result;
use async_trait::async_trait;
use rsi_agent_session_protocol::{SessionHeader, SessionId, SessionPermission};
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

/// Single, read-only object within the leased Session workspace.
#[derive(Debug)]
pub struct SessionFileGrant {
    lease: SessionReadLease,
    path: rsi_files_protocol::RelativePath,
}

impl SessionFileGrant {
    /// Consumes one admission. The lease must cover all reads of this exact object.
    pub fn into_parts(self) -> (SessionReadLease, rsi_files_protocol::RelativePath) {
        (self.lease, self.path)
    }
}

/// Trusted server-side binding and finite lifetime service; it grants no API access.
#[async_trait]
pub trait SessionReads: fmt::Debug + Send + Sync + 'static {
    /// Acquire the Header/activity under the actual trusted ingress caller's location access.
    async fn acquire(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        session_id: &SessionId,
    ) -> Result<SessionReadLease>;

    /// Read the current permission alongside its Header. No selection means Header defaults.
    async fn acquire_with_permission(
        &self,
        _origin: rsi_api_protocol::CallOrigin,
        _session_id: &SessionId,
    ) -> Result<(SessionReadLease, Option<SessionPermission>)> {
        Err(crate::SessionError::Api(
            rsi_api_protocol::ApiError::Unavailable,
        ))
    }

    /// Grant a regular-file read at this exact host and relative path.
    async fn acquire_file(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        session_id: &SessionId,
        location: &rsi_workspace_protocol::ExecutionLocation,
        path: rsi_files_protocol::RelativePath,
    ) -> Result<SessionFileGrant> {
        let lease = self.acquire(origin, session_id).await?;
        if path.as_bytes().is_empty() || lease.header().coordinates().location() != location {
            return Err(crate::SessionError::Invalid(
                "file outside Session scope".into(),
            ));
        }
        Ok(SessionFileGrant { lease, path })
    }

    /// Admit one operator workspace mutation under the effective Session policy.
    /// Read providers grant no writes unless they implement this operation.
    async fn acquire_for_workspace_write(
        &self,
        _origin: rsi_api_protocol::CallOrigin,
        _session_id: &SessionId,
    ) -> Result<Option<SessionReadLease>> {
        Ok(None)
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
