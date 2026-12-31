//! Caller-bound Session access, independent of draft identity and execution residency.
use super::{
    Arc, LocalSessionHandle, LocalSessionService, Result, SessionError, StoreRecentSessionCursor,
};

impl LocalSessionService {
    pub(super) fn visibility_changes(&self) -> futures_util::stream::BoxStream<'static, ()> {
        use futures_util::StreamExt as _;
        let locations = self.services.resolver.as_ref().map_or_else(
            || futures_util::stream::pending().boxed(),
            |resolver| resolver.visibility_changes(&self.origin),
        );
        let Some(policy) = self.services.protection.clone() else {
            return locations;
        };
        let mut protection = policy.catalog_generation();
        let policies = async_stream::stream! {
            let interval = std::time::Duration::from_secs(1);
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                let current = policy.catalog_generation();
                if !protection.as_ref().zip(current.as_ref())
                    .is_some_and(|(a,b)| std::sync::Arc::ptr_eq(a,b)) {
                    protection = current;
                    yield ();
                }
            }
        };
        futures_util::stream::select(locations, policies).boxed()
    }
    pub(super) fn protect_header(
        &self,
        header: &rsi_agent_session_protocol::SessionHeader,
    ) -> Result<Option<tokio_util::sync::CancellationToken>> {
        self.protect_scope(header.protection())
    }
    pub(super) fn protect_scope(
        &self,
        scope: Option<&rsi_agent_session_protocol::SessionProtectionScope>,
    ) -> Result<Option<tokio_util::sync::CancellationToken>> {
        match scope {
            None => Ok(None),
            Some(scope) => self
                .services
                .protection
                .as_ref()
                .ok_or(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))?
                .view(scope, &self.origin)
                .map(Some),
        }
    }

    pub(super) fn check_origin(&self) -> Result<()> {
        if self.origin.is_revoked() {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        Ok(())
    }
    pub(super) fn admit(
        &self,
        location: &rsi_workspace_protocol::ExecutionLocation,
    ) -> Result<Option<rsi_execution::ExecutionOperation>> {
        admit_execution(self.services.resolver.as_ref(), &self.origin, location)
    }
    pub(super) fn bind_handle(
        &self,
        handle: &Arc<LocalSessionHandle>,
    ) -> Result<Arc<LocalSessionHandle>> {
        handle.protection_lease_for(&self.origin)?;
        let _admission = self.admit(handle.coordinates.location())?;
        if matches!(
            (&self.origin, &handle.origin),
            (
                rsi_api_protocol::CallOrigin::Local,
                rsi_api_protocol::CallOrigin::Local
            )
        ) && !handle.private_owner
        {
            return Ok(handle.clone());
        }
        Ok(Arc::new(LocalSessionHandle {
            origin: self.origin.clone(),
            private_owner: false,
            ..(**handle).clone()
        }))
    }
}
pub(super) fn credential_device(
    origin: &rsi_api_protocol::CallOrigin,
) -> Result<Option<&rsi_api_protocol::DeviceId>> {
    match origin {
        rsi_api_protocol::CallOrigin::Local => Ok(None),
        rsi_api_protocol::CallOrigin::Device(d) => Ok(Some(&d.id)),
        rsi_api_protocol::CallOrigin::Ingress(_) => {
            Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
        }
    }
}

pub(super) fn credential_is_host_owner(
    origin: &rsi_api_protocol::CallOrigin,
    slot: Option<&'static str>,
    context: Option<&rsi_meta::Context>,
) -> Result<bool> {
    if matches!(origin, rsi_api_protocol::CallOrigin::Local) {
        return Ok(true);
    }
    let Some((slot, devices)) = slot.zip(context.and_then(
        rsi_meta::Context::lookup_local::<rsi_api_protocol::DeviceAdministrationContract>,
    )) else {
        return Ok(false);
    };
    devices
        .owns_managed_slot(slot, origin)
        .map_err(SessionError::Api)
}

impl LocalSessionHandle {
    pub(super) fn credential_is_host_owner(&self) -> Result<bool> {
        credential_is_host_owner(
            &self.origin,
            self.services.browser_slot,
            self.services.plugin_context.as_ref(),
        )
    }

    pub(super) fn require_host_owner(&self) -> Result<()> {
        if self.credential_is_host_owner()? {
            Ok(())
        } else {
            Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
        }
    }

