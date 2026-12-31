use super::{
    ApiError, Arc, BoxFuture, CallOrigin, Document, DocumentChange, ExecutionCoordinates,
    Navigation, Result, SessionId, WorkspaceAccount, WorkspaceError, WorkspaceId,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
};

pub(super) type Membership = HashMap<SessionId, (WorkspaceId, Reverse<usize>)>;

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

/// Outcome of a shared Workspace Session account move.
#[derive(Debug, Eq, PartialEq)]
pub enum WorkspaceMoveOutcome {
    /// The order is durable, including an unchanged move.
    Applied(rsi_workspace_protocol::WorkspaceRecord),
    /// The selected Workspace is not registered.
    UnknownWorkspace,
    /// The Session or anchor does not belong to this account and partition.
    InvalidMember,
}

impl WorkspaceAccount {
    pub(super) fn index_from(
        &self,
        workspace: &WorkspaceId,
        existing: usize,
        index: &mut Membership,
    ) {
        index.extend(
            self.members
                .iter()
                .rev()
                .enumerate()
                .skip(existing)
                .map(|(rank, id)| (id.clone(), (workspace.clone(), Reverse(rank)))),
        );
    }
}

impl Document {
    pub(super) fn account_member(
        &self,
        session: &SessionId,
    ) -> Option<&(WorkspaceId, Reverse<usize>)> {
        if self.counts.order_members == 0 {
            return None;
        }
        self.members
            .get_or_init(|| {
                let mut members = HashMap::with_capacity(self.counts.order_members);
                for (workspace, account) in &self.workspace_orders {
                    account.index_from(workspace, 0, &mut members);
                }
                Arc::new(members)
            })
            .get(session)
    }

    pub(super) fn membership(&self, session: &SessionId) -> Option<&WorkspaceId> {
        self.account_member(session).map(|(workspace, _)| workspace)
    }

    pub(super) fn validate_orders(&self) -> Result<usize> {
        let mut known = HashSet::new();
        for order in self.workspace_orders.values() {
            if order.members.len() > 8192 - known.len() {
                return Err(ApiError::Invalid(
                    "at most 8192 workspace order references".into(),
                ));
            }
            known.reserve(order.members.len());
            if order.updated_at_ms > rsi_workspace_protocol::MAXIMUM_WORKSPACE_TIMESTAMP_MS
                || order.members.iter().any(|id| !known.insert(id))
            {
                return Err(ApiError::Invalid(
                    "invalid Workspace Session account order".into(),
                ));
            }
        }
        Ok(known.len())
    }

    pub(super) fn project_orders(
        &self,
        changes: impl IntoIterator<Item = (WorkspaceId, Option<Vec<SessionId>>)>,
    ) -> Result<DocumentChange> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("navigation revision exhausted".into()))?;
        let changes = changes.into_iter();
        let mut change = DocumentChange {
            revision,
            counts: self.counts,
            orders: Vec::with_capacity(changes.size_hint().0),
            ..DocumentChange::default()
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
        self.orders.push((id, account.map(Arc::new)));
    }
}

impl Navigation {
    pub(super) async fn discard_accounts(
        self: &Arc<Self>,
        retired: Vec<WorkspaceId>,
    ) -> Result<()> {
        self.run_mutation(move |owner| {
            Box::pin(async move {
                let _writer = owner.write_permit().await?;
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

    /// Registration of an explicitly enrolled Session, independent of its current main folder.
    pub fn workspace_of(&self, session: &SessionId) -> Option<WorkspaceId> {
        self.document().membership(session).cloned()
    }

    /// Tests membership in this registration's committed account.
    pub fn workspace_contains(&self, workspace: &WorkspaceId, session: &SessionId) -> bool {
        self.document().membership(session) == Some(workspace)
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
                    let permit = owner.write_permit().await;
                    let batch = std::mem::take(
                        &mut *(owner.pending_attaches.lock()).expect("attachment queue poisoned"),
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

    async fn has_initial_registration(&self, session: &SessionId, workspace: &WorkspaceId) -> bool {
        let Ok(page) = self
            .store
            .read_controls(
                session,
                0,
                1,
                rsi_agent_session_protocol::MAXIMUM_DOMAIN_CONTROL_BYTES,
            )
            .await
        else {
            return false;
        };
        matches!(page.records.first().map(rsi_agent_session_protocol::AgentControlRecord::body),
            Some(rsi_agent_session_protocol::AgentControlRecordBody::DomainStateCommitted { commit })
                if commit.source().workspace_environment() == Some(workspace))
    }

    async fn commit_attaches(&self, batch: Vec<PendingAttach>) {
        let current = self.document();
        let mut destinations = HashMap::new();
        let mut registrations = HashMap::new();
        let mut orders: BTreeMap<WorkspaceId, Vec<SessionId>> = BTreeMap::new();
        let mut prepends_only = true;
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
                Ok(coordinates)
                    if *coordinates != item.coordinates
                        && (coordinates.location() != item.coordinates.location()
                            || !self
                                .has_initial_registration(&item.session, &item.workspace)
                                .await) =>
                {
                    item.fail(ApiError::Invalid(
                        "Session belongs to another directory".into(),
                    ));
                    continue;
                }
                Ok(_) => {}
            }
            let former = destinations
                .get(&item.session)
                .or_else(|| current.membership(&item.session));
            if former != Some(&item.workspace) {
                if let Some(id) = former {
                    prepends_only = false;
                    orders
                        .entry(id.clone())
                        .or_default()
                        .retain(|id| id != &item.session);
                } else if count == 8192 {
                    item.fail(ApiError::Invalid(
                        "at most 8192 workspace order references".into(),
                    ));
                    continue;
                } else {
                    count += 1;
                }
                destinations.insert(item.session.clone(), item.workspace.clone());
                orders.entry(item.workspace).or_default().push(item.session);
            }
            accepted.push((item.admission, item.reply));
        }
        let outcome = if orders.is_empty() {
            Ok(())
        } else {
            let changes = orders.into_iter().map(|(id, mut members)| {
                members.reverse();
                if let Some(old) = current.workspace_orders.get(&id) {
                    if prepends_only {
                        members.extend_from_slice(&old.members);
                    } else {
                        members.extend(
                            old.members
                                .iter()
                                .filter(|id| !destinations.contains_key(*id))
                                .cloned(),
                        );
                    }
                }
                (id, (!members.is_empty()).then_some(members))
            });
            let change = current.project_orders(changes);
            drop(current);
            match change {
                Ok(mut change) => {
                    change.prepends_only = prepends_only;
                    self.publish(change).await.map(|_| ())
                }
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
                let _permit = owner.write_permit().await?;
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
                    if header.coordinates().location() != record.coordinates.location() {
                        return Ok(WorkspaceMoveOutcome::InvalidMember);
                    }
                    // The retained authority must cover the commit, not only the membership read.
                    admissions[index] = Some(owner.admit_metadata(&header, &origin)?);
                }
                if before.as_ref() == Some(&session) {
                    return Ok(WorkspaceMoveOutcome::Applied(record));
                }
                if let Some(anchor) = &before {
                    let partition = |id: &SessionId| {
                        current
                            .records
                            .get(id)
                            .map(|row| (row.pinned, row.archived))
                            .unwrap_or_default()
                    };
                    if partition(&session) != partition(anchor) {
                        return Ok(WorkspaceMoveOutcome::InvalidMember);
                    }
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
