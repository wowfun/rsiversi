use super::{
    ApiError, Arc, BoxFuture, CallOrigin, Document, Navigation, Result, SessionId, navigation_entry,
};
use futures_util::StreamExt;
use rsi_agent_store_protocol::{MAXIMUM_ACCESS_SESSIONS, StoreOrderSeed};
use rsi_navigation_api::{
    OrderMember, OrderMembership, OrderScope, OrderSeed, SummaryPage, SummaryRequest,
};

impl Navigation {
    /// Reads complete manual-order membership from one Store snapshot.
    ///
    /// # Panics
    /// Panics if the Store violates its bounded membership contract or an internal
    /// account projection fails to assign an admitted member a position.
    pub fn order_seed(
        self: &Arc<Self>,
        origin: &rsi_api_protocol::CallOrigin,
        scope: OrderScope,
    ) -> Result<BoxFuture<'static, Result<OrderSeed>>> {
        let visibility = self.resolver.visibility(origin)?;
        let origin = origin.clone();
        self.run_read(move |owner| {
            Box::pin(async move {
                let document = owner.document();
                if scope.coordinates().is_some_and(|coordinates| {
                    !visibility.locations().contains(coordinates.location())
                }) {
                    return Err(ApiError::Unauthorized);
                }
                let membership = match owner
                    .store
                    .session_order_seed(visibility.locations(), scope.coordinates())
                    .await
                    .map_err(|_| ApiError::Unavailable)?
                {
                    StoreOrderSeed::TooLarge => OrderMembership::TooLarge,
                    StoreOrderSeed::Available { members, groups } => {
                        let mut created = Vec::new();
                        let mut selected = Vec::new();
                        let mut leases = Vec::new();
                        for batch in members.chunks(MAXIMUM_ACCESS_SESSIONS) {
                            let ids = batch.iter().map(|m| m.session.clone()).collect::<Vec<_>>();
                            let access = owner.visible_batch(&ids, &origin, &mut leases).await?;
                            for (member, grant) in batch.iter().zip(access) {
                                let Some((session, blank)) = grant else {
                                    continue;
                                };
                                created.push(member.created_at_ms);
                                let metadata = document.records.get(&member.session);
                                selected.push(OrderMember {
                                    blank,
                                    account_position: 0,
                                    last_activity_ms: member.last_activity_ms.to_string(),
                                    group: member.group,
                                    session,
                                    pinned: metadata.is_some_and(|row| row.pinned),
                                    partition_revision: metadata
                                        .and_then(|row| row.partition_revision)
                                        .map(|r| r.to_string()),
                                    archived: metadata.is_some_and(|row| row.archived),
                                });
                            }
                        }
                        let groups = owner
                            .order_accounts(
                                &document,
                                &groups,
                                &created,
                                &mut selected,
                                scope.coordinates(),
                            )
                            .await?;
                        super::finish_scope(&origin, &leases)?;
                        OrderMembership::Available {
                            groups,
                            members: selected,
                        }
                    }
                };
                let seed = OrderSeed {
                    scope,
                    host_epoch: owner.epoch.clone(),
                    metadata_revision: document.revision.to_string(),
                    membership,
                };
                seed.bounded().map_err(|_| ApiError::Unavailable)
            })
        })
    }
    pub(super) async fn visible_batch(
        &self,
        sessions: &[SessionId],
        origin: &CallOrigin,
        leases: &mut Vec<tokio_util::sync::CancellationToken>,
    ) -> Result<Vec<Option<(SessionId, bool)>>> {
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .store
            .session_access(sessions)
            .await
            .map_err(|error| super::store_read_error(&error))?;
        rows.into_iter()
            .map(|row| {
                let Some(row) = super::visible_summary(row)? else {
                    return Ok(None);
                };
                Ok(self
                    .retain_scope_view(row.protection.as_ref(), origin, leases)?
                    .then_some((row.session_id, row.before_first_turn)))
            })
            .collect()
    }
    async fn order_accounts(
        &self,
        document: &Document,
        coordinates: &[rsi_agent_session_protocol::ExecutionCoordinates],
        created: &[u64],
        selected: &mut [OrderMember],
        scope: Option<&rsi_agent_session_protocol::ExecutionCoordinates>,
    ) -> Result<Vec<rsi_navigation_api::OrderGroup>> {
        let mut groups = Vec::new();
        let mut indices = std::collections::HashMap::new();
        let mut ranks = Vec::with_capacity(selected.len());
        let mut registrations = self.workspace_lookups(
            document,
            selected.iter_mut().enumerate().map(|(index, member)| {
                let account = document.account_member(&member.session);
                (
                    (index, member, account.map(|(_, rank)| *rank)),
                    account.map(|(id, _)| id.as_ref()),
                )
            }),
        );
        while let Some(((index, member, rank), registration)) = registrations.next().await {
            let coordinate = &coordinates[usize::from(member.group)];
            let registration = registration?
                .filter(|record| record.coordinates.location() == coordinate.location());
            let rank = rank.filter(|_| registration.is_some());
            let key = match &registration {
                Some(record) => (0, Some(record.id.clone())),
                None => (member.group, None),
            };
            let group = *indices.entry(key).or_insert_with(|| {
                let group = u16::try_from(groups.len()).expect("bounded order membership");
                groups.push(rsi_navigation_api::OrderGroup {
                    coordinates: scope
                        .or_else(|| registration.as_ref().map(|r| &r.coordinates))
                        .unwrap_or(coordinate)
                        .clone(),
                    workspace: registration.map(|r| r.id.clone()),
                });
                group
            });
            member.group = group;
            ranks.push((
                group,
                rank,
                std::cmp::Reverse(created[index]),
                std::cmp::Reverse(index),
            ));
        }
        drop(registrations);
        ranks.sort_unstable();
        for account in ranks.chunk_by(|a, b| a.0 == b.0) {
            for (position, (_, _, _, std::cmp::Reverse(index))) in account.iter().enumerate() {
                selected[*index].account_position =
                    u16::try_from(position).expect("bounded order membership");
            }
        }
        Ok(groups)
    }
    /// Returns display titles and archive flags in input order for up to
    /// 64 already authorized Sessions. The caller holds the protection leases
    /// and checks publication authority. These labels grant no access.
    pub async fn labels_for_visible_sessions(
        &self,
        sessions: &[SessionId],
    ) -> Vec<(Option<String>, bool)> {
        let document = self.document();
        let mut labels = Vec::with_capacity(sessions.len());
        let mut missing = Vec::new();
        for id in sessions {
            let metadata = document.records.get(id);
            let title = metadata.and_then(|row| row.title.clone());
            if title.is_none() {
                missing.push(id.clone());
            }
            labels.push((title, metadata.is_some_and(|row| row.archived)));
        }
        if !missing.is_empty()
            && let Ok(rows) = self.store.session_activity_summaries(&missing).await
        {
            for ((title, _), row) in labels
                .iter_mut()
                .filter(|(title, _)| title.is_none())
                .zip(rows)
            {
                *title = row.and_then(|row| row.prompt_title);
            }
        }
        labels
    }
    /// Reads up to 64 exact summaries in requested order under one metadata revision.
    pub fn summaries(
        self: &Arc<Self>,
        origin: &rsi_api_protocol::CallOrigin,
        request: SummaryRequest,
    ) -> Result<BoxFuture<'static, Result<SummaryPage>>> {
        request.validate()?;
        let visibility = self.resolver.visibility(origin)?;
        let origin = origin.clone();
        self.run_read(move |owner| {
            Box::pin(async move {
                let document = owner.document();
                let metadata_revision = document.revision.to_string();
                if request
                    .metadata_revision
                    .is_some_and(|expected| expected != metadata_revision)
                {
                    return Err(ApiError::Invalid(
                        "Navigation changed; refresh the complete order seed".into(),
                    ));
                }
                let mut rows = owner
                    .store
                    .session_activity_summaries(&request.sessions)
                    .await
                    .map_err(|_| ApiError::Unavailable)?;
                let mut ids = Vec::new();
                for slot in &mut rows {
                    let Some(row) = slot else { continue };
                    if visibility.locations().contains(row.coordinates.location()) {
                        ids.push(row.session_id.clone());
                    } else {
                        *slot = None;
                    }
                }
                let mut leases = Vec::new();
                let mut grants = owner
                    .visible_batch(&ids, &origin, &mut leases)
                    .await?
                    .into_iter();
                let default_metadata = rsi_navigation_api::SessionMetadata::default();
                let mut entries: Vec<_> = rows
                    .into_iter()
                    .map(|slot| {
                        let row = slot?;
                        let (_, blank) = grants.next().flatten()?;
                        let metadata = document
                            .records
                            .get(&row.session_id)
                            .map_or(&default_metadata, |stored| &stored.metadata);
                        Some(navigation_entry(&row, blank, None, metadata))
                    })
                    .collect();
                let mut admitted = owner.workspace_lookups(
                    &document,
                    entries.iter_mut().flatten().map(|entry| {
                        let workspace = document.membership(&entry.session);
                        (entry, workspace)
                    }),
                );
                while let Some((entry, workspace)) = admitted.next().await {
                    entry.workspace = workspace?
                        .filter(|r| r.coordinates.location() == &entry.location)
                        .map(|r| r.id.clone());
                }
                drop(admitted);
                if owner.can_archive(&origin)? {
                    owner.mark_schedules(entries.iter_mut().flatten());
                }
                super::finish_scope(&origin, &leases)?;
                Ok(SummaryPage {
                    metadata_revision,
                    entries,
                })
            })
        })
    }
    pub(super) fn document(&self) -> Arc<Document> {
        self.state
            .lock()
            .expect("navigation state poisoned")
            .document
            .clone()
    }
}