    pub(super) fn protection_lease_for(
        &self,
        origin: &rsi_api_protocol::CallOrigin,
    ) -> Result<Option<tokio_util::sync::CancellationToken>> {
        match &self.scope {
            None => Ok(None),
            Some(scope) => self
                .services
                .protection
                .as_ref()
                .ok_or(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))?
                .view(scope, origin)
                .map(Some),
        }
    }
    pub(super) fn admit_mutation(&self) -> Result<Option<rsi_execution::ExecutionOperation>> {
        if self.scope.is_some() && !self.private_owner {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        self.admit()
    }

    pub(super) fn execution_lease(&self) -> Result<Option<rsi_execution::ExecutionLease>> {
        if let Some(resolver) = &self.services.resolver {
            resolver
                .lease(self.origin.clone(), self.coordinates.location())
                .map(Some)
                .map_err(SessionError::Api)
        } else {
            require_native(self.coordinates.location())?;
            Ok(None)
        }
    }
    pub(super) fn bind_submission(
        session: rsi_agent_turn_protocol::SubmitSession,
        execution: Option<rsi_execution::ExecutionLease>,
    ) -> Result<rsi_agent_turn_protocol::SubmitSession> {
        let Some(execution) = execution else {
            require_native(session.header().coordinates().location())?;
            return Ok(session);
        };
        session
            .with_execution(execution)
            .map_err(super::map_turn_error)
    }
    pub(super) fn admit(&self) -> Result<Option<rsi_execution::ExecutionOperation>> {
        if !self.private_owner {
            self.protection_lease_for(&self.origin)?;
        }
        admit_execution(
            self.services.resolver.as_ref(),
            &self.origin,
            self.coordinates.location(),
        )
    }
}
pub(super) fn admit_execution(
    resolver: Option<&Arc<dyn rsi_execution::ExecutionResolver>>,
    origin: &rsi_api_protocol::CallOrigin,
    location: &rsi_workspace_protocol::ExecutionLocation,
) -> Result<Option<rsi_execution::ExecutionOperation>> {
    if origin.is_revoked() {
        return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
    }
    match resolver {
        Some(resolver) => resolver
            .admit(origin, location)
            .map(Some)
            .map_err(SessionError::Api),
        None if *location == rsi_workspace_protocol::ExecutionLocation::Local => Ok(None),
        None => Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable)),
    }
}

pub(super) fn require_native(location: &rsi_workspace_protocol::ExecutionLocation) -> Result<()> {
    if *location == rsi_workspace_protocol::ExecutionLocation::Local {
        Ok(())
    } else {
        Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))
    }
}
pub(super) enum RecentStart<'a> {
    Page(Option<&'a super::RecentSessionCursor>),
    Observer(Option<StoreRecentSessionCursor>),
}

impl LocalSessionService {
    pub(super) fn visibility(&self) -> Result<rsi_execution::ExecutionVisibility> {
        self.check_origin()?;
        match &self.services.resolver {
            Some(resolver) => resolver.visibility(&self.origin).map_err(SessionError::Api),
            None => Ok(rsi_execution::ExecutionVisibility::new(
                rsi_execution::ExecutionLocations::only(std::collections::BTreeSet::from([
                    rsi_workspace_protocol::ExecutionLocation::Local,
                ]))
                .expect("one location"),
                rsi_execution::ExecutionOperation::new(()),
            )),
        }
    }
    pub(super) async fn visible_recent<T, F>(
        &self,
        after: Option<&super::RecentSessionCursor>,
        limit: usize,
        edited_domain: Option<&'static str>,
        project: impl FnMut(super::SessionSummary) -> F + Send,
        position: fn(&T) -> StoreRecentSessionCursor,
    ) -> Result<(Vec<T>, Option<super::RecentSessionCursor>)>
    where
        F: Future<Output = Result<T>> + Send,
    {
        let (sessions, next) = self
            .scan_recent(
                RecentStart::Page(after),
                limit,
                edited_domain,
                project,
                |_| true,
            )
            .await?;
        let next = if let Some(cut) = next {
            let visible = sessions
                .last()
                .map(position)
                .or_else(|| after.and_then(|a| a.after.clone()));
            Some(
                self.cursor_book()?
                    .issue(&self.origin, cut, visible, after, edited_domain)?,
            )
        } else {
            if let Some(after) = after {
                self.cursor_book()?.retire(&self.origin, after);
            }
            None
        };
        Ok((sessions, next))
    }

