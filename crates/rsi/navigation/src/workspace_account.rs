use super::{
    ApiError, Arc, BoxFuture, CallOrigin, Document, DocumentChange, ExecutionCoordinates,
    Navigation, Result, SessionId, WorkspaceAccount, WorkspaceError, WorkspaceId,
};
use futures_util::StreamExt;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

type MetadataAdmission = (
    rsi_execution::ExecutionOperation,
    Option<tokio_util::sync::CancellationToken>,
);

pub(super) struct PendingAttach {
    workspace: WorkspaceId,
    coordinates: ExecutionCoordinates,
    session: SessionId,
    admission: MetadataAdmission,
    reply: tokio::sync::oneshot::Sender<Result<()>>,
}

impl std::fmt::Debug for PendingAttach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingAttach")
            .field("workspace", &self.workspace)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl PendingAttach {
    fn fail(self, error: ApiError) {
        let _ = self.reply.send(Err(error));
    }
}

/// Account and partition metadata for an already authorized Session header.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceCatalogMetadata {
    /// Current registration and committed position, when explicitly enrolled.
    pub account: Option<(WorkspaceId, usize)>,
    /// Whether the Session is archived.
    pub archived: bool,
    /// Whether the Session is pinned.
    pub pinned: bool,
    /// Latest partition change used for archive and pin ordering.
    pub partition_revision: Option<u64>,
    /// Persisted Session title, when one was set.
    pub title: Option<String>,
}

/// Outcome of a shared Workspace Session account move.
#[derive(Debug, Eq, PartialEq)]
pub enum WorkspaceMoveOutcome {
    /// The order is durable, including an unchanged move.
    Applied(rsi_workspace_protocol::WorkspaceRecord),
    /// The selected Workspace is not registered.
    UnknownWorkspace,
    /// The Session or anchor does not belong to this account.
    InvalidMember,
}

impl Document {
    pub(super) fn membership(
        &self,
        workspace: Option<WorkspaceId>,
        session: &SessionId,
    ) -> Option<WorkspaceId> {
        workspace.filter(|id| {
            self.workspace_orders
                .get(id)
                .is_some_and(|account| account.members.contains(session))
        })
    }
    pub(super) fn validate_orders(&self) -> Result<usize> {
        let mut known = HashSet::new();
        for order in self.workspace_orders.values() {
            if order.updated_at_ms > rsi_workspace_protocol::MAXIMUM_WORKSPACE_TIMESTAMP_MS
                || order.members.iter().any(|id| !known.insert(id))
            {
                return Err(ApiError::Invalid(
                    "invalid Workspace Session account order".into(),
                ));
            }
            if known.len() > 8192 {
                return Err(ApiError::Invalid(
                    "at most 8192 workspace order references".into(),
                ));
            }
        }
        Ok(known.len())
    }

    pub(super) fn project_orders(
        &self,
        changes: Vec<(WorkspaceId, Option<Vec<SessionId>>)>,
    ) -> Result<DocumentChange> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("navigation revision exhausted".into()))?;
        let mut change = DocumentChange {
            revision,
            counts: self.counts,
            records: vec![],
            orders: Vec::with_capacity(changes.len()),
        };
        for (id, members) in changes {
            let account = match members {
                Some(members) => Some(WorkspaceAccount {
                    updated_at_ms: account_time()?,
                    members,
                }),
                None => None,
            };
            change.set_account(self, id, account);
        }
        if change.counts.order_members > 8192 {
            return Err(ApiError::Invalid(
                "at most 8192 workspace order references".into(),
            ));
        }
        Ok(change)
    }
}

pub(super) fn account_time() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ApiError::Unavailable)?
        .as_millis()
        .try_into()
        .map_err(|_| ApiError::Unavailable)
}

