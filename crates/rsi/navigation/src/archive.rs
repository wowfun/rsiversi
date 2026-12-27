use super::{ApiError, Arc, CallOrigin, Navigation, Result, SessionId};
use rsi_agent_session_protocol::SessionHeader;
use rsi_agent_store_protocol::{
    StoreAgentDescendantStatus, StoreAgentSessionStatus, StoreAgentSubtreeSnapshot,
};
use rsi_navigation_api::{ArchiveActivity, ArchiveItem};

fn running(status: &StoreAgentSessionStatus) -> bool {
    status.has_open_turn || status.has_active_activation || status.has_waking_message
}

fn active_subagents(
    tree: &StoreAgentSubtreeSnapshot,
) -> impl Iterator<Item = &StoreAgentDescendantStatus> {
    tree.descendants
        .iter()
        .filter(|child| running(&child.status) && tree.activation_owns(child))
}

pub(super) enum ArchiveUpdate {
    Unknown(Arc<super::Document>),
    Active(Vec<ArchiveActivity>),
    Applied(Arc<super::Document>, bool),
}

impl Navigation {
    pub(super) fn can_archive(&self, origin: &CallOrigin) -> Result<bool> {
        if matches!(origin, CallOrigin::Local) {
            return Ok(true);
        }
        let Some((context, slot)) = &self.archive_host else {
            return Ok(false);
        };
        let Some(devices) =
            context.lookup_local::<rsi_api_protocol::DeviceAdministrationContract>()
        else {
            return Ok(false);
        };
        devices.owns_managed_slot(slot, origin)
    }

    /// Admit the local operator or managed browser owner.
    pub fn require_archive_owner(&self, origin: &CallOrigin) -> Result<()> {
        if self.can_archive(origin)? {
            Ok(())
        } else {
            Err(ApiError::Unauthorized)
        }
    }

    pub(super) fn service<C: rsi_meta::LocalContract>(&self) -> Option<Arc<C::Service>> {
        self.archive_host.as_ref()?.0.lookup_local::<C>()
    }

    fn background_scope(
        &self,
        header: &SessionHeader,
    ) -> Result<Option<(Arc<dyn rsi_jobs::Jobs>, rsi_jobs::JobScopeAuthority)>> {
        let Some(jobs) = self.service::<rsi_jobs::JobsContract>() else {
            return Ok(None);
        };
        let fingerprint = header.fingerprint();
        let id = rsi_agent_turn_protocol::session_job_scope(fingerprint)
            .map_err(|_| ApiError::Unavailable)?;
        Ok(jobs.find_scope(&id).map(|scope| (jobs, scope)))
    }

    pub(super) async fn archive_activity(
        &self,
        header: &SessionHeader,
    ) -> Result<Vec<ArchiveActivity>> {
        let session = header.session_id();
        let tree = self
            .store
            .read_agent_subtree_snapshot(session)
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let mut activity = Vec::new();
        let children: Vec<_> = active_subagents(&tree)
            .map(|child| ArchiveItem {
                id: child.status.session_id.to_string(),
                label: child.task_name.clone(),
            })
            .collect();
        if !children.is_empty() {
            activity.push(ArchiveActivity::Subagent { items: children });
        }
        let mut active = if tree.session.has_open_turn
            && let Some(turns) = self.service::<rsi_agent_turn_protocol::TurnJobsContract>()
        {
            turns
                .active_jobs(session)
                .map_err(|_| ApiError::Unavailable)?
        } else {
            Vec::new()
        };
        if let Some((jobs, scope)) = self.background_scope(header)? {
            active.extend(jobs.active(&scope).map_err(|_| ApiError::Unavailable)?);
        }
        if !active.is_empty() {
            activity.push(ArchiveActivity::Job {
                items: active
                    .into_iter()
                    .map(|job| ArchiveItem {
                        id: job.id,
                        label: job.label,
                    })
                    .collect(),
            });
        }
        if running(&tree.session) {
            activity.push(ArchiveActivity::Turn);
        }
        if let Some(schedules) = self.service::<rsi_agent_schedule::ScheduleControllerContract>() {
            let items: Vec<_> = schedules
                .archive_activity(session)
                .await
                .map_err(|_| ApiError::Unavailable)?
                .into_iter()
                .map(|(id, label)| ArchiveItem {
                    id: id.to_string(),
                    label,
                })
                .collect();
            if !items.is_empty() {
                activity.push(ArchiveActivity::Schedule { items });
            }
        }
        Ok(activity)
    }

