use super::{
    ActivationPlan, Arc, BoxFuture, ConfigValue, LocalContract, Mutex, PluginFactory,
    PreparedActivation, Result, Work, contribute, error, prepare, watch,
};
use crate::PresentationState;
use async_trait::async_trait;
use futures_util::StreamExt;
use rsi_agent_session_protocol::SessionId;
use rsi_navigation_api::{
    ActivityCursor, MetadataReceipt, NavigationClient, NavigationCursor, NavigationEntry,
    NavigationFilter, NavigationPage, OrderMembership, OrderScope, OrderSeed, PinnedEntry,
    SessionMetadata, SummaryRequest, WorkspaceFilter,
};
use serde::{Deserialize, Serialize};

/// Closed navigation actions; Store cursors remain private to this feature.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NavigationCommand {
    /// Capture complete manual-order membership without reading transcripts.
    OrderSeed {
        /// Exact immutable coordinate scope, independent of search.
        scope: OrderScope,
    },
    /// Read a device-ordered page from the currently retained seed.
    OrderSummaries {
        /// Current seed ticket; stale controls cannot substitute membership.
        ticket: String,
        /// At most 64 exact members in desired order.
        sessions: Vec<SessionId>,
    },
    /// Expand a workspace group or continue its exact displayed page.
    Group {
        /// Registered or unregistered group identity.
        workspace: WorkspaceFilter,
        /// None begins a group; a ticket continues its last scanned cursor.
        ticket: Option<String>,
    },
    /// Release a collapsed group's page and cursor.
    CloseGroup {
        /// Exact group identity.
        workspace: WorkspaceFilter,
    },
    /// Begin a new query under a new view ticket.
    Query {
        /// Exact bounded filter.
        filter: NavigationFilter,
    },
    /// Continue the currently displayed query.
    Next {
        /// Current view ticket.
        ticket: String,
    },
    /// Change only the archive membership of the named Session.
    Archive(rsi_navigation_api::ArchiveRequest),
    /// Edit one durable Session's navigation against the displayed metadata revision.
    Replace {
        /// Current view ticket.
        ticket: String,
        /// Durable Session identity.
        session: SessionId,
        /// Complete title/archive record.
        metadata: SessionMetadata,
        /// Metadata revision displayed when this edit began.
        metadata_revision: String,
    },
}
#[derive(Clone, Debug, Serialize)]
struct GroupPage {
    ticket: String,
    workspace: WorkspaceFilter,
    entries: Vec<NavigationEntry>,
    scanned: u32,
    more: bool,
    continued: bool,
    stale: bool,
    #[serde(skip)]
    after: Option<NavigationCursor>,
}
impl GroupPage {
    fn invalidate(&mut self) {
        self.stale = true;
        self.entries.clear();
        self.after = None;
        self.more = false;
        self.scanned = 0;
    }
}
struct GroupRead {
    key: String,
    workspace: WorkspaceFilter,
    page: NavigationPage,
    scanned: u32,
}
impl GroupRead {
    fn install(self, view: &mut View, continued: bool) -> Result<()> {
        let Self {
            key,
            workspace,
            page,
            scanned,
        } = self;
        if page.metadata_revision != view.metadata_revision {
            return Err("Navigation changed; refresh before continuing this workspace".into());
        }
        if let Some(order) = &mut view.order {
            order.observe_started_turns(page.entries.iter());
        }
        if !continued
            && view.groups.get(&key).is_some_and(|previous| {
                !previous.stale
                    && !previous.continued
                    && previous.entries == page.entries
                    && previous.after == page.next
                    && previous.scanned == scanned
            })
        {
            return Ok(());
        }
        view.groups.insert(
            key,
            GroupPage {
                ticket: rsi_ui::fresh_identity("group")?,
                workspace,
                entries: page.entries,
                scanned,
                more: page.next.is_some(),
                continued,
                stale: false,
                after: page.next,
            },
        );
        Ok(())
    }
}
fn group_key(workspace: &WorkspaceFilter) -> Result<String> {
    match workspace {
        WorkspaceFilter::Registered { id } => Ok(id.to_string()),
        WorkspaceFilter::Unregistered => Ok("other".into()),
        WorkspaceFilter::All => Err("Choose one workspace group".into()),
    }
}
#[derive(Clone, Debug, Serialize)]
struct OrderView {
    ticket: String,
    seed: OrderSeed,
    requested: Vec<SessionId>,
    entries: Vec<Option<NavigationEntry>>,
}
impl OrderView {
    fn observe_started_turns<'a>(&mut self, rows: impl Iterator<Item = &'a NavigationEntry>) {
        let OrderMembership::Available { members, .. } = &mut self.seed.membership else {
            return;
        };
        for row in rows.filter(|row| !row.blank) {
            if let Ok(index) = members.binary_search_by(|member| member.session.cmp(&row.session))
                && members[index].blank
            {
                members[index].blank = false;
                if let Some(cached) = self
                    .entries
                    .iter_mut()
                    .flatten()
                    .find(|entry| entry.session == row.session)
                {
                    cached.blank = false;
                }
            }
        }
    }
}
#[derive(Debug, Default, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Archive permission, new activity and pagination flags vary independently"
)]
struct View {
    order: Option<OrderView>,
    can_archive: bool,
    newer_activity: bool,
    #[serde(skip)]
    newest: Option<ActivityCursor>,
    continued: bool,
    attention: Option<rsi_navigation_api::attention::Page>,
    attention_notice: Option<String>,
    ticket: String,
    filter: NavigationFilter,
    entries: Vec<NavigationEntry>,
    pins: Vec<PinnedEntry>,
    groups: std::collections::BTreeMap<String, GroupPage>,
    scanned: u32,
    more: bool,
    metadata_revision: String,
    diagnostic: Option<String>,
}
#[derive(Debug, Default)]
struct State {
    view: View,
    after: Option<NavigationCursor>,
}
impl View {
    fn apply_metadata_receipt(&mut self, receipt: MetadataReceipt) -> Result<bool> {
        let next = self
            .metadata_revision
            .parse::<u64>()
            .ok()
            .and_then(|revision| revision.checked_add(1));
        if next != receipt.revision.parse::<u64>().ok()
            || !self.filter.query.is_empty()
            || self.order.is_some()
            || self.continued
            || self.more
            || self
                .groups
                .values()
                .any(|g| g.stale || g.continued || g.more)
        {
            return Ok(false);
        }
        let row = self
            .entries
            .iter_mut()
            .chain(self.pins.iter_mut().filter_map(|pin| match pin {
                PinnedEntry::Available { entry } => Some(entry),
                PinnedEntry::Missing { .. } => None,
            }))
            .find(|row| row.session == receipt.session);
        let Some(row) = row else { return Ok(false) };
        if row.metadata.pinned != receipt.metadata.pinned {
            return Ok(false);
        }
        let visible = self.filter.matches_archive(receipt.metadata.archived);
        self.ticket = rsi_ui::fresh_identity("navigation")?;
        for group in self.groups.values_mut() {
            group.ticket = rsi_ui::fresh_identity("group")?;
            if !visible {
                group
                    .entries
                    .retain(|entry| entry.session != receipt.session);
            } else if let Some(entry) = group
                .entries
                .iter_mut()
                .find(|entry| entry.session == receipt.session)
            {
                entry.metadata.clone_from(&receipt.metadata);
            }
        }
        if visible {
            row.metadata = receipt.metadata;
        } else {
            self.entries
                .retain(|entry| entry.session != receipt.session);
        }
        self.metadata_revision = receipt.revision;
        Ok(true)
    }
}
/// Navigation view owner for one application connection.
#[derive(Debug)]
pub struct NavigationFeature {
    client: NavigationClient,
    attention: rsi_navigation_api::attention::Client,
    state: PresentationState<State>,
    work: Work,
    serial: tokio::sync::Mutex<()>,
    background_read: Mutex<Option<tokio_util::sync::CancellationToken>>,
    refresh: watch::Sender<()>,
    stop: tokio_util::sync::CancellationToken,
}
impl NavigationFeature {
    /// Captures a coherent revision and document projection only when changed.
    /// # Panics
    /// Panics if a previous mutation poisoned this presentation owner.
    pub fn snapshot_if_changed(
        &self,
        previous: Option<(u64, u64)>,
    ) -> Option<((u64, u64), serde_json::Value)> {
        let state = self.state.lock().expect("navigation view poisoned");
        let revision = (state.content_revision(), 0);
        if previous == Some(revision) {
            return None;
        }
        Some((
            revision,
            serde_json::to_value(&state.view).expect("navigation view encoding"),
        ))
    }