impl DocumentChange {
    pub(super) fn set_account(
        &mut self,
        document: &Document,
        id: WorkspaceId,
        account: Option<WorkspaceAccount>,
    ) {
        let previous = document.workspace_orders.get(&id);
        self.counts.order_members -= previous.map_or(0, |row| row.members.len());
        self.counts.order_members += account.as_ref().map_or(0, |row| row.members.len());
        self.orders.push((id, account));
    }
}

impl Navigation {
    pub(super) async fn discard_accounts(
        self: &Arc<Self>,
        retired: Vec<WorkspaceId>,
    ) -> Result<()> {
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _writer = owner
                    .writer
                    .acquire()
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let current = owner.document();
                let removals: Vec<_> = retired
                    .into_iter()
                    .filter(|id| current.workspace_orders.contains_key(id))
                    .map(|id| (id, None))
                    .collect();
                if !removals.is_empty() {
                    let change = current.project_orders(removals)?;
                    drop(current);
                    owner.publish(change).await?;
                }
                Ok(())
            })
        })?
        .await
    }

    pub(super) async fn reconcile_accounts(self: &Arc<Self>) -> Result<()> {
        let document = self.document();
        let mut retired = Vec::new();
        for id in document.workspace_orders.keys() {
            if matches!(
                self.workspace.get(id).await,
                Err(WorkspaceError::Unknown(_))
            ) {
                retired.push(id.clone());
            }
        }
        drop(document);
        if !retired.is_empty() {
            self.discard_accounts(retired).await?;
        }
        Ok(())
    }

    /// Joins an authorized header page to the current accounts, in input order.
    pub async fn workspace_catalog_metadata(
        &self,
        sessions: &[rsi_agent_store_protocol::StoreRecentSession],
    ) -> Result<Vec<WorkspaceCatalogMetadata>> {
        let document = self.document();
        let mut rows: Vec<_> = sessions
            .iter()
            .map(|session| {
                let metadata = document.records.get(session.header.session_id());
                WorkspaceCatalogMetadata {
                    account: None,
                    archived: metadata.is_some_and(|row| row.archived),
                    pinned: metadata.is_some_and(|row| row.pinned),
                    partition_revision: metadata.and_then(|row| row.partition_revision),
                    title: metadata
                        .and_then(|row| row.metadata.title.as_ref())
                        .or(session.prompt_title.as_ref())
                        .cloned(),
                }
            })
            .collect();
        if sessions.is_empty() || document.workspace_orders.is_empty() {
            return Ok(rows);
        }
        let page: HashMap<_, _> = sessions
            .iter()
            .enumerate()
            .map(|(i, session)| (session.header.session_id(), i))
            .collect();
        let mut candidates = Vec::new();
        for (id, order) in &document.workspace_orders {
            for (position, member) in order.members.iter().enumerate() {
                if let Some(&index) = page.get(member) {
                    rows[index].account = Some((id.clone(), position));
                    candidates.push(index);
                }
            }
        }
        // A replacement registration at the same directory has a new identity.
        drop(document);
        let mut checked = self.workspace_lookups(
            candidates
                .into_iter()
                .map(|index| (index, Some(sessions[index].header.coordinates()))),
        );
        while let Some((index, registered)) = checked.next().await {
            let registered = registered?;
            if rows[index].account.as_ref().map(|(id, _)| id) != registered.as_ref() {
                rows[index].account = None;
            }
        }
        Ok(rows)
    }

    /// Last committed membership change of this registration, including an empty account.
    pub fn workspace_changed_at(&self, workspace: &WorkspaceId) -> Option<u64> {
        self.document()
            .workspace_orders
            .get(workspace)
            .map(|row| row.updated_at_ms)
    }

    /// Reads authorized identities in this registration's committed order.
    pub fn workspace_members(
        self: &Arc<Self>,
        origin: CallOrigin,
        workspace: &rsi_workspace_protocol::WorkspaceRecord,
    ) -> Result<BoxFuture<'static, Result<(Vec<SessionId>, Option<u64>)>>> {
        let admission = self
            .resolver
            .admit(&origin, workspace.coordinates.location())?;
        let id = workspace.id.clone();
        let coordinates = workspace.coordinates.clone();
        self.run_read(move |owner| {
            Box::pin(async move {
                let _admission = admission;
                let document = owner.document();
                let mut result = Vec::new();
                let mut leases = Vec::new();
                if let Some(members) = document.workspace_orders.get(&id) {
                    for member in &members.members {
                        if let Some(row) =
                            super::visible_summary(owner.store.session_summary(member).await)?
                            && row.header.coordinates() == &coordinates
                            && owner.retain_scope_view(
                                row.header.protection(),
                                &origin,
                                &mut leases,
                            )?
                        {
                            result.push(member.clone());
                        }
                    }
                }
                super::finish_scope(&origin, &leases)?;
                Ok((
                    result,
                    document
                        .workspace_orders
                        .get(&id)
                        .map(|row| row.updated_at_ms),
                ))
            })
        })
    }

    /// Tests membership in this registration's committed account.
    pub fn workspace_contains(&self, workspace: &WorkspaceId, session: &SessionId) -> bool {
        self.document()
            .workspace_orders
            .get(workspace)
            .is_some_and(|account| account.members.contains(session))
    }

    /// Enrolls the Session in the registration for its execution directory.
    ///
    /// # Panics
    /// The accepted task panics if a prior task poisoned the attachment queue.
    pub fn attach_workspace_session(
        self: &Arc<Self>,
        origin: CallOrigin,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<BoxFuture<'static, Result<()>>> {
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let header = owner
                    .metadata_header(&session)
                    .await?
                    .ok_or(ApiError::Unavailable)?;
                let admission = owner.admit_metadata(&header, &origin)?;
                let (reply, result) = tokio::sync::oneshot::channel();
                let first = {
                    let mut pending = owner
                        .pending_attaches
                        .lock()
                        .expect("attachment queue poisoned");
                    let first = pending.is_empty();
                    pending.push(PendingAttach {
                        workspace,
                        coordinates: header.coordinates().clone(),
                        session,
                        admission,
                        reply,
                    });
                    first
                };
                if first {
                    let permit = owner.writer.acquire().await;
                    let batch = std::mem::take(
                        &mut *owner
                            .pending_attaches
                            .lock()
                            .expect("attachment queue poisoned"),
                    );
                    match permit {
                        Ok(_permit) => owner.commit_attaches(batch).await,
                        Err(_) => {
                            for item in batch {
                                item.fail(ApiError::ShuttingDown);
                            }
                        }
                    }
                }
                result.await.unwrap_or(Err(ApiError::ShuttingDown))
            })
        })
    }

    async fn commit_attaches(&self, batch: Vec<PendingAttach>) {
        let current = self.document();
        let mut membership: HashMap<_, _> = batch
            .iter()
            .map(|item| (item.session.clone(), None))
            .collect();
        for (workspace, account) in &current.workspace_orders {
            for session in &account.members {
                if let Some(former) = membership.get_mut(session) {
                    *former = Some(workspace.clone());
                }
            }
        }

        let mut registrations = HashMap::new();
        let mut orders: BTreeMap<WorkspaceId, VecDeque<SessionId>> = BTreeMap::new();
        let order = |id: &WorkspaceId| {
            current
                .workspace_orders
                .get(id)
                .map_or_else(VecDeque::new, |record| record.members.clone().into())
        };
        let mut count = current.counts.order_members;
        let mut accepted = Vec::with_capacity(batch.len());
        for item in batch {
            let registration = match registrations.entry(item.workspace.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                    self.workspace
                        .get(&item.workspace)
                        .await
                        .map(|record| record.coordinates)
                        .map_err(|error| match error {
                            WorkspaceError::Unknown(_) => {
                                ApiError::Invalid("unknown Workspace".into())
                            }
                            _ => ApiError::Unavailable,
                        }),
                ),
            };
            match registration {
                Err(error) => {
                    item.fail(error.clone());
                    continue;
                }
                Ok(coordinates) if *coordinates != item.coordinates => {
                    item.fail(ApiError::Invalid(
                        "Session belongs to another directory".into(),
                    ));
                    continue;
                }
                Ok(_) => {}
            }
            let former = membership.get_mut(&item.session).expect("batch member");
            if former.as_ref() != Some(&item.workspace) {
                if let Some(id) = former.as_ref() {
                    orders
                        .entry(id.clone())
                        .or_insert_with_key(order)
                        .retain(|id| id != &item.session);
                } else if count == 8192 {
                    item.fail(ApiError::Invalid(
                        "at most 8192 workspace order references".into(),
                    ));
                    continue;
                } else {
                    count += 1;
                }
                *former = Some(item.workspace.clone());
                orders
                    .entry(item.workspace)
                    .or_insert_with_key(order)
                    .push_front(item.session);
            }
            accepted.push((item.admission, item.reply));
        }
        let outcome = if orders.is_empty() {
            Ok(())
        } else {
            let changes = orders
                .into_iter()
                .map(|(id, members)| (id, (!members.is_empty()).then(|| Vec::from(members))))
                .collect();
            let change = current.project_orders(changes);
            drop(current);
            match change {
                Ok(change) => self.publish(change).await.map(|_| ()),
                Err(error) => Err(error),
            }
        };
        for (_admission, reply) in accepted {
            let _ = reply.send(outcome.clone());
        }
    }

    /// Moves a durable Session inside its exact shared Workspace account.
    /// Uses the ordinary writer; an accepted commit survives loss of its waiter.
    pub fn insert_workspace_session_before(
        self: &Arc<Self>,
        origin: CallOrigin,
        workspace: WorkspaceId,
        session: SessionId,
        before: Option<SessionId>,
    ) -> Result<BoxFuture<'static, Result<WorkspaceMoveOutcome>>> {
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _permit = owner
                    .writer
                    .acquire()
                    .await
                    .map_err(|_| ApiError::ShuttingDown)?;
                let record = match owner.workspace.get(&workspace).await {
                    Ok(record) => record,
                    Err(WorkspaceError::Unknown(_)) => {
                        return Ok(WorkspaceMoveOutcome::UnknownWorkspace);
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
                let Some(account) = current.workspace_orders.get(&workspace) else {
                    return Ok(WorkspaceMoveOutcome::InvalidMember);
                };
                let members = &account.members;
                let mut admissions = [None, None];
                let mut positions = [0, members.len()];
                for (index, id) in std::iter::once(&session)
                    .chain(before.as_ref().filter(|id| *id != &session))
                    .enumerate()
                {
                    let Some(position) = members.iter().position(|member| member == id) else {
                        return Ok(WorkspaceMoveOutcome::InvalidMember);
                    };
                    positions[index] = position;
                    let Some(header) = owner.metadata_header(id).await? else {
                        return Ok(WorkspaceMoveOutcome::InvalidMember);
                    };
                    if header.coordinates() != &record.coordinates {
                        return Ok(WorkspaceMoveOutcome::InvalidMember);
                    }
                    // The retained authority must cover the commit, not only the membership read.
                    admissions[index] = Some(owner.admit_metadata(&header, &origin)?);
                }
                if before.as_ref() == Some(&session) {
                    return Ok(WorkspaceMoveOutcome::Applied(record));
                }
                let [from, at] = positions;
                if from + 1 != at {
                    let mut order = members.clone();
                    let session = order.remove(from);
                    order.insert(if at > from { at - 1 } else { at }, session);
                    let change = current.project_orders(vec![(workspace, Some(order))])?;
                    drop(current);
                    owner.publish(change).await?;
                }
                Ok(WorkspaceMoveOutcome::Applied(record))
            })
        })
    }
}