    fn cursor_book(&self) -> Result<std::sync::MutexGuard<'_, RecentCursors>> {
        self.recent_cursors
            .lock()
            .map_err(|_| SessionError::Backend("recent cursors unavailable".into()))
    }

    pub(super) async fn scan_recent<T, F>(
        &self,
        start: RecentStart<'_>,
        limit: usize,
        edited_domain: Option<&'static str>,
        mut project: impl FnMut(super::SessionSummary) -> F + Send,
        include: fn(&T) -> bool,
    ) -> Result<(Vec<T>, Option<StoreRecentSessionCursor>)>
    where
        F: Future<Output = Result<T>> + Send,
    {
        let visibility = self.visibility()?;
        let (mut cursor, mut remaining) = match start {
            RecentStart::Page(after) => {
                let cut = after
                    .map(|token| self.cursor_book()?.read(&self.origin, token, edited_domain))
                    .transpose()?;
                (cut, Some(128))
            }
            RecentStart::Observer(cut) => (cut, None),
        };
        let mut sessions = Vec::new();
        let mut leases = Vec::new();
        loop {
            let page = self
                .services
                .store
                .list_recent_sessions(
                    visibility.locations(),
                    cursor.as_ref(),
                    limit,
                    edited_domain,
                )
                .await
                .map_err(super::map_store_error)?;
            page.validate(cursor.as_ref(), limit)
                .map_err(super::map_store_error)?;
            let count = page.sessions.len();
            cursor = if page.has_more {
                page.sessions.last().map(super::SessionSummary::cursor)
            } else {
                None
            };
            for (index, row) in page.sessions.into_iter().enumerate() {
                let lease = match self.protect_header(&row.header) {
                    Ok(lease) => lease,
                    Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized)) => continue,
                    Err(_) => {
                        return Err(SessionError::Api(rsi_api_protocol::ApiError::Unavailable));
                    }
                };
                let last = (sessions.len() + 1 == limit && index + 1 < count).then(|| row.cursor());
                let item = project(row).await?;
                if !include(&item) {
                    continue;
                }
                leases.extend(lease);
                sessions.push(item);
                if last.is_some() {
                    cursor = last;
                    break;
                }
            }
            if sessions.len() == limit || cursor.is_none() {
                break;
            }
            if let Some(pages) = &mut remaining {
                *pages -= 1;
                if *pages == 0 {
                    break;
                }
            }
        }
        self.check_origin()?;
        if leases
            .iter()
            .any(tokio_util::sync::CancellationToken::is_cancelled)
        {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        Ok((sessions, cursor))
    }
}

pub(super) struct StreamRead {
    pub(super) activity: rsi_session_protocol::SessionLifecycleActivity,
    protected: Option<tokio_util::sync::CancellationToken>,
}

impl LocalSessionHandle {
    pub(super) fn begin_stream(
        &self,
    ) -> Result<(StreamRead, Option<rsi_execution::ExecutionOperation>)> {
        let protected = self.protection_lease_for(&self.origin)?;
        let admission = admit_execution(
            self.services.resolver.as_ref(),
            &self.origin,
            self.coordinates.location(),
        )?;
        if self.services.projection_stopped.is_cancelled() {
            return Err(SessionError::ShuttingDown);
        }
        let activity = self.lifecycle.read()?;
        Ok((
            StreamRead {
                activity,
                protected,
            },
            admission,
        ))
    }

