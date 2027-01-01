use super::{LocalSessionService, Result, SessionError, SessionId, StoreError, map_turn_error};
use rsi_agent_session_protocol::{ExecutionLocation, SessionProtectionScope, TurnId};
use rsi_agent_store_protocol::{MAXIMUM_ACTIVITY_SELECTION, StoreSessionAccess};
use rsi_counters::Mutex;
use rsi_execution::ExecutionLocations;
use rsi_session_protocol::{ActivityRequest, ActivityStatus, SessionActivity, SessionActivityPage};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub(super) struct Managed {
    slots: tokio::sync::Semaphore,
    cached: Mutex<ActivityCache>,
}

type ActivityRows = BTreeMap<SessionId, (Route, Cut)>;

#[derive(Default)]
struct ActivityCache {
    ids: VecDeque<SessionId>,
    revision: u64,
    rows: Arc<ActivityRows>,
}

impl ActivityCache {
    fn expire(&mut self, revision: &rsi_agent_turn_protocol::ActivityRevision) {
        if revision.number <= self.revision {
            return;
        }
        // The immutable Header survives even if refreshing the cut fails.
        let rows = Arc::make_mut(&mut self.rows);
        if let Some(changes) = revision.changes_since(self.revision) {
            for id in changes {
                if let Some((_, cut)) = rows.get_mut(id) {
                    *cut = Cut::Unknown;
                }
            }
        } else {
            for (_, cut) in rows.values_mut() {
                *cut = Cut::Unknown;
            }
        }
        self.revision = revision.number;
    }
}

#[derive(Clone)]
struct Route {
    location: ExecutionLocation,
    protection: Option<Box<SessionProtectionScope>>,
}

#[derive(Clone, Copy)]
enum Cut {
    Hidden,
    Current { sequence: u64, open: bool },
    Missing,
    Unknown,
}
impl Cut {
    fn failure(error: &StoreError) -> Self {
        if matches!(error, StoreError::NotFound(_)) {
            Self::Missing
        } else {
            Self::Unknown
        }
    }
}