    /// Synchronous owner revisions for cached GUI section projection.
    pub fn content_revision(&self) -> (u64, u64) {
        (self.state.content_revision(), 0)
    }

    async fn refresh_background(&self, refresh: bool) -> Option<bool> {
        let _serial = self.serial.lock().await;
        let cancel = tokio_util::sync::CancellationToken::new();
        {
            let mut active = self
                .background_read
                .lock()
                .expect("navigation background read poisoned");
            if self.work.slot.available_permits() == 0 || self.stop.is_cancelled() {
                return None;
            }
            *active = Some(cancel.clone());
        }
        let filter = self
            .state
            .lock()
            .expect("navigation view poisoned")
            .view
            .filter
            .clone();
        let result = tokio::select! { biased;
            () = cancel.cancelled() => None,
            () = self.stop.cancelled() => None,
            () = self.work.execution.sleep(std::time::Duration::from_secs(5)) => {
                self.state.lock().expect("navigation view poisoned").view.diagnostic =
                    Some("Automatic navigation refresh timed out; refresh when the service is available".into());
                Some(true)
            },
            changed = async {
                let continued = self.state.lock().expect("navigation state").view.continued;
                if refresh && !continued {
                    let _ = self.execute(NavigationCommand::Query { filter }).await;
                    true
                } else { self.observe_head(filter).await }
            } => Some(refresh || changed),
        };
        self.background_read
            .lock()
            .expect("navigation background read poisoned")
            .take();
        result
    }
    /// Captures the bounded current document projection without exposing Store cursors.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub fn view(&self) -> serde_json::Value {
        serde_json::to_value(&self.state.lock().expect("navigation view poisoned").view)
            .expect("navigation view encoding")
    }
    /// Subscribes to complete projection changes.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.work.changed.subscribe()
    }
    /// Coalesces a confirmed durable publication into a read of the current filter.
    pub fn invalidate(&self) {
        if !self.stop.is_cancelled() {
            self.refresh.send_replace(());
        }
    }
    /// Marks the observed Host position independently of navigation page reads.
    pub fn mark_reading(
        &self,
        request: rsi_navigation_api::attention::Mark,
    ) -> BoxFuture<'static, Result<()>> {
        let attention = self.attention.clone();
        self.work
            .retain(async move { attention.mark(request).await.map(|_| ()).map_err(error) })
    }
    /// Runs one retained navigation action.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned this owner's state lock.
    pub fn command(self: &Arc<Self>, command: NavigationCommand) -> BoxFuture<'static, Result<()>> {
        let reply = self.command_reply(command);
        Box::pin(async move {
            match reply.await? {
                None => Ok(()),
                Some(_) => Err("Session has running work; confirm before archiving".into()),
            }
        })
    }

    /// Returns the Host's running-work list when an archive needs confirmation.
    ///
    /// # Panics
    /// Panics if an earlier panic poisoned the observation lock.
    pub fn command_reply(
        self: &Arc<Self>,
        command: NavigationCommand,
    ) -> BoxFuture<'static, Result<Option<Vec<rsi_navigation_api::ArchiveActivity>>>> {
        let owner = self.clone();
        self.work.run(async move {
            if let Some(read) = owner
                .background_read
                .lock()
                .expect("navigation background read poisoned")
                .as_ref()
            {
                read.cancel();
            }
            let _serial = owner.serial.lock().await;
            owner.execute(command).await
        })
    }
    async fn execute(
        &self,
        command: NavigationCommand,
    ) -> Result<Option<Vec<rsi_navigation_api::ArchiveActivity>>> {
        {
            let mut state = self.state.lock().expect("navigation view poisoned");
            if state.view.diagnostic.is_some() {
                state.view.diagnostic = None;
            }
        }
        let mut saved = false;
        let result = self.execute_inner(command, &mut saved).await;
        if let Err(message) = &result {
            let mut state = self.state.lock().expect("navigation view poisoned");
            if saved {
                state.view.ticket.clear();
                state.view.entries.clear();
                state.view.pins.clear();
                state.after = None;
                state.view.more = false;
                state.view.scanned = 0;
                for group in state.view.groups.values_mut() {
                    group.invalidate();
                }
                state.view.diagnostic =
                    Some(format!("Change saved. Refresh unavailable: {message}"));
                return Ok(None);
            }
            state.view.diagnostic = Some(message.clone());
        }
        result
    }
    async fn observe_head(&self, filter: NavigationFilter) -> bool {
        let Ok(page) = self.client.query(filter.clone(), None).await else {
            return false;
        };
        {
            let mut state = self.state.lock().expect("navigation state");
            let permission_changed = state.view.can_archive != page.can_archive;
            state.view.can_archive = page.can_archive;
            let view = &state.view;
            let newer =
                view.newest != page.newest
                    || view.metadata_revision != page.metadata_revision
                    || (!view.continued
                        && view.entries.iter().zip(&page.entries).any(|(old, new)| {
                            old.blank && !new.blank && old.session == new.session
                        }));
            if !newer || view.continued || view.groups.values().any(|group| group.continued) {
                let changed = newer != view.newer_activity;
                if changed {
                    state.view.newer_activity = newer;
                }
                return changed || permission_changed;
            }
        }
        let refreshed = async {
            let (page, scanned) = self.finish_page(&filter, page).await?;
            self.install_page(filter, page, scanned, false, None).await
        }
        .await;
        if let Err(message) = refreshed {
            self.state.lock().expect("navigation state").view.diagnostic = Some(message);
        }
        true
    }
    async fn order_summaries(&self, ticket: &str, sessions: Vec<SessionId>) -> Result<()> {
        let (metadata_revision, indices) = {
            let state = self.state.lock().expect("navigation state");
            let seed = &state
                .view
                .order
                .as_ref()
                .filter(|view| view.ticket == ticket)
                .ok_or("Manual order changed; refresh complete membership")?
                .seed;
            let OrderMembership::Available { members, .. } = &seed.membership else {
                return Err("Manual ordering exceeds complete membership bounds".into());
            };
            let indices = sessions
                .iter()
                .map(|id| members.binary_search_by(|member| member.session.cmp(id)))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| "Summary is outside the complete order membership")?;
            (seed.metadata_revision.clone(), indices)
        };
        let request = SummaryRequest {
            sessions: sessions.clone(),
            metadata_revision: Some(metadata_revision),
        };
        let page = self.client.summaries(request).await.map_err(error)?;
        let mut state = self.state.lock().expect("navigation state");
        let view = state
            .view
            .order
            .as_mut()
            .filter(|view| view.ticket == ticket)
            .ok_or("Manual order changed")?;
        let OrderMembership::Available { members, groups } = &view.seed.membership else {
            return Err("Manual ordering exceeds complete membership bounds".into());
        };
        for (row, index) in page.entries.iter().zip(indices) {
            if let Some(row) = row {
                let member = &members[index];
                let group = &groups[usize::from(member.group)];
                let coordinates = &group.coordinates;
                if row.location != *coordinates.location()
                    || row.path != coordinates.path()
                    || row.workspace != group.workspace
                    || row.metadata.pinned != member.pinned
                    || row.metadata.archived != member.archived
                {
                    return Err("Summary changed order group or partition".into());
                }
            }
        }
        view.observe_started_turns(page.entries.iter().flatten());
        view.requested = sessions;
        view.entries = page.entries;
        Ok(())
    }
    async fn page(
        &self,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
    ) -> Result<(NavigationPage, u32)> {
        let page = self
            .client
            .query(filter.clone(), after)
            .await
            .map_err(error)?;
        self.finish_page(&filter, page).await
    }
    async fn finish_page(
        &self,
        filter: &NavigationFilter,
        mut page: NavigationPage,
    ) -> Result<(NavigationPage, u32)> {
        let mut scanned = u32::from(page.scanned);
        while page.entries.is_empty() && scanned < 4096 {
            let Some(next) = page.next.take() else { break };
            page = self
                .client
                .query(filter.clone(), Some(next))
                .await
                .map_err(error)?;
            scanned += u32::from(page.scanned);
        }
        Ok((page, scanned))
    }
    async fn read_group(
        &self,
        key: String,
        workspace: WorkspaceFilter,
        mut filter: NavigationFilter,
        after: Option<NavigationCursor>,
    ) -> Result<GroupRead> {
        filter.workspace = workspace.clone();
        let (page, scanned) = self.page(filter, after).await?;
        Ok(GroupRead {
            key,
            workspace,
            page,
            scanned,
        })
    }
    async fn group(&self, workspace: WorkspaceFilter, ticket: Option<String>) -> Result<()> {
        let key = group_key(&workspace)?;
        let (filter, after) = {
            let state = self.state.lock().expect("navigation view poisoned");
            let after = if let Some(ticket) = &ticket {
                let group = state
                    .view
                    .groups
                    .get(&key)
                    .filter(|group| &group.ticket == ticket)
                    .ok_or("Workspace page changed; expand it again")?;
                if group.stale {
                    return Err("Conversations changed; refresh this workspace".into());
                }
                let Some(after) = group.after.clone() else {
                    return Ok(());
                };
                Some(after)
            } else {
                None
            };
            if !state.view.groups.contains_key(&key) && state.view.groups.len() >= 16 {
                return Err(
                    "Close a workspace group before opening another (16 group limit)".into(),
                );
            }
            (state.view.filter.clone(), after)
        };
        let continued = ticket.is_some();
        let read = self.read_group(key, workspace, filter, after).await?;
        let filter = {
            let mut state = self.state.lock().expect("navigation view poisoned");
            if continued
                || state.view.continued
                || read.page.metadata_revision == state.view.metadata_revision
            {
                return read.install(&mut state.view, continued);
            }
            state.view.filter.clone()
        };
        let (page, scanned) = self.page(filter.clone(), None).await?;
        self.install_page(filter, page, scanned, false, Some(read))
            .await
    }
    async fn execute_inner(
        &self,
        command: NavigationCommand,
        saved: &mut bool,
    ) -> Result<Option<Vec<rsi_navigation_api::ArchiveActivity>>> {
        let result = match command {
            NavigationCommand::OrderSeed { scope } => {
                let seed = self.client.order_seed(scope).await.map_err(error)?;
                self.state.lock().expect("navigation state").view.order = Some(OrderView {
                    ticket: rsi_ui::fresh_identity("order")?,
                    seed,
                    requested: Vec::new(),
                    entries: Vec::new(),
                });
                return Ok(None);
            }
            NavigationCommand::OrderSummaries { ticket, sessions } => {
                return self.order_summaries(&ticket, sessions).await.map(|()| None);
            }
            NavigationCommand::Group { workspace, ticket } => {
                return self.group(workspace, ticket).await.map(|()| None);
            }
            NavigationCommand::CloseGroup { workspace } => {
                self.state
                    .lock()
                    .expect("navigation view poisoned")
                    .view
                    .groups
                    .remove(&group_key(&workspace)?);
                return Ok(None);
            }
            NavigationCommand::Query { filter } => {
                filter.validate().map_err(error)?;
                return self.load_view_page(filter, None).await.map(|()| None);
            }
            NavigationCommand::Next { ticket } => {
                let (filter, after) = {
                    let state = self.state.lock().expect("navigation view poisoned");
                    if state.view.ticket.is_empty() || state.view.ticket != ticket {
                        return Err("Navigation changed; use the current controls".into());
                    }
                    let Some(after) = state.after.clone() else {
                        return Ok(None);
                    };
                    (state.view.filter.clone(), after)
                };
                return self
                    .load_view_page(filter, Some(after))
                    .await
                    .map(|()| None);
            }
            NavigationCommand::Replace {
                ticket,
                session,
                metadata,
                metadata_revision,
            } => {
                {
                    let state = self.state.lock().expect("navigation view poisoned");
                    if state.view.ticket.is_empty()
                        || state.view.ticket != ticket
                        || state.view.metadata_revision != metadata_revision
                    {
                        return Err("Navigation changed; refresh before editing".into());
                    }
                }
                self.client
                    .replace(session, &metadata_revision, metadata, false)
                    .await
            }
            NavigationCommand::Archive(request) => self.client.archive(&request).await,
        }
        .map_err(error)?;
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(activity) => return Ok(Some(activity)),
        };
        *saved = true;
        let filter = {
            let mut state = self.state.lock().expect("navigation view poisoned");
            if state.view.apply_metadata_receipt(receipt)? {
                return Ok(None);
            }
            state.view.filter.clone()
        };
        self.load_view_page(filter, None).await?;
        Ok(None)
    }

    async fn load_view_page(
        &self,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
    ) -> Result<()> {
        let continued = after.is_some();
        let (page, scanned) = self.page(filter.clone(), after).await?;
        self.install_page(filter, page, scanned, continued, None)
            .await
    }

    async fn install_page(
        &self,
        filter: NavigationFilter,
        page: NavigationPage,
        scanned: u32,
        continued: bool,
        opened: Option<GroupRead>,
    ) -> Result<()> {
        let pins = self.client.pinned(filter.clone()).await.map_err(error)?;
        if pins.metadata_revision != page.metadata_revision {
            return Err("Navigation changed during refresh; try again".into());
        }
        let groups = {
            let mut state = self.state.lock().expect("navigation view poisoned");
            let mut groups = if filter == state.view.filter {
                std::mem::take(&mut state.view.groups)
            } else {
                std::collections::BTreeMap::new()
            };
            let mut refresh = groups
                .iter()
                .filter(|(key, group)| {
                    !group.stale
                        && !group.continued
                        && opened.as_ref().is_none_or(|read| &read.key != *key)
                })
                .map(|(key, group)| (key.clone(), group.workspace.clone(), filter.clone()))
                .collect::<Vec<_>>();
            let changed = page.metadata_revision != state.view.metadata_revision;
            if changed {
                for group in groups.values_mut() {
                    group.invalidate();
                }
            }
            let ticket = if filter == state.view.filter
                && page.metadata_revision == state.view.metadata_revision
                && page.entries == state.view.entries
                && page.next == state.after
                && pins.entries == state.view.pins
                && scanned == state.view.scanned
                && !state.view.ticket.is_empty()
            {
                state.view.ticket.clone()
            } else {
                rsi_ui::fresh_identity("navigation")?
            };
            let mut order = state
                .view
                .order
                .take()
                .filter(|order| order.seed.metadata_revision == page.metadata_revision);
            if let Some(order) = &mut order {
                order.observe_started_turns(page.entries.iter().chain(
                    pins.entries.iter().filter_map(|pin| match pin {
                        PinnedEntry::Available { entry } => Some(entry),
                        PinnedEntry::Missing { .. } => None,
                    }),
                ));
            }
            let newer_activity = continued && state.view.newest != page.newest;
            let newest = if continued {
                state.view.newest.take()
            } else {
                page.newest
            };
            let attention = state.view.attention.take();
            let attention_notice = state.view.attention_notice.take();
            *state = State {
                view: View {
                    order,
                    can_archive: page.can_archive,
                    newer_activity,
                    newest,
                    continued,
                    attention,
                    attention_notice,
                    ticket,
                    filter,
                    entries: page.entries,
                    pins: pins.entries,
                    groups,
                    scanned,
                    more: page.next.is_some(),
                    metadata_revision: page.metadata_revision,
                    diagnostic: None,
                },
                after: page.next,
            };
            if let Some(read) = opened {
                if read.page.metadata_revision == state.view.metadata_revision {
                    read.install(&mut state.view, false)?;
                } else {
                    refresh.push((read.key, read.workspace, state.view.filter.clone()));
                }
            }
            refresh
        };
        let failed = futures_util::stream::iter(groups)
            .map(|(key, workspace, filter)| async move {
                let read = self.read_group(key.clone(), workspace, filter, None).await;
                let mut state = self.state.lock().expect("navigation view poisoned");
                let result = read.and_then(|read| read.install(&mut state.view, false));
                if result.is_err()
                    && let Some(group) = state.view.groups.get_mut(&key)
                {
                    group.invalidate();
                }
                result
            })
            .buffer_unordered(4)
            .fold(
                false,
                |failed, result| async move { failed || result.is_err() },
            )
            .await;
        if failed {
            return Err(
                "Some workspace groups could not refresh; use Refresh this workspace".into(),
            );
        }
        Ok(())
    }
    async fn follow_attention(&self) {
        let mut retry = PollDelay::default();
        loop {
            let observation = async {
                let mut source = self.attention.follow().await?;
                while let Some(update) = source.next().await {
                    let page = update?;
                    if self.apply_attention(Ok(page)) {
                        self.work
                            .changed
                            .send_modify(|rev| *rev = rev.saturating_add(1));
                    }
                    retry.observe(true);
                }
                Err(rsi_api_protocol::ApiError::Unavailable)
            }
            .await;
            if self.apply_attention(observation) {
                self.work
                    .changed
                    .send_modify(|rev| *rev = rev.saturating_add(1));
            }
            self.work
                .execution
                .sleep(std::time::Duration::from_secs(retry.seconds))
                .await;
            retry.observe(false);
        }
    }

    fn apply_attention(
        &self,
        result: rsi_api_protocol::Result<rsi_navigation_api::attention::Page>,
    ) -> bool {
        let mut state = self.state.lock().expect("navigation attention view");
        let page = match result {
            Ok(page) => Some(page),
            Err(
                rsi_api_protocol::ApiError::UnknownOperation
                | rsi_api_protocol::ApiError::OperationRetiring
                | rsi_api_protocol::ApiError::ProtocolMismatch
                | rsi_api_protocol::ApiError::Unauthorized,
            ) => None,
            Err(_) => {
                const NOTICE: &str = "Activity refresh unavailable; showing the last observation";
                if state.view.attention_notice.as_deref() == Some(NOTICE) {
                    return false;
                }
                state.view.attention_notice = Some(NOTICE.to_owned());
                return true;
            }
        };
        if state.view.attention == page && state.view.attention_notice.is_none() {
            return false;
        }
        state.view.attention = page;
        state.view.attention_notice = None;
        true
    }
}
/// Nominal per-application navigation presentation capability.
#[derive(Debug)]
pub struct NavigationFeatureContract;
impl LocalContract for NavigationFeatureContract {
    const KEY: &'static str = "rsi.workbench.navigation";
    type Service = NavigationFeature;
}
/// Ordinary navigation feature plugin.
#[derive(Clone, Debug, Default)]
pub struct NavigationFeatureFactory;
#[async_trait]
impl PluginFactory for NavigationFeatureFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        prepare(config)
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let (refresh, mut changes) = watch::channel(());
        let feature = Arc::new(NavigationFeature {
            attention: rsi_navigation_api::attention::Client::new(
                plan.local::<rsi_api_protocol::ApiClientContract>()?,
            ),
            client: NavigationClient::new(plan.local::<rsi_api_protocol::ApiClientContract>()?),
            state: PresentationState::default(),
            work: Work::new(plan.context().runtime().execution().clone()),
            serial: tokio::sync::Mutex::new(()),
            background_read: Mutex::new(None),
            refresh,
            stop: tokio_util::sync::CancellationToken::new(),
        });
        let _initial = feature
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await;
        let supply = plan
            .context()
            .provide_local::<NavigationFeatureContract>(feature.clone())?;
        let background = feature.clone();
        drop(
            feature
                .work
                .execution
                .spawn(feature.work.tasks.track_future(async move {
                let work = async {
                    let mut polling = PollDelay::default();
                    let mut pending = false;
                    loop {
                        let refresh = tokio::select! {
                            result = changes.changed() => {if result.is_err() {break;} true},
                            () = background.work.execution.sleep(std::time::Duration::from_secs(polling.seconds)) => false,
                        };
                        let refresh = pending || refresh || changes.has_changed().unwrap_or(false);
                        acknowledge_refresh(&mut changes, refresh);
                        let refreshed = background.refresh_background(refresh).await;
                        pending = refresh && refreshed.is_none();
                        polling.observe(pending || refreshed.unwrap_or(false));
                        if refreshed == Some(true) { background
                            .work
                            .changed
                            .send_modify(|revision| *revision = revision.saturating_add(1)); }
                    }
                };
                tokio::select! { biased; () = background.stop.cancelled() => {}, () = work => {}, () = background.follow_attention() => {} }
            })),
        );
        plan.defer(
            "drain navigation feature",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    feature.stop.cancel();
                    feature.work.close().await;
                    Ok(())
                })
            }),
        )?;
        contribute(
            &plan,
            "rsi.workbench.navigation",
            "Session navigation",
            Arc::new(Card),
        )
    }
}
#[derive(Debug)]
struct Card;
impl rsi_ui::SurfaceRenderer for Card {
    fn render(&self, target: &rsi_meta::Context) -> rsi_ui::Result<rsi_ui::UiView> {
        let feature = target
            .lookup_local::<NavigationFeatureContract>()
            .ok_or(rsi_ui::UiError::Retired)?;
        let state = feature.state.lock().expect("navigation view poisoned");
        Ok(rsi_ui::UiView {
            title: "Session navigation".into(),
            elements: vec![
                rsi_ui::UiElement::Field {
                    label: "Matches on this page".into(),
                    value: state.view.entries.len().to_string(),
                },
                rsi_ui::UiElement::Field {
                    label: "Rows scanned".into(),
                    value: state.view.scanned.to_string(),
                },
            ],
        })
    }
}