    // Drop closes the demand channel between items and the reply receiver
    // during a read. Only the worker owns the source and its read guard.
    pub(super) fn guard_stream<T: Send + 'static>(
        &self,
        read: StreamRead,
        stream: impl futures_util::Stream<Item = Result<T>> + Send + 'static,
    ) -> futures_util::stream::BoxStream<'static, Result<T>> {
        use futures_util::{StreamExt as _, future::OptionFuture};
        use tokio_util::sync::CancellationToken;
        // Retain only access, never the draft handle or composition pin.
        let resolver = self.services.resolver.clone();
        let origin = self.origin.clone();
        let location = self.coordinates.location().clone();
        let StreamRead {
            activity,
            protected,
        } = read;
        let retiring = activity.retiring().clone();
        let stopped = self.services.projection_stopped.clone();
        let (demand, mut requests) =
            tokio::sync::mpsc::channel::<tokio::sync::oneshot::Sender<Option<Result<T>>>>(1);
        let worker_stopped = stopped.clone();
        let worker_protected = protected.clone();
        let worker_revoked = origin.revoked_token().cloned();
        self.services.execution.spawn_detached(async move {
            let read = activity;
            let cancelled = async {
                tokio::select! {
                    biased;
                    () = read.retiring().cancelled() => {},
                    () = worker_stopped.cancelled() => {},
                    Some(()) = OptionFuture::from(worker_protected.as_ref().map(CancellationToken::cancelled)) => {},
                    Some(()) = OptionFuture::from(worker_revoked.as_ref().map(CancellationToken::cancelled)) => {},
                }
            };
            tokio::pin!(stream, cancelled);
            loop {
                let request = tokio::select! {
                    biased;
                    () = &mut cancelled => break,
                    request = requests.recv() => request,
                };
                let Some(mut reply) = request else {
                    break;
                };
                let item = tokio::select! {
                    biased;
                    () = &mut cancelled => break,
                    () = reply.closed() => break,
                    item = stream.next() => item,
                };
                let finished = item.as_ref().is_none_or(Result::is_err);
                if reply.send(item).is_err() || finished {
                    break;
                }
            }
        });
        Box::pin(async_stream::stream! {
            let cancellation = || {
                if protected.as_ref().is_some_and(CancellationToken::is_cancelled)
                    || origin.is_revoked()
                {
                    Some(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))
                } else if retiring.is_cancelled() || stopped.is_cancelled() {
                    Some(SessionError::ShuttingDown)
                } else {
                    None
                }
            };
            let admit = || admit_execution(resolver.as_ref(), &origin, &location);
            let error = loop {
                if let Some(error) = cancellation() { break error; }
                if let Err(error) = admit() { break error; }
                // The consumer cannot request another item until the previous
                // request has left the channel and its reply has arrived.
                let (reply, receive) = tokio::sync::oneshot::channel();
                if demand.try_send(reply).is_err() {
                    break cancellation().unwrap_or(SessionError::ShuttingDown);
                }
                let response = receive.await;
                if let Some(error) = cancellation() { break error; }
                let item = match response {
                    Ok(Some(item)) => item,
                    Ok(None) => return,
                    Err(_) => break SessionError::ShuttingDown,
                };
                match admit().and(item) {
                    Ok(value) => yield Ok(value),
                    Err(error) => break error,
                }
            };
            // A consumer may retain the final error indefinitely without polling EOF.
            drop(demand);
            yield Err(error);
        })
    }
}

#[derive(Default)]
pub(super) struct RecentCursors {
    cuts: std::collections::VecDeque<RecentCut>,
}
struct RecentCut {
    principal: Option<rsi_api_protocol::DeviceId>,
    edited_domain: Option<&'static str>,
    issued: super::RecentSessionCursor,
    cut: super::StoreRecentSessionCursor,
    expires: tokio::time::Instant,
}
impl RecentCursors {
    fn read(
        &self,
        origin: &rsi_api_protocol::CallOrigin,
        cursor: &super::RecentSessionCursor,
        edited_domain: Option<&str>,
    ) -> Result<super::StoreRecentSessionCursor> {
        cursor.validate()?;
        let index = self.lookup(origin, cursor, edited_domain)?;
        Ok(self.cuts[index].cut.clone())
    }
    fn lookup(
        &self,
        origin: &rsi_api_protocol::CallOrigin,
        cursor: &super::RecentSessionCursor,
        edited_domain: Option<&str>,
    ) -> Result<usize> {
        let principal = credential_device(origin)?;
        self.cuts
            .iter()
            .position(|c| {
                c.principal.as_ref() == principal
                    && c.edited_domain == edited_domain
                    && &c.issued == cursor
                    && c.expires > tokio::time::Instant::now()
            })
            .ok_or_else(|| {
                SessionError::Invalid(
                    "recent cursor expired or belongs to another caller; refresh explicitly".into(),
                )
            })
    }
    fn retire(
        &mut self,
        origin: &rsi_api_protocol::CallOrigin,
        cursor: &super::RecentSessionCursor,
    ) {
        let Ok(principal) = credential_device(origin) else {
            return;
        };
        self.cuts
            .retain(|cut| cut.principal.as_ref() != principal || &cut.issued != cursor);
    }
    fn issue(
        &mut self,
        origin: &rsi_api_protocol::CallOrigin,
        cut: super::StoreRecentSessionCursor,
        visible: Option<rsi_session_protocol::RecentSessionPosition>,
        predecessor: Option<&super::RecentSessionCursor>,
        edited_domain: Option<&'static str>,
    ) -> Result<super::RecentSessionCursor> {
        let now = tokio::time::Instant::now();
        self.cuts.retain(|c| c.expires > now);
        let principal = credential_device(origin)?;
        let replace = if let Some(cursor) = predecessor {
            Some(self.lookup(origin, cursor, edited_domain)?)
        } else {
            let mut own = self
                .cuts
                .iter()
                .enumerate()
                .filter(|(_, c)| c.principal.as_ref() == principal);
            match own.next() {
                Some((first, _))
                    if self.cuts.len() == 128
                        || 1 + rsi_counters::observe!(Counting, own.count()) >= 8 =>
                {
                    Some(first)
                }
                None if self.cuts.len() == 128 => return Err(SessionError::Capacity),
                _ => None,
            }
        };
        let mut entropy = [0u8; 16];
        getrandom::fill(&mut entropy)
            .map_err(|_| SessionError::Backend("cursor entropy unavailable".into()))?;
        let issued = super::RecentSessionCursor {
            token: hex::encode(entropy),
            after: visible,
        };
        if let Some(index) = replace {
            self.cuts.remove(index);
        }
        self.cuts.push_back(RecentCut {
            principal: principal.cloned(),
            edited_domain,
            issued: issued.clone(),
            cut,
            expires: now + std::time::Duration::from_mins(5),
        });
        Ok(issued)
    }
}