impl Default for Managed {
    fn default() -> Self {
        Self {
            slots: tokio::sync::Semaphore::new(2),
            cached: Mutex::default(),
        }
    }
}
impl Managed {
    pub(super) fn remove(&self, id: &SessionId) {
        let mut cache = self.cached.lock().expect("Session activity cache");
        cache.ids.retain(|current| current != id);
        Arc::make_mut(&mut cache.rows).remove(id);
    }
    pub(super) fn opened(&self, id: &SessionId) {
        let mut cache = self.cached.lock().expect("Session activity cache");
        let ids = &mut cache.ids;
        if ids.back() == Some(id) {
            return;
        }
        ids.retain(|current| current != id);
        if ids.len() == 64 {
            ids.pop_front();
        }
        ids.push_back(id.clone());
    }
}
impl LocalSessionService {
    pub(super) async fn collect_activity(&self) -> Result<SessionActivityPage> {
        self.check_origin()?;
        let collect = async {
            rsi_counters::observe!(Budgets);
            let _permit = self
                .activity
                .slots
                .acquire()
                .await
                .map_err(|_| SessionError::ShuttingDown)?;
            self.check_origin()?;
            self.activity_snapshot().await
        };
        tokio::select! {
            biased;
            () = self.services.projection_stopped.cancelled() => Err(SessionError::ShuttingDown),
            result = tokio::time::timeout(std::time::Duration::from_secs(30), collect) =>
                result.map_err(|_| SessionError::Invalid("activity read deadline elapsed".into()))?,
        }
    }
    async fn activity_cuts(
        &self,
        selected: &BTreeMap<SessionId, bool>,
        snapshot: Option<(u64, Arc<ActivityRows>)>,
        locations: &ExecutionLocations,
        leases: &mut Vec<CancellationToken>,
    ) -> Result<Vec<Cut>> {
        if selected.is_empty() {
            return Ok(Vec::new());
        }
        let mut cuts = vec![Cut::Hidden; selected.len()];
        let mut missing = Vec::new();
        let mut positions = Vec::new();
        for (position, session) in selected.keys().enumerate() {
            if let Some((route, cut)) = snapshot.as_ref().and_then(|(_, rows)| rows.get(session)) {
                if self.visible_route(route, locations, leases)? {
                    if matches!(cut, Cut::Current { .. }) {
                        cuts[position] = *cut;
                    } else {
                        positions.push((position, Some((session.clone(), route.clone()))));
                    }
                }
            } else {
                missing.push(session.clone());
                positions.push((position, None));
            }
        }
        if positions.is_empty() {
            return Ok(cuts);
        }
        let revision = snapshot.map(|(number, _)| number);
        let mut rows = if missing.is_empty() {
            Vec::new()
        } else {
            self.services
                .store
                .session_access(&missing)
                .await
                .map_err(super::map_store_error)?
        }
        .into_iter();
        missing.clear();
        let mut visible = Vec::with_capacity(positions.len());
        for (index, cached) in positions {
            let (session, route) = if let Some(pair) = cached {
                pair
            } else {
                let row = rows.next().expect("one access slot per requested Session");
                let Some(row) = self.activity_route(row, locations, leases)? else {
                    continue;
                };
                row
            };
            missing.push(session);
            visible.push((index, route));
        }
        for (batch, slots) in missing
            .chunks(MAXIMUM_ACTIVITY_SELECTION)
            .zip(visible.chunks(MAXIMUM_ACTIVITY_SELECTION))
        {
            match self.services.store.session_activity_cuts(batch).await {
                Ok(rows) => {
                    for ((index, _), row) in slots.iter().zip(rows) {
                        cuts[*index] = match row {
                            Ok(row) => Cut::Current {
                                sequence: row.durable_fact_seq,
                                open: row.has_open_turn,
                            },
                            Err(error) => Cut::failure(&error),
                        };
                    }
                }
                Err(error) => {
                    for (index, _) in slots {
                        cuts[*index] = Cut::failure(&error);
                    }
                }
            }
        }
        if !visible.is_empty()
            && let Some(revision) = revision
            && self
                .services
                .projection_service
                .activity_revision()
                .is_some_and(|now| now.number == revision)
        {
            let mut cache = self.activity.cached.lock().expect("activity cache");
            if cache.revision != revision {
                return Ok(cuts);
            }
            let rows = Arc::make_mut(&mut cache.rows);
            for (session, (index, route)) in missing.into_iter().zip(visible) {
                if let cut @ Cut::Current { .. } = cuts[index] {
                    rows.insert(session, (route, cut));
                }
            }
            if rows.len() > 128 {
                rows.retain(|id, _| selected.contains_key(id));
            }
        }
        Ok(cuts)
    }
    fn visible_route(
        &self,
        route: &Route,
        locations: &ExecutionLocations,
        leases: &mut Vec<CancellationToken>,
    ) -> Result<bool> {
        match self.protect_scope(route.protection.as_deref()) {
            Ok(lease) => {
                leases.extend(lease);
                Ok(locations.contains(&route.location))
            }
            Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn activity_route(
        &self,
        row: rsi_agent_store_protocol::Result<StoreSessionAccess>,
        locations: &ExecutionLocations,
        leases: &mut Vec<CancellationToken>,
    ) -> Result<Option<(SessionId, Route)>> {
        let row = match row {
            Ok(row) => row,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(super::map_store_error(error)),
        };
        let route = Route {
            location: row.location,
            protection: row.protection.map(Box::new),
        };
        Ok(self
            .visible_route(&route, locations, leases)?
            .then_some((row.session_id, route)))
    }

    fn finish_activity(&self, leases: &[CancellationToken]) -> Result<()> {
        self.check_origin()?;
        if leases.iter().any(CancellationToken::is_cancelled) {
            return Err(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized));
        }
        Ok(())
    }

    pub(super) async fn filter_activity_sessions(
        &self,
        sessions: &[SessionId],
    ) -> Result<Vec<SessionId>> {
        self.check_origin()?;
        if sessions.len() > 64 {
            return Err(SessionError::Invalid(
                "at most 64 activity identities".into(),
            ));
        }
        let visibility = self.visibility()?;
        let mut ids = Vec::with_capacity(sessions.len());
        let mut leases = Vec::new();
        if !sessions.is_empty() {
            let rows = self
                .services
                .store
                .session_access(sessions)
                .await
                .map_err(super::map_store_error)?;
            for row in rows {
                if let Some((id, _)) =
                    self.activity_route(row, visibility.locations(), &mut leases)?
                {
                    ids.push(id);
                }
            }
        }
        self.finish_activity(&leases)?;
        Ok(ids)
    }

    async fn activity_requests(&self, entries: &mut [SessionActivity]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let visible: Vec<_> = entries.iter().map(|row| row.session.as_str()).collect();
        let approvals = self.services.approvals.pending_identities(&visible).await?;
        let questions = match &self.services.questions {
            Some(owner) => owner
                .pending_identities(&visible)
                .await
                .map_err(super::map_question_error)?,
            None => Vec::new(),
        };
        // The selected BTreeMap gives both the broker selection and these rows Session order.
        for (request, approval) in approvals
            .into_iter()
            .map(|route| (route, true))
            .chain(questions.into_iter().map(|route| (route, false)))
        {
            let row = &mut entries[request.session_index];
            if row.requests.len() == 32 {
                row.truncated = true;
                continue;
            }
            let turn = TurnId::new(request.turn_id)
                .map_err(|_| SessionError::Invalid("invalid interaction Turn".into()))?;
            row.requests.push(if approval {
                ActivityRequest::Approval {
                    turn,
                    request: request.id,
                }
            } else {
                ActivityRequest::Question {
                    turn,
                    request: request.id,
                }
            });
        }
        Ok(())
    }

    async fn activity_snapshot(&self) -> Result<SessionActivityPage> {
        let residents = self
            .services
            .projection_service
            .resident_activity()
            .map_err(map_turn_error)?;
        let revision = self.services.projection_service.activity_revision();
        let (mut selected, snapshot) = {
            let mut cache = self.activity.cached.lock().expect("Session activity cache");
            let snapshot = revision.map(|now| {
                cache.expire(&now);
                (now.number, cache.rows.clone())
            });
            let selected = cache
                .ids
                .iter()
                .cloned()
                .map(|id| (id, false))
                .collect::<BTreeMap<_, _>>();
            (selected, snapshot)
        };
        for row in &residents.entries {
            selected.insert(row.session.clone(), row.running);
        }
        let visibility = self.visibility()?;
        let mut leases = Vec::new();
        let cuts = self
            .activity_cuts(&selected, snapshot, visibility.locations(), &mut leases)
            .await?;
        let mut entries = Vec::with_capacity(selected.len());
        for ((session, running), cut) in selected.into_iter().zip(cuts) {
            let (fact_seq, status) = match cut {
                Cut::Hidden => continue,
                Cut::Current {
                    sequence,
                    open: false,
                } => (sequence, ActivityStatus::Idle),
                Cut::Current {
                    sequence,
                    open: true,
                } if running => (sequence, ActivityStatus::Running),
                Cut::Current { sequence, .. } => (sequence, ActivityStatus::Unknown),
                Cut::Missing if !running => continue,
                Cut::Missing | Cut::Unknown => (0, ActivityStatus::Unknown),
            };
            entries.push(SessionActivity {
                session,
                fact_seq,
                status,
                running_subagents: 0,
                requests: Vec::new(),
                truncated: false,
            });
        }
        count_running_subagents(&mut entries, &residents.entries);
        self.activity_requests(&mut entries).await?;
        self.finish_activity(&leases)?;
        Ok(SessionActivityPage {
            truncated: residents.has_more || entries.iter().any(|row| row.truncated),
            entries,
        })
    }
}

// The activity cut is in Session order. Charge only a visible, running child
// to a visible root, without another Store lookup or a second identity map.
fn count_running_subagents(
    entries: &mut [SessionActivity],
    residents: &[rsi_agent_turn_protocol::ResidentActivity],
) {
    for child in residents {
        if let Some(root) = &child.root
            && child.running
            && let Ok(index) = entries.binary_search_by(|entry| entry.session.cmp(&child.session))
            && entries[index].status == ActivityStatus::Running
            && let Ok(parent) = entries.binary_search_by(|entry| entry.session.cmp(root))
        {
            entries[parent].running_subagents += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_only_running_subagents_in_the_authorized_cut() {
        use rsi_agent_turn_protocol::ResidentActivity;
        let id = |name: &str| SessionId::new(name).unwrap();
        let mut entries = ["busy", "idle", "root", "unknown"].map(|name| SessionActivity {
            session: id(name),
            status: match name {
                "busy" => ActivityStatus::Running,
                "unknown" => ActivityStatus::Unknown,
                _ => ActivityStatus::Idle,
            },
            fact_seq: 2,
            running_subagents: 0,
            requests: Vec::new(),
            truncated: false,
        });
        let children = ["busy", "idle", "hidden", "unknown"].map(|name| ResidentActivity {
            session: id(name),
            root: Some(id("root")),
            running: true,
        });
        count_running_subagents(&mut entries, &children);
        assert_eq!(entries.map(|row| row.running_subagents), [0, 0, 1, 0]);
    }

    #[test]
    fn managed_identities_are_bounded_and_opening_refreshes_recency_without_pinning() {
        let owner = Managed::default();
        for i in 0..64 {
            owner.opened(&SessionId::new(format!("s-{i}")).unwrap());
        }
        owner.opened(&SessionId::new("s-0").unwrap());
        let newest = SessionId::new("new").unwrap();
        owner.opened(&newest);
        owner.opened(&newest);
        {
            let cache = owner.cached.lock().unwrap();
            assert_eq!(cache.ids.len(), 64);
            assert_eq!(cache.ids.back(), Some(&newest));
            assert!(cache.ids.contains(&SessionId::new("s-0").unwrap()));
            assert!(!cache.ids.contains(&SessionId::new("s-1").unwrap()));
        }
        owner.remove(&newest);
        assert_eq!(owner.cached.lock().unwrap().ids.len(), 63);
    }
}
