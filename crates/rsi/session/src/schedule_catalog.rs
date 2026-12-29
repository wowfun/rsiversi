use super::{LocalSessionService, Result, SessionError, map_store_error, map_turn_error};
use futures_util::StreamExt as _;
use rsi_agent_schedule::{SCHEDULE_DOMAIN, ScheduleState};
use rsi_agent_session_protocol::{
    CommandArguments, CommandRevision, ContributionId, DomainRequestId, SessionCommandInvocation,
    SessionId,
};
use rsi_session_protocol::{
    RecentSessionCursor, SCHEDULE_CATALOG_PAGE_SIZE, ScheduleCatalogStream, ScheduleCatalogUpdate,
    ScheduledSession,
};

type DeliveryWatch = tokio::sync::watch::Receiver<rsi_agent_schedule::DeliveryHolds>;

pub(super) enum TaskAction<'a> {
    Delete(&'a rsi_session_protocol::ScheduledTaskDeletion),
    Run(&'a rsi_session_protocol::ScheduledTaskId),
}

impl LocalSessionService {
    pub(super) async fn edit_reminder(&self, action: TaskAction<'_>) -> Result<bool> {
        use rsi_agent_schedule::{SCHEDULE_DELETE, SCHEDULE_RUN};
        let (session, id, operation, command) = match action {
            TaskAction::Delete(task) => (
                &task.session_id,
                &task.expected.id,
                "delete",
                SCHEDULE_DELETE,
            ),
            TaskAction::Run(task) => (&task.session_id, &task.id, "run", SCHEDULE_RUN),
        };
        // Sample existing owners before this management request attaches its own handle.
        let attached = command == SCHEDULE_DELETE && self.lifecycles.attached(session);
        let handle = self.attach_local(session).await?;
        let _operation = handle.admit_mutation()?;
        let _activity = handle.begin_activity()?;
        let mut notify = command == SCHEDULE_DELETE
            && (attached
                || self
                    .projection_service
                    .resident_composition(session)
                    .is_ok_and(|state| {
                        matches!(
                            state,
                            rsi_agent_turn_protocol::ResidentComposition::Resident { .. }
                        )
                    }));
        loop {
            let Some((control_seq, row)) = self
                .turns
                .domain_state(session, SCHEDULE_DOMAIN)
                .await
                .map_err(map_turn_error)?
            else {
                return Ok(false);
            };
            let state =
                ScheduleState::from_snapshot(&row.snapshot).map_err(SessionError::Backend)?;
            let Some(index) = state.reminders.iter().position(|r| &r.id == id) else {
                return Ok(false);
            };
            if let TaskAction::Delete(task) = action
                && state.reminders[index] != task.expected
            {
                return Err(SessionError::Invalid(
                    "The reminder changed. Review the current reminder before deleting".into(),
                ));
            }
            // The control cut fixes the ordering and identity of all sixteen slots.
            let invocation = SessionCommandInvocation {
                command: ContributionId::new(command).expect("registered command"),
                request_id: DomainRequestId::new(format!(
                    "schedule-{operation}-{control_seq}-{index}-{notify}"
                ))
                .expect("bounded Schedule identity"),
                expected_revision: CommandRevision::Durable { control_seq },
                arguments: CommandArguments::new(if command == SCHEDULE_DELETE {
                    serde_json::json!({"id":id,"notify":notify})
                } else {
                    serde_json::json!({"id":id})
                })
                .map_err(|e| SessionError::Invalid(e.to_string()))?,
            };
            match handle.dispatch_command(invocation).await {
                Ok(_) => return Ok(true),
                Err(SessionError::CommandRevisionConflict { .. }) => {}
                Err(SessionError::Capacity) if notify => notify = false,
                Err(error) => return Err(error),
            }
        }
    }

    pub(super) fn navigation(&self) -> Option<std::sync::Arc<rsi_navigation::Navigation>> {
        self.plugin_context
            .as_ref()?
            .lookup_local::<rsi_navigation::NavigationContract>()
    }
    fn schedule_controller(
        &self,
    ) -> Option<std::sync::Arc<dyn rsi_agent_schedule::ScheduleController>> {
        self.plugin_context
            .as_ref()?
            .lookup_local::<rsi_agent_schedule::ScheduleControllerContract>()
    }

    pub(super) async fn catalog_page(
        &self,
        after: Option<&RecentSessionCursor>,
        archived: Option<&rsi_navigation::ArchivedSessions>,
    ) -> Result<rsi_session_protocol::ScheduleCatalogPage> {
        use rsi_agent_schedule::SCHEDULE_DOMAIN;
        let controller = self
            .schedule_controller()
            .map(|owner| owner.delivery_holds());
        let (sessions, next) = self
            .visible_recent(
                after,
                SCHEDULE_CATALOG_PAGE_SIZE,
                Some(SCHEDULE_DOMAIN),
                |summary| self.scheduled_session(summary, archived, controller.as_ref()),
                |group| group.position.clone(),
            )
            .await?;
        Ok(rsi_session_protocol::ScheduleCatalogPage { sessions, next })
    }

    async fn schedule_state_at(
        &self,
        session: &SessionId,
        cut: Option<u64>,
    ) -> Result<ScheduleState> {
        let page = self
            .store
            .read_domain_states(session, cut, Some(SCHEDULE_DOMAIN))
            .await
            .map_err(map_store_error)?;
        let row = page
            .states
            .into_iter()
            .next()
            .ok_or_else(|| SessionError::NotFound("Schedule domain".into()))?;
        ScheduleState::from_snapshot(&row.snapshot).map_err(SessionError::Backend)
    }

    pub(super) async fn reminder_history(
        &self,
        task: rsi_session_protocol::ScheduledTaskId,
    ) -> Result<rsi_session_protocol::ScheduledTaskHistory> {
        use rsi_session_protocol::SessionReads;
        let lease = self.acquire(self.origin.clone(), &task.session_id).await?;
        let state = self.schedule_state_at(&task.session_id, None).await?;
        if lease.is_retiring() {
            return Err(SessionError::ShuttingDown);
        }
        let deliveries = state
            .into_deliveries(&task.id)
            .ok_or_else(|| SessionError::NotFound("Scheduled task".into()))?;
        Ok(rsi_session_protocol::ScheduledTaskHistory { deliveries })
    }

    pub(super) async fn clear_completed(
        &self,
        groups: Vec<rsi_session_protocol::InactiveSchedules>,
    ) -> Result<usize> {
        use rsi_session_protocol::SessionHandle;
        let mut deleted = 0;
        for group in groups {
            let handle = self.attach_local(&group.session_id).await?;
            let cut = self
                .store
                .read_watermarks(&group.session_id)
                .await
                .map_err(map_store_error)?
                .durable_control_seq;
            let count = group.ids.len();
            handle
                .execute_command(SessionCommandInvocation {
                    command: ContributionId::new(rsi_agent_schedule::SCHEDULE_DELETE_INACTIVE)
                        .expect("registered command"),
                    request_id: DomainRequestId::new(format!("schedule-clear-{cut}"))
                        .expect("bounded Schedule identity"),
                    expected_revision: CommandRevision::Durable { control_seq: cut },
                    arguments: CommandArguments::new(serde_json::json!({"ids": group.ids}))
                        .map_err(|error| SessionError::Invalid(error.to_string()))?,
                })
                .await?;
            deleted += count;
        }
        Ok(deleted)
    }

    async fn scheduled_session(
        &self,
        summary: super::SessionSummary,
        archived: Option<&rsi_navigation::ArchivedSessions>,
        holds: Option<&DeliveryWatch>,
    ) -> Result<ScheduledSession> {
        let position = summary.cursor();
        let state = self
            .schedule_state_at(&position.session_id, Some(summary.durable_control_seq))
            .await?;
        let exhausted = state.exhausted();
        let holds = holds.map(|rx| rx.borrow());
        let held = holds
            .as_ref()
            .and_then(|sessions| sessions.get(&position.session_id));
        let pending = state.pending_id().cloned();
        let reminders = state
            .reminders
            .into_iter()
            .map(|rule| rsi_session_protocol::ScheduledReminder {
                executing: held.is_some_and(|ids| ids.contains(&rule.id))
                    || pending.as_ref() == Some(&rule.id),
                rule,
            })
            .collect();
        Ok(rsi_session_protocol::ScheduledSession {
            archived: archived.is_some_and(|ids| ids.contains(&position.session_id)),
            position,
            exhausted,
            reminders,
        })
    }

    pub(super) fn observe_catalog(&self) -> Result<ScheduleCatalogStream> {
        self.check_origin()?;
        let mut schedule_edits = self
            .projection_service
            .watch_edited_domain(rsi_agent_schedule::SCHEDULE_DOMAIN)
            .map_err(map_turn_error)?;
        let mut visibility = self.visibility_changes();
        let revoked = self.origin.revoked_token().cloned();
        let stopped = self.projection_stopped.clone();
        let cancelled = async move {
            match revoked {
                Some(device) => tokio::select! {
                    () = device.cancelled() => {},
                    () = stopped.cancelled() => {},
                },
                None => stopped.cancelled().await,
            }
        };
        let mut registry = self
            .plugin_context
            .as_ref()
            .map(|ctx| ctx.runtime().subscribe());
        let service = self.clone();
        Ok(async_stream::try_stream! {
            // Keep a digest per page; prompt text lives only in the page being yielded.
            let mut digests: Vec<[u8; 32]> = Vec::new();
            let mut initial = true;
            loop {
                let mut count = 0u32;
                let mut changed = initial;
                // Subscribe before the snapshot so edits during the scan wake the next pass.
                let navigation = service.navigation();
                let controller = service.schedule_controller();
                let mut holds = controller.as_ref().map(|owner| owner.delivery_holds());
                let mut archive_changes = navigation.as_ref().map(|owner| owner.archive_changes());
                let archived = navigation.as_ref().map(|owner| owner.archived_sessions());
                let mut cursor = None;
                loop {
                    let (sessions, next) = service.scan_recent(
                        super::access::RecentStart::Observer(cursor),
                        SCHEDULE_CATALOG_PAGE_SIZE,
                        Some(rsi_agent_schedule::SCHEDULE_DOMAIN),
                        |summary| service.scheduled_session(summary, archived.as_ref(), holds.as_ref()),
                        |group| !group.reminders.is_empty(),
                    ).await?;
                    if sessions.is_empty() { break; }
                    let digest = rsi_agent_session_protocol::transient_digest(&sessions);
                    let index = count;
                    count = count.checked_add(1).ok_or(SessionError::Capacity)?;
                    if digests.get(index as usize) != Some(&digest) {
                        if let Some(slot) = digests.get_mut(index as usize) {
                            *slot = digest;
                        } else {
                            digests.push(digest);
                        }
                        changed = true;
                        yield ScheduleCatalogUpdate::Page { index, sessions };
                    }
                    cursor = next;
                    if cursor.is_none() { break; }
                }
                drop(archived);
                if changed || digests.len() != count as usize {
                    digests.truncate(count as usize);
                    yield ScheduleCatalogUpdate::Complete { pages: count };
                }
                initial = false;
                loop {
                    tokio::select! {
                        update = schedule_edits.next() => if update.is_some() { break; } else { return; },
                        _ = async { holds.as_mut().expect("available controller").changed().await }, if count != 0 && holds.is_some() => break,
                        update = visibility.next() => if update.is_some() { break; } else { return; },
                        _ = async { archive_changes.as_mut().expect("available owner").changed().await }, if count != 0 && archive_changes.is_some() => break,
                        change = async { registry.as_mut().expect("plugin context").changed().await }, if registry.is_some() => {
                            if change.is_err() { return; }
                            match (controller.as_ref(), service.schedule_controller()) {
                                (None, None) => {}
                                (Some(old), Some(current)) if std::sync::Arc::ptr_eq(old, &current) => {}
                                _ => break,
                            }
                            match (navigation.as_ref(), service.navigation()) {
                                (None, None) => {},
                                (Some(old), Some(current)) if std::sync::Arc::ptr_eq(old, &current) => {},
                                _ => break,
                            }
                        }
                    }
                }
            }
        }
        .take_until(cancelled)
        .boxed())
    }
}