#[cfg(test)]
mod recent_tests {
    use super::*;
    use rsi_api_protocol::{AuthenticatedDevice, CallOrigin, DeviceId};
    fn origin(id: u8) -> CallOrigin {
        CallOrigin::Device(AuthenticatedDevice::new(
            DeviceId::from_bytes([id; 16]),
            tokio_util::sync::CancellationToken::new(),
        ))
    }
    fn cut() -> super::super::StoreRecentSessionCursor {
        super::super::StoreRecentSessionCursor {
            created_at_ms: 1,
            session_id: rsi_agent_session_protocol::SessionId::new("hidden").unwrap(),
        }
    }
    #[tokio::test(start_paused = true)]
    async fn retained_cuts_enforce_principal_capacity_successors_and_expiry() {
        let mut book = RecentCursors::default();
        let owner = origin(1);
        let first = book.issue(&owner, cut(), None, None, None).unwrap();
        assert!(book.read(&origin(2), &first, None).is_err());
        assert!(book.read(&owner, &first, Some("rsi.schedule")).is_err());
        let mut forged = first.clone();
        forged.after = Some(rsi_session_protocol::RecentSessionPosition {
            created_at_ms: 2,
            session_id: rsi_agent_session_protocol::SessionId::new("forged").unwrap(),
        });
        assert!(book.read(&owner, &forged, None).is_err());
        for _ in 0..8 {
            book.issue(&owner, cut(), None, None, None).unwrap();
        }
        assert_eq!(book.cuts.len(), 8);
        assert!(book.read(&owner, &first, None).is_err());
        for id in 2..=121 {
            book.issue(&origin(id), cut(), None, None, None).unwrap();
        }
        assert_eq!(book.cuts.len(), 128);
        let retained = book.cuts.back().unwrap().issued.clone();
        assert!(matches!(
            book.issue(&origin(122), cut(), None, None, None),
            Err(SessionError::Capacity)
        ));
        let next = book
            .issue(&origin(121), cut(), None, Some(&retained), None)
            .unwrap();
        assert_eq!(book.cuts.len(), 128);
        assert!(book.read(&origin(121), &retained, None).is_err());
        assert!(book.read(&origin(121), &next, None).is_ok());
        tokio::time::advance(std::time::Duration::from_mins(5)).await;
        assert!(book.read(&origin(121), &next, None).is_err());
        book.issue(&origin(122), cut(), None, None, None).unwrap();
        assert_eq!(book.cuts.len(), 1);
    }
    #[tokio::test(start_paused = true)]
    async fn completed_read_retires_an_expired_cut_without_authorizing_a_successor() {
        let mut book = RecentCursors::default();
        let owner = origin(1);
        let token = book.issue(&owner, cut(), None, None, None).unwrap();
        book.read(&owner, &token, None).unwrap();
        tokio::time::advance(std::time::Duration::from_secs(301)).await;
        assert!(book.read(&owner, &token, None).is_err());
        book.retire(&origin(2), &token);
        assert_eq!(book.cuts.len(), 1);
        book.retire(&owner, &token);
        assert!(book.cuts.is_empty());
    }
}