    pub(super) fn archive_record(
        self: &Arc<Self>,
        origin: CallOrigin,
        request: rsi_navigation_api::ArchiveRequest,
    ) -> Result<super::BoxFuture<'static, Result<rsi_navigation_api::MetadataEditResult>>> {
        self.require_archive_owner(&origin)?;
        self.run_mutation(move |owner| {
            Box::pin(async move {
                match owner
                    .apply_archive(&origin, &request.session, request.action)
                    .await?
                {
                    ArchiveUpdate::Applied(document, _) => {
                        let metadata = document
                            .records
                            .get(&request.session)
                            .map(|row| row.metadata.clone())
                            .unwrap_or_default();
                        Ok(Ok(rsi_navigation_api::MetadataReceipt {
                            revision: document.revision.to_string(),
                            session: request.session,
                            metadata,
                        }))
                    }
                    ArchiveUpdate::Active(activity) => Ok(Err(activity)),
                    ArchiveUpdate::Unknown(_) => {
                        Err(ApiError::Invalid("Session is not available".into()))
                    }
                }
            })
        })
    }

    pub(super) fn archive_workspace(
        self: &Arc<Self>,
        origin: CallOrigin,
        request: rsi_navigation_api::ArchiveWorkspaceRequest,
    ) -> Result<super::BoxFuture<'static, Result<rsi_navigation_api::ArchiveWorkspaceResult>>> {
        self.require_archive_owner(&origin)?;
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _permit = owner
                    .writer
                    .acquire()
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let record = match owner.workspace.get(&request.workspace).await {
                    Ok(record) => record,
                    Err(rsi_workspace_protocol::WorkspaceError::Unknown(_)) => {
                        return Err(ApiError::Invalid("unknown Workspace".into()));
                    }
                    Err(_) => return Err(ApiError::Unavailable),
                };
                let visibility = owner.resolver.visibility(&origin)?;
                if !visibility
                    .locations()
                    .contains(record.coordinates.location())
                {
                    return Err(ApiError::Unauthorized);
                }
                let current = owner.document();
                let members: Vec<SessionId> = current
                    .workspace_orders
                    .get(&request.workspace)
                    .map(|account| {
                        account
                            .members
                            .iter()
                            .filter(|id| !current.records.get(*id).is_some_and(|row| row.archived))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                let mut targets = Vec::with_capacity(members.len());
                let mut admissions = Vec::with_capacity(members.len());
                for session in members {
                    let Some(header) = owner.metadata_header(&session).await? else {
                        continue;
                    };
                    if header.coordinates() != &record.coordinates {
                        continue;
                    }
                    match owner.admit_metadata(&header, &origin) {
                        Ok(admission) => {
                            admissions.push(admission);
                            targets.push((session, header));
                        }
                        Err(ApiError::Unauthorized) => continue,
                        Err(error) => return Err(error),
                    }
                }
                if targets.is_empty() {
                    return Ok(Ok(rsi_navigation_api::ArchiveWorkspaceReceipt {
                        revision: current.revision.to_string(),
                        archived_count: 0,
                    }));
                }
                if !request.stop_activity {
                    let mut conflicts = Vec::new();
                    for (session, header) in &targets {
                        let activity = owner.archive_activity(header).await?;
                        if !activity.is_empty() {
                            conflicts.push(rsi_navigation_api::ArchiveWorkspaceConflict {
                                session: session.clone(),
                                activity,
                            });
                        }
                    }
                    if !conflicts.is_empty() {
                        return Ok(Err(conflicts));
                    }
                }
                let ids: Vec<SessionId> = targets.iter().map(|(id, _)| id.clone()).collect();
                let Some(change) = current.project_archive_batch(&ids)? else {
                    return Ok(Ok(rsi_navigation_api::ArchiveWorkspaceReceipt {
                        revision: current.revision.to_string(),
                        archived_count: 0,
                    }));
                };
                let archived_count = u32::try_from(change.records.len()).unwrap_or(u32::MAX);
                drop(current);
                let document = owner.publish(change).await?;
                drop(admissions);
                if request.stop_activity {
                    for (session, header) in &targets {
                        if let Err(error) = owner.stop_background_jobs(header) {
                            eprintln!("Session {session} archived; stopping background jobs failed: {error}");
                        }
                        if let Err(error) = owner.stop_session_work(origin.clone(), session).await {
                            eprintln!("Session {session} archived; stopping Session activity failed: {error}");
                        }
                    }
                }
                Ok(Ok(rsi_navigation_api::ArchiveWorkspaceReceipt {
                    revision: document.revision.to_string(),
                    archived_count,
                }))
            })
        })
    }

    pub(super) async fn apply_archive(
        &self,
        origin: &CallOrigin,
        session: &SessionId,
        action: rsi_navigation_api::ArchiveAction,
    ) -> Result<ArchiveUpdate> {
        let _permit = self
            .writer
            .acquire()
            .await
            .map_err(|_| ApiError::ShuttingDown)?;
        let current = self.document();
        let previous = current.records.get(session);
        let archived = previous.is_some_and(|row| row.archived);
        let restore = action == rsi_navigation_api::ArchiveAction::Restore;
        let header = self.metadata_header(session).await?;
        let _admission = match &header {
            Some(header) => Some(self.admit_metadata(header, origin)?),
            None if restore && archived && matches!(origin, CallOrigin::Local) => None,
            None if restore && archived => {
                return Err(ApiError::Invalid("Session is not available".into()));
            }
            None => return Ok(ArchiveUpdate::Unknown(current)),
        };
        let desired = !restore;
        if archived == desired {
            Ok(ArchiveUpdate::Applied(current, false))
        } else {
            let mut metadata = previous.map(|row| row.metadata.clone()).unwrap_or_default();
            metadata.archived = desired;
            metadata.pinned = false;
            drop(current);
            let document = match self
                .commit_edit(
                    origin,
                    session,
                    header.as_ref(),
                    archived,
                    &metadata,
                    action == rsi_navigation_api::ArchiveAction::StopAndArchive,
                )
                .await?
            {
                Ok(document) => document,
                Err(activity) => return Ok(ArchiveUpdate::Active(activity)),
            };
            Ok(ArchiveUpdate::Applied(document, true))
        }
    }

    /// Runs under the navigation writer so restoration cannot race the stop.
    pub(super) async fn commit_edit(
        &self,
        origin: &CallOrigin,
        session: &SessionId,
        header: Option<&SessionHeader>,
        was_archived: bool,
        metadata: &super::SessionMetadata,
        stop_activity: bool,
    ) -> Result<std::result::Result<Arc<super::Document>, Vec<ArchiveActivity>>> {
        let archive_changed = was_archived != metadata.archived;
        let archiving = header.filter(|_| archive_changed && metadata.archived);
        if let Some(header) = archiving
            && !stop_activity
        {
            let activity = self.archive_activity(header).await?;
            if !activity.is_empty() {
                return Ok(Err(activity));
            }
        }
        let document = self.write_metadata(session, metadata).await?;
        if let Some(header) = archiving
            && stop_activity
        {
            if let Err(error) = self.stop_background_jobs(header) {
                eprintln!("Session {session} archived; stopping background jobs failed: {error}");
            }
            if let Err(error) = self.stop_session_work(origin.clone(), session).await {
                eprintln!("Session {session} archived; stopping Session activity failed: {error}");
            }
        }
        Ok(Ok(document))
    }

    async fn stop_session_work(&self, origin: CallOrigin, session: &SessionId) -> Result<()> {
        const STOP: rsi_agent_turn_protocol::CancelTarget =
            rsi_agent_turn_protocol::CancelTarget::Session { keep_inbox: false };
        let failure =
            || ApiError::Backend("Session archived, but some work could not be stopped".into());
        let tree = self
            .store
            .read_agent_subtree_snapshot(session)
            .await
            .map_err(|_| failure())?;
        let service = self
            .service::<rsi_session_protocol::SessionIngressContract>()
            .map(|ingress| ingress.scoped(origin));
        let mut result = Ok(());
        for id in running(&tree.session)
            .then_some(session)
            .into_iter()
            .chain(active_subagents(&tree).map(|child| &child.status.session_id))
        {
            let cancel = async {
                let handle = service
                    .as_ref()
                    .ok_or_else(failure)?
                    .attach(id)
                    .await
                    .map_err(|_| failure())?;
                handle.cancel(STOP, None).await.map_err(|_| failure())?;
                Ok(())
            }
            .await;
            result = result.and(cancel);
        }
        result
    }

    fn stop_background_jobs(&self, header: &SessionHeader) -> Result<()> {
        let failure = || ApiError::Unavailable;
        let mut result = Ok(());
        if let Some((jobs, scope)) = self.background_scope(header).map_err(|_| failure())? {
            for row in jobs.roster(&scope).map_err(|_| failure())? {
                if !row.status.is_terminal()
                    && let Some(origin) = row.origin
                {
                    result = result.and(
                        jobs.request_stop(&scope, &row.id, &origin)
                            .map_err(|_| failure()),
                    );
                }
            }
        }
        result
    }
}