fn acknowledge_refresh(changes: &mut watch::Receiver<()>, refresh: bool) {
    if refresh {
        changes.borrow_and_update();
    }
}
struct PollDelay {
    seconds: u64,
}
impl Default for PollDelay {
    fn default() -> Self {
        Self { seconds: 1 }
    }
}
impl PollDelay {
    fn observe(&mut self, changed: bool) {
        self.seconds = if changed {
            1
        } else {
            (self.seconds * 2).min(8)
        };
    }
}
#[cfg(test)]
mod polling_tests {
    use super::PollDelay;
    #[test]
    fn publication_after_an_idle_poll_decision_is_not_consumed() {
        let (send, mut changes) = tokio::sync::watch::channel(());
        let refresh = changes.has_changed().unwrap();
        send.send_replace(());
        super::acknowledge_refresh(&mut changes, refresh);
        assert!(changes.has_changed().unwrap());
        super::acknowledge_refresh(&mut changes, true);
        assert!(!changes.has_changed().unwrap());
    }
    #[test]
    fn unchanged_navigation_backs_off_and_invalidation_restores_responsiveness() {
        let mut polling = PollDelay::default();
        for expected in [2, 4, 8, 8] {
            polling.observe(false);
            assert_eq!(polling.seconds, expected);
        }
        polling.observe(true);
        assert_eq!(polling.seconds, 1);
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;
    use rsi_api_protocol::*;
    use rsi_navigation_api::NavigationOperation;
    use serde_json::{Value, json};
    #[derive(Debug)]
    struct Pages {
        catalog_reads: std::sync::atomic::AtomicUsize,
        attention_reads: std::sync::atomic::AtomicUsize,
        summary_workspace: Mutex<Option<String>>,
        block_next_read: std::sync::atomic::AtomicBool,
        read_entered: tokio::sync::Notify,
        release_read: tokio::sync::Notify,
        revision: std::sync::atomic::AtomicU64,
        other_reads: std::sync::atomic::AtomicUsize,
        queries: std::sync::atomic::AtomicUsize,
        replacements: std::sync::atomic::AtomicUsize,
        race_pins: std::sync::atomic::AtomicBool,
        fail_registered: std::sync::atomic::AtomicBool,
        description: ConnectionDescription,
        operations: Vec<OperationSpec>,
    }
    #[async_trait]
    impl ApiClient for Pages {
        fn description(&self) -> &ConnectionDescription {
            &self.description
        }
        async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
            self.catalog_reads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            rsi_api_protocol::OperationCatalog::new(self.operations.clone())
        }
        fn input_budget(&self, _: OperationClass) -> ByteBudget {
            ByteBudget::default()
        }
        async fn call(
            &self,
            operation: &OperationSpec,
            input: RetainedBytes,
        ) -> rsi_api_protocol::Result<ApiOutput> {
            if operation == &rsi_navigation_api::attention::Operation::Mark.spec() {
                let request: rsi_navigation_api::attention::Mark =
                    serde_json::from_slice(input.as_bytes()).unwrap();
                return Ok(ApiOutput::Reply(ApiMessage {
                    json: ByteBudget::default().encode(&request.position, 4096)?,
                    binary: None,
                }));
            }
            if operation == &rsi_navigation_api::attention::Operation::Follow.spec() {
                self.attention_reads
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let first = ApiMessage {
                    json: ByteBudget::default().encode(&json!({"host_epoch":self.description.host_epoch,"entries":[],"truncated":false}), 65536)?, binary: None,
                };
                return Ok(ApiOutput::Stream(Box::pin(
                    futures_util::stream::once(async { Ok(first) })
                        .chain(futures_util::stream::pending()),
                )));
            }
            if self
                .block_next_read
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.read_entered.notify_one();
                self.release_read.notified().await;
            }
            if operation == &NavigationOperation::Query.spec() {
                self.queries
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let request: Value = serde_json::from_slice(input.as_bytes()).unwrap();
            let revision = self
                .revision
                .load(std::sync::atomic::Ordering::SeqCst)
                .to_string();
            let page = if operation == &NavigationOperation::Replace.spec() {
                self.replacements
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let revision = self
                    .revision
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                json!({"revision":revision.to_string(),"session":request["session"],"metadata":request["metadata"]})
            } else if operation == &NavigationOperation::OrderSeed.spec() {
                json!({"scope":request,"host_epoch":self.description.host_epoch,"metadata_revision":revision,"membership":{
                    "kind":"available","groups":[{"coordinates":{"location":{"kind":"local"},"path":"/project"},"workspace":null}],
                    "members":[{"session":"one","blank":true,"group":0,"account_position":1,"last_activity_ms":"1","pinned":false,"archived":false},{"session":"two","blank":true,"group":0,"account_position":0,"last_activity_ms":"2","pinned":false,"archived":false}]
                }})
            } else if operation == &NavigationOperation::Summaries.spec() {
                if request["metadata_revision"] != revision {
                    return Err(ApiError::Invalid("metadata changed".into()));
                }
                let entries = request["sessions"].as_array().unwrap().iter().map(|id|json!({"session":id,"blank":id=="one","created_at_ms":"1","last_activity_ms":"2","location":{"kind":"local"},"path":"/project","workspace":self.summary_workspace.lock().unwrap().clone(),"metadata":{"pinned":false,"archived":false,"title":null}})).collect::<Vec<_>>();
                json!({"metadata_revision":revision,"entries":entries})
            } else if operation == &NavigationOperation::Pinned.spec() {
                let revision = if self.race_pins.load(std::sync::atomic::Ordering::SeqCst) {
                    "999".to_owned()
                } else {
                    revision
                };
                json!({"metadata_revision":revision,"entries":[]})
            } else {
                let filter = &request["filter"];
                let group = filter["workspace"]["kind"] != "all";
                if filter["workspace"]["kind"] == "registered"
                    && self
                        .fail_registered
                        .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return Err(ApiError::Unavailable);
                }
                if filter["workspace"]["kind"] == "unregistered" {
                    self.other_reads
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let before = request["after"]["token"]
                    .as_str()
                    .and_then(|token| u64::from_str_radix(token, 16).ok())
                    .unwrap_or(10000);
                let next=(group&&before>5904).then(||json!({"filter":filter,"host_epoch":self.description.host_epoch,"metadata_revision":revision,"after":request["after"]["after"],"token":format!("{:032x}",before-256)}));
                json!({"can_archive":true,"metadata_revision":revision,"newest":if group {Some(json!({"last_activity_ms":10000,"session_id":"row-10000"}))} else {None},"entries":[],"scanned":if group {256}else{0},"next":next})
            };
            Ok(ApiOutput::Reply(ApiMessage {
                json: ByteBudget::default().encode(&page, 2 * 1024 * 1024)?,
                binary: None,
            }))
        }
    }
    fn fixture() -> (Arc<Pages>, Arc<NavigationFeature>) {
        let api = Arc::new(Pages {
            catalog_reads: 0.into(),
            attention_reads: 0.into(),
            summary_workspace: Mutex::new(None),
            block_next_read: false.into(),
            read_entered: tokio::sync::Notify::new(),
            release_read: tokio::sync::Notify::new(),
            revision: 1.into(),
            other_reads: 0.into(),
            queries: 0.into(),
            replacements: 0.into(),
            race_pins: false.into(),
            fail_registered: false.into(),
            description: ConnectionDescription {
                wire_version: rsi_api_protocol::API_WIRE_VERSION,
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
            },
            operations: [
                NavigationOperation::Query,
                NavigationOperation::Pinned,
                NavigationOperation::Replace,
                NavigationOperation::OrderSeed,
                NavigationOperation::Summaries,
            ]
            .map(NavigationOperation::spec)
            .into(),
        });
        let owner = Arc::new(NavigationFeature {
            client: NavigationClient::new(api.clone()),
            attention: rsi_navigation_api::attention::Client::new(api.clone()),
            state: PresentationState::default(),
            work: Work::new(rsi_meta::Execution::native(
                tokio::runtime::Handle::current(),
            )),
            serial: tokio::sync::Mutex::new(()),
            background_read: Mutex::new(None),
            refresh: watch::channel(()).0,
            stop: tokio_util::sync::CancellationToken::new(),
        });
        (api, owner)
    }
    #[tokio::test]
    async fn attention_subscription_publishes_once_and_clears_on_retirement_or_lost_access() {
        use std::sync::atomic::Ordering;
        let (api, owner) = fixture();
        let mut changes = owner.changes();
        let mut follow = std::pin::pin!(owner.follow_attention());
        tokio::select! {
            () = &mut follow => panic!("observation ended"),
            result = changes.changed() => result.unwrap(),
        }
        let page = owner.state.lock().unwrap().view.attention.clone().unwrap();
        assert!(!owner.apply_attention(Ok(page.clone())));
        assert!(owner.apply_attention(Err(ApiError::Unavailable)));
        assert!(!owner.view()["attention"].is_null());
        assert!(!owner.apply_attention(Err(ApiError::Unavailable)));
        for error in [
            ApiError::UnknownOperation,
            ApiError::OperationRetiring,
            ApiError::ProtocolMismatch,
            ApiError::Unauthorized,
        ] {
            assert!(owner.apply_attention(Ok(page.clone())));
            assert!(owner.apply_attention(Err(error)));
            assert!(owner.view()["attention"].is_null());
            assert!(owner.view()["attention_notice"].is_null());
        }
        assert_eq!(api.catalog_reads.load(Ordering::SeqCst), 0);
        assert_eq!(api.attention_reads.load(Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn reading_marks_reach_the_host_while_a_workspace_group_is_loading() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        let initial = owner.content_revision();
        let request: rsi_navigation_api::attention::Mark = serde_json::from_value(json!({
            "action":"unread", "host_epoch":api.description.host_epoch,
            "position":{"conversation":{"kind":"native","id":"one"},"epoch":"0","sequence":"0"}
        }))
        .unwrap();
        api.block_next_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let group = owner.command(NavigationCommand::Group {
            workspace: WorkspaceFilter::Unregistered,
            ticket: None,
        });
        api.read_entered.notified().await;
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            owner.mark_reading(request.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(owner.content_revision(), initial);
        api.release_read.notify_one();
        group.await.unwrap();
        owner.work.close().await;
        assert!(
            owner
                .mark_reading(request)
                .await
                .unwrap_err()
                .contains("closed")
        );
    }
    #[tokio::test]
    async fn full_background_refresh_does_not_issue_a_second_query_for_its_head() {
        let (api, owner) = fixture();
        assert_eq!(owner.refresh_background(true).await, Some(true));
        assert_eq!(api.queries.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = owner.refresh_background(false).await;
        assert_eq!(api.queries.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn changed_activity_updates_first_page_but_keeps_the_readers_continuation() {
        use std::sync::atomic::Ordering::SeqCst;

        let (api, owner) = fixture();
        let filter = NavigationFilter::default();
        owner
            .command(NavigationCommand::Query {
                filter: filter.clone(),
            })
            .await
            .unwrap();
        owner
            .command(NavigationCommand::OrderSeed {
                scope: OrderScope::All,
            })
            .await
            .unwrap();
        let seed = owner.view()["order"]["ticket"].clone();
        let previous = ActivityCursor {
            session_id: SessionId::new("previous").unwrap(),
            last_activity_ms: 2,
        };
        {
            let mut state = owner.state.lock().unwrap();
            state.view.newest = Some(previous.clone());
            state.view.continued = true;
        }
        assert!(owner.observe_head(filter.clone()).await);
        {
            let mut state = owner.state.lock().unwrap();
            assert!(state.view.newer_activity);
            assert_eq!(state.view.newest, Some(previous));
            state.view.continued = false;
        }
        assert!(owner.observe_head(filter.clone()).await);
        {
            let state = owner.state.lock().unwrap();
            assert!(!state.view.newer_activity);
            assert!(state.view.newest.is_none());
        }
        assert!(!owner.observe_head(filter).await);
        assert_eq!(owner.view()["order"]["ticket"], seed);
        assert_eq!(api.queries.load(SeqCst), 4);
    }

    #[tokio::test]
    async fn title_and_archive_receipts_update_complete_pages_without_another_query() {
        use std::sync::atomic::Ordering::SeqCst;

        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        let row: NavigationEntry = serde_json::from_value(json!({
            "session":"edited","created_at_ms":"1","last_activity_ms":"2","location":{"kind":"local"},
            "path":"/project","workspace":null,"metadata":{"pinned":false,"archived":false,"title":null}
        })).unwrap();
        let command = {
            let mut state = owner.state.lock().unwrap();
            let command = NavigationCommand::Replace {
                ticket: state.view.ticket.clone(),
                session: row.session.clone(),
                metadata: SessionMetadata {
                    title: Some("New title".into()),
                    ..row.metadata.clone()
                },
                metadata_revision: state.view.metadata_revision.clone(),
            };
            state.view.entries.push(row.clone());
            state.view.groups.insert(
                "other".into(),
                GroupPage {
                    ticket: "old-group".into(),
                    workspace: WorkspaceFilter::Unregistered,
                    entries: vec![row],
                    scanned: 1,
                    more: false,
                    continued: false,
                    stale: false,
                    after: None,
                },
            );
            command
        };
        let ticket = owner.view()["ticket"].clone();
        owner.command(command).await.unwrap();
        let view = owner.view();
        assert_eq!(view["entries"][0]["metadata"]["title"], "New title");
        assert_eq!(
            view["groups"]["other"]["entries"][0]["metadata"]["title"],
            "New title"
        );
        assert_eq!(view["metadata_revision"], "2");
        assert_ne!(view["ticket"], ticket);
        assert_ne!(view["groups"]["other"]["ticket"], "old-group");
        assert_eq!(api.queries.load(SeqCst), 1);
        assert_eq!(api.replacements.load(SeqCst), 1);

        owner
            .command(NavigationCommand::Replace {
                ticket: view["ticket"].as_str().unwrap().into(),
                session: SessionId::new("edited").unwrap(),
                metadata: SessionMetadata {
                    archived: true,
                    ..SessionMetadata::default()
                },
                metadata_revision: "2".into(),
            })
            .await
            .unwrap();
        let archived = owner.view();
        assert_eq!(archived["entries"], json!([]));
        assert_eq!(archived["groups"]["other"]["entries"], json!([]));
        assert_ne!(archived["ticket"], view["ticket"]);
        assert_eq!(archived["metadata_revision"], "3");
        assert_eq!(api.queries.load(SeqCst), 1);
        assert_eq!(api.replacements.load(SeqCst), 2);
    }

    #[test]
    fn all_conversations_retains_archived_rows_and_requeries_pin_changes() {
        let row: NavigationEntry = serde_json::from_value(json!({
            "session":"one","created_at_ms":"1","last_activity_ms":"2","location":{"kind":"local"},
            "path":"/project","workspace":null,"metadata":{"pinned":false,"archived":false,"title":null}
        })).unwrap();
        let session = row.session.clone();
        let mut view = View {
            entries: vec![row],
            metadata_revision: "1".into(),
            filter: NavigationFilter {
                archived: None,
                ..NavigationFilter::default()
            },
            ..View::default()
        };
        let receipt = |revision: &str, archived, pinned| MetadataReceipt {
            session: session.clone(),
            revision: revision.into(),
            metadata: SessionMetadata {
                archived,
                pinned,
                title: None,
            },
        };
        assert!(
            view.apply_metadata_receipt(receipt("2", true, false))
                .unwrap()
        );
        assert!(view.entries[0].metadata.archived);
        assert!(
            view.apply_metadata_receipt(receipt("3", false, false))
                .unwrap()
        );
        assert!(!view.entries[0].metadata.archived);
        assert!(
            !view
                .apply_metadata_receipt(receipt("4", false, true))
                .unwrap()
        );
        assert!(
            !view
                .apply_metadata_receipt(receipt("5", true, false))
                .unwrap()
        );
        assert_eq!(view.metadata_revision, "3");
    }

    #[tokio::test]
    async fn manual_summary_rejects_changed_registration_at_the_same_coordinates() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        owner
            .command(NavigationCommand::OrderSeed {
                scope: OrderScope::All,
            })
            .await
            .unwrap();
        let ticket = owner.view()["order"]["ticket"].as_str().unwrap().to_owned();
        *api.summary_workspace.lock().unwrap() = Some("a".repeat(64));
        let error = owner
            .command(NavigationCommand::OrderSummaries {
                ticket,
                sessions: vec![SessionId::new("one").unwrap()],
            })
            .await
            .unwrap_err();
        assert_eq!(error, "Summary changed order group or partition");
    }
    #[tokio::test]
    async fn manual_summary_commands_keep_seed_identity_order_and_metadata_revision() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        owner
            .command(NavigationCommand::OrderSeed {
                scope: OrderScope::All,
            })
            .await
            .unwrap();
        let ticket = owner.view()["order"]["ticket"].as_str().unwrap().to_owned();
        let ids = ["two", "one"]
            .map(|id| SessionId::new(id).unwrap())
            .to_vec();
        assert_eq!(
            owner.view()["order"]["seed"]["membership"]["members"][1]["blank"],
            true
        );
        owner
            .command(NavigationCommand::OrderSummaries {
                ticket: ticket.clone(),
                sessions: ids.clone(),
            })
            .await
            .unwrap();
        assert_eq!(owner.view()["order"]["entries"][0]["session"], "two");
        assert!(
            owner.view()["order"]["seed"]["membership"]["members"][1]
                .get("blank")
                .is_none()
        );
        assert_eq!(owner.view()["order"]["ticket"], ticket);
        let mut one: NavigationEntry =
            serde_json::from_value(owner.view()["order"]["entries"][1].clone()).unwrap();
        assert!(one.blank);
        one.blank = false;
        owner
            .install_page(
                NavigationFilter::default(),
                NavigationPage {
                    can_archive: true,
                    metadata_revision: "1".into(),
                    newest: None,
                    entries: vec![one],
                    scanned: 1,
                    next: None,
                },
                1,
                false,
                None,
            )
            .await
            .unwrap();
        let current = owner.view();
        assert!(current["order"]["entries"][1].get("blank").is_none());
        assert!(
            current["order"]["seed"]["membership"]["members"][0]
                .get("blank")
                .is_none()
        );
        assert_eq!(current["order"]["ticket"], ticket);
        for sessions in [
            vec![SessionId::new("foreign").unwrap()],
            vec![ids[0].clone(), ids[0].clone()],
        ] {
            assert!(
                owner
                    .command(NavigationCommand::OrderSummaries {
                        ticket: ticket.clone(),
                        sessions
                    })
                    .await
                    .is_err()
            );
        }
        assert!(
            owner
                .command(NavigationCommand::OrderSummaries {
                    ticket: "stale".into(),
                    sessions: ids.clone()
                })
                .await
                .is_err()
        );
        api.revision.store(2, std::sync::atomic::Ordering::SeqCst);
        assert!(
            owner
                .command(NavigationCommand::OrderSummaries {
                    ticket,
                    sessions: ids
                })
                .await
                .is_err()
        );
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        assert!(owner.view()["order"].is_null());
        owner.work.close().await;
    }
    #[tokio::test]
    async fn user_action_preempts_a_blocked_automatic_refresh() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        api.block_next_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let background = {
            let owner = owner.clone();
            tokio::spawn(async move { owner.refresh_background(true).await })
        };
        api.read_entered.notified().await;
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            owner.command(NavigationCommand::CloseGroup {
                workspace: WorkspaceFilter::Unregistered,
            }),
        )
        .await;
        api.release_read.notify_one();
        let refreshed = background.await.unwrap();
        result.unwrap().unwrap();
        assert_eq!(
            refreshed, None,
            "foreground admission cancels automatic reads"
        );
        owner.work.close().await;
    }

    #[tokio::test]
    async fn opening_a_group_after_membership_changes_refreshes_the_head_and_reuses_its_read() {
        use std::sync::atomic::Ordering::SeqCst;
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        let previous = owner.view()["ticket"].clone();
        api.revision.store(2, SeqCst);
        owner
            .command(NavigationCommand::Group {
                workspace: WorkspaceFilter::Unregistered,
                ticket: None,
            })
            .await
            .unwrap();
        let view = owner.view();
        assert_eq!(view["metadata_revision"], "2");
        assert_ne!(view["ticket"], previous);
        assert_eq!(view["groups"]["other"]["scanned"], 4096);
        assert_eq!(view["groups"]["other"]["stale"], false);
        assert!(view["diagnostic"].is_null());
        assert_eq!(api.other_reads.load(SeqCst), 16);
        assert_eq!(api.queries.load(SeqCst), 18);
        api.revision.store(3, SeqCst);
        let ticket = view["groups"]["other"]["ticket"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            owner
                .command(NavigationCommand::Group {
                    workspace: WorkspaceFilter::Unregistered,
                    ticket: Some(ticket),
                })
                .await
                .is_err()
        );
        let after = owner.view();
        assert_eq!(after["metadata_revision"], "2");
        assert_eq!(after["groups"], view["groups"]);
        owner.work.close().await;
    }

    #[tokio::test]
    async fn group_read_superseded_by_a_second_revision_is_read_at_the_new_head() {
        use std::sync::atomic::Ordering::SeqCst;
        let (api, owner) = fixture();
        let filter = NavigationFilter::default();
        let opened = owner
            .read_group(
                "other".into(),
                WorkspaceFilter::Unregistered,
                filter.clone(),
                None,
            )
            .await
            .unwrap();
        api.revision.store(2, SeqCst);
        let (page, scanned) = owner.page(filter.clone(), None).await.unwrap();
        owner
            .install_page(filter, page, scanned, false, Some(opened))
            .await
            .unwrap();
        let view = owner.view();
        assert_eq!(view["metadata_revision"], "2");
        assert_eq!(view["groups"]["other"]["scanned"], 4096);
        assert_eq!(api.other_reads.load(SeqCst), 32);
        owner.work.close().await;
    }

    #[tokio::test]
    async fn identical_group_refresh_preserves_its_ticket() {
        let (_, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        owner
            .command(NavigationCommand::Group {
                workspace: WorkspaceFilter::Unregistered,
                ticket: None,
            })
            .await
            .unwrap();
        let first = owner.view()["groups"]["other"].clone();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        assert_eq!(owner.view()["groups"]["other"], first);
        owner.work.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn automatic_refresh_deadline_releases_reads_and_preserves_user_admission() {
        let (api, owner) = fixture();
        api.block_next_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let background = {
            let owner = owner.clone();
            tokio::spawn(async move { owner.refresh_background(true).await })
        };
        api.read_entered.notified().await;
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
        assert_eq!(background.await.unwrap(), Some(true));
        assert!(
            owner.view()["diagnostic"]
                .as_str()
                .unwrap()
                .contains("timed out")
        );
        assert!(owner.background_read.lock().unwrap().is_none());
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        assert!(owner.view()["diagnostic"].is_null());
        owner.work.close().await;
    }

    #[tokio::test]
    async fn stale_rename_revision_cannot_overwrite_new_metadata() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        let view = owner.view();
        let revision = view["metadata_revision"].as_str().unwrap().to_owned();
        // A metadata refresh keeps the query ticket but retires the edit's revision.
        owner.state.lock().unwrap().view.metadata_revision = "newer".into();
        assert!(
            owner
                .command(NavigationCommand::Replace {
                    ticket: view["ticket"].as_str().unwrap().to_owned(),
                    session: SessionId::new("edited").unwrap(),
                    metadata: SessionMetadata::default(),
                    metadata_revision: revision,
                })
                .await
                .unwrap_err()
                .contains("Navigation changed")
        );
        assert_eq!(
            api.replacements.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[tokio::test]
    async fn committed_replacement_survives_refresh_revision_race_without_retry() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        let ticket = owner.view()["ticket"].as_str().unwrap().to_owned();
        owner.state.lock().unwrap().view.scanned = 17;
        api.race_pins
            .store(true, std::sync::atomic::Ordering::SeqCst);
        owner
            .command(NavigationCommand::Replace {
                ticket: ticket.clone(),
                session: SessionId::new("edited").unwrap(),
                metadata: SessionMetadata::default(),
                metadata_revision: owner.view()["metadata_revision"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            })
            .await
            .unwrap();
        assert_eq!(
            api.replacements.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(
            owner.view()["diagnostic"]
                .as_str()
                .unwrap()
                .starts_with("Change saved.")
        );
        assert_eq!(owner.view()["ticket"], "");
        assert_eq!(owner.view()["scanned"], 0);
        assert!(
            owner
                .command(NavigationCommand::Replace {
                    ticket,
                    session: SessionId::new("edited").unwrap(),
                    metadata: SessionMetadata::default(),
                    metadata_revision: "stale".into(),
                })
                .await
                .is_err()
        );
        assert_eq!(
            api.replacements.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        api.race_pins
            .store(false, std::sync::atomic::Ordering::SeqCst);
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        assert!(owner.view()["diagnostic"].is_null());
        assert!(!owner.view()["ticket"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn refresh_failures_leave_failed_groups_stale_and_do_not_abandon_other_groups() {
        let (api, owner) = fixture();
        owner
            .command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
            .await
            .unwrap();
        for c in ['a', 'b'] {
            let workspace: WorkspaceFilter =
                serde_json::from_value(json!({"kind":"registered","id":c.to_string().repeat(64)}))
                    .unwrap();
            owner
                .command(NavigationCommand::Group {
                    workspace,
                    ticket: None,
                })
                .await
                .unwrap();
        }
        owner
            .command(NavigationCommand::Group {
                workspace: WorkspaceFilter::Unregistered,
                ticket: None,
            })
            .await
            .unwrap();
        let before = api.other_reads.load(std::sync::atomic::Ordering::SeqCst);
        api.fail_registered
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            owner
                .command(NavigationCommand::Query {
                    filter: NavigationFilter::default()
                })
                .await
                .is_err()
        );
        for c in ['a', 'b'] {
            let group = &owner.view()["groups"][c.to_string().repeat(64)];
            assert_eq!(group["stale"], true);
            assert_eq!(group["more"], false);
            assert_eq!(group["entries"], json!([]));
        }
        assert_eq!(owner.view()["groups"]["other"]["stale"], false);
        assert!(api.other_reads.load(std::sync::atomic::Ordering::SeqCst) > before);
    }

    #[tokio::test]
    async fn groups_keep_independent_empty_continuations_and_reject_replaced_tickets() {
        let (api, owner) = fixture();
        let refresh = || {
            owner.command(NavigationCommand::Query {
                filter: NavigationFilter::default(),
            })
        };
        refresh().await.unwrap();
        let other = WorkspaceFilter::Unregistered;
        owner
            .command(NavigationCommand::Group {
                workspace: other.clone(),
                ticket: None,
            })
            .await
            .unwrap();
        let first = owner.view()["groups"]["other"].clone();
        assert_eq!(first["scanned"], 4096);
        assert_eq!(first["more"], true);
        assert_eq!(first["entries"], json!([]));
        assert!(first.get("after").is_none(), "Store cursors remain private");
        let registered: WorkspaceFilter =
            serde_json::from_value(json!({"kind":"registered","id":"a".repeat(64)})).unwrap();
        owner
            .command(NavigationCommand::Group {
                workspace: registered,
                ticket: None,
            })
            .await
            .unwrap();
        let untouched = owner.view()["groups"]["a".repeat(64)].clone();
        let ticket = first["ticket"].as_str().unwrap().to_owned();
        owner
            .command(NavigationCommand::Group {
                workspace: other.clone(),
                ticket: Some(ticket.clone()),
            })
            .await
            .unwrap();
        let next = owner.view();
        assert_eq!(next["groups"]["other"]["more"], false);
        assert_eq!(next["groups"]["other"]["continued"], true);
        assert_eq!(next["groups"]["a".repeat(64)], untouched);
        assert!(
            owner
                .command(NavigationCommand::Group {
                    workspace: other.clone(),
                    ticket: Some(ticket)
                })
                .await
                .is_err()
        );
        let retained = owner.view()["groups"]["other"].clone();
        let reads = api.other_reads.load(std::sync::atomic::Ordering::SeqCst);
        refresh().await.unwrap();
        assert_eq!(owner.view()["groups"]["other"], retained);
        assert_eq!(
            api.other_reads.load(std::sync::atomic::Ordering::SeqCst),
            reads,
            "refresh must not rescan a continued workspace"
        );
        api.revision.store(2, std::sync::atomic::Ordering::SeqCst);
        refresh().await.unwrap();
        let refreshed = owner.view()["groups"]["a".repeat(64)].clone();
        assert_eq!(refreshed["stale"], false);
        assert_ne!(refreshed["ticket"], untouched["ticket"]);
        assert_eq!(owner.view()["groups"]["other"]["stale"], true);
        assert_eq!(
            api.other_reads.load(std::sync::atomic::Ordering::SeqCst),
            reads,
            "metadata invalidation must not silently restart a continued group"
        );
        assert!(
            owner
                .command(NavigationCommand::Group {
                    workspace: other.clone(),
                    ticket: Some(retained["ticket"].as_str().unwrap().into())
                })
                .await
                .unwrap_err()
                .contains("refresh")
        );
        owner
            .command(NavigationCommand::Group {
                workspace: other,
                ticket: None,
            })
            .await
            .unwrap();
        assert_eq!(owner.view()["groups"]["other"]["stale"], false);
        assert_eq!(owner.view()["groups"]["other"]["continued"], false);
        owner.work.close().await;
    }
    #[tokio::test]
    async fn cached_navigation_pairs_revision_with_the_projected_state() {
        let (_, feature) = fixture();
        let (revision, first) = feature.snapshot_if_changed(None).unwrap();
        assert!(feature.snapshot_if_changed(Some(revision)).is_none());
        feature.state.lock().unwrap().view.diagnostic = Some("new diagnostic".into());
        let (next_revision, next) = feature.snapshot_if_changed(Some(revision)).unwrap();
        assert_ne!(next_revision, revision);
        assert_ne!(first, next);
        assert_eq!(next["diagnostic"], "new diagnostic");
        assert!(feature.snapshot_if_changed(Some(next_revision)).is_none());
        feature.work.close().await;
    }
}
