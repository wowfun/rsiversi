use super::*;
use rsi_agent_store_protocol::StoreSessionWatermarks;
use rsi_agent_turn_protocol::ActivityRevision;

type Head = Option<ObservationCursor>;
type Deliveries = SmallVec<[(watch::Sender<Head>, Head); 2]>;

#[derive(Default)]
struct Registry {
    senders: BTreeMap<WatchKey, watch::Sender<Head>>,
    revision: ActivityRevision,
}

#[derive(Default, Clone)]
pub(super) struct SessionWatchHub {
    channels: Arc<Mutex<Registry>>,
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
enum WatchKey {
    Directory,
    Session(SessionId),
    TreeMembership(SessionId),
    EditedDomain(String),
}

pub(super) struct SessionWatch {
    hub: SessionWatchHub,
    key: WatchKey,
    receiver: Option<watch::Receiver<Head>>,
}

impl SessionWatchHub {
    pub(super) fn directory(&self) -> SessionWatch {
        self.subscribe(WatchKey::Directory)
    }
    pub(super) fn revision(&self) -> Option<ActivityRevision> {
        let revision = &self.registry().revision;
        (revision.number != u64::MAX).then(|| revision.clone())
    }

    fn subscribe(&self, key: WatchKey) -> SessionWatch {
        let receiver = self
            .registry()
            .senders
            .entry(key.clone())
            .or_insert_with(|| watch::channel(Some(ObservationCursor::default())).0)
            .subscribe();
        SessionWatch {
            hub: self.clone(),
            key,
            receiver: Some(receiver),
        }
    }

    pub(super) fn observed_sessions(&self) -> BTreeSet<SessionId> {
        self.registry()
            .senders
            .keys()
            .filter_map(|key| match key {
                WatchKey::Session(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn session(&self, id: &SessionId) -> SessionWatch {
        self.subscribe(WatchKey::Session(id.clone()))
    }

    pub(super) fn tree(&self, id: &SessionId) -> SessionWatch {
        self.subscribe(WatchKey::TreeMembership(id.clone()))
    }

    pub(super) fn edited_domain(&self, domain: &str) -> SessionWatch {
        self.subscribe(WatchKey::EditedDomain(domain.to_owned()))
    }

    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn domains_retired(&self) {
        let notices = self
            .registry()
            .senders
            .iter()
            .filter(|(key, _)| matches!(key, WatchKey::EditedDomain(_)))
            .map(|(_, sender)| (sender.clone(), Some(ObservationCursor::default())))
            .collect();
        deliver(notices);
    }

    fn publish(
        &self,
        session: Option<&SessionId>,
        changes: impl Iterator<Item = (WatchKey, Head)>,
    ) {
        let notices = {
            let mut hub = self.registry();
            hub.invalidate_activity(session);
            hub.select(changes.chain([wake(WatchKey::Directory)]))
        };
        deliver(notices);
    }

    fn committed(
        &self,
        touched: &[StoreSessionWatermarks],
        created: Option<SessionId>,
        edits: BTreeSet<WatchKey>,
    ) {
        if touched.is_empty() && created.is_none() {
            // Unconfirmed edits only invalidate their own domains.
            if !edits.is_empty() {
                let notices = self.registry().select(edits.into_iter().map(wake));
                deliver(notices);
            }
            return;
        }
        let session = match touched {
            [row] => Some(&row.session_id),
            _ => None,
        };
        let membership = created.map(|id| wake(WatchKey::TreeMembership(id)));
        let cursors = touched.iter().map(|row| {
            progress(
                &row.session_id,
                row.durable_fact_seq,
                row.durable_control_seq,
            )
        });
        self.publish(
            session,
            edits.into_iter().map(wake).chain(membership).chain(cursors),
        );
    }

    pub(super) fn advanced(&self, id: &SessionId, fact_seq: u64, control_seq: u64) {
        self.publish(
            Some(id),
            std::iter::once_with(|| progress(id, fact_seq, control_seq)),
        );
    }

    pub(super) fn runtime_changed(&self, id: &SessionId) {
        self.publish(
            Some(id),
            std::iter::once_with(|| wake(WatchKey::Session(id.clone()))),
        );
    }

    pub(super) fn retired(&self, id: &SessionId) {
        self.publish(
            Some(id),
            std::iter::once_with(|| (WatchKey::Session(id.clone()), None)),
        );
    }
}

impl Registry {
    fn invalidate_activity(&mut self, session: Option<&SessionId>) {
        let revision = &mut self.revision;
        match session {
            Some(id) if revision.runs.back().is_none_or(|(_, last)| last != id) => {
                let runs = Arc::make_mut(&mut revision.runs);
                if rsi_counters::observe!(
                    Budgets,
                    runs.len() == rsi_agent_store_protocol::MAXIMUM_ACTIVITY_SELECTION
                ) {
                    runs.pop_front();
                }
                runs.push_back((revision.number, id.clone()));
            }
            None => Arc::make_mut(&mut revision.runs).clear(),
            Some(_) => {}
        }
        revision.number = revision.number.saturating_add(1);
    }

    fn select(&self, changes: impl Iterator<Item = (WatchKey, Head)>) -> Deliveries {
        if self.senders.is_empty() {
            return SmallVec::new();
        }
        changes
            .filter_map(|(key, next)| Some((self.senders.get(&key)?.clone(), next)))
            .collect()
    }
}

fn wake(key: WatchKey) -> (WatchKey, Head) {
    (key, Some(ObservationCursor::default()))
}

fn progress(id: &SessionId, fact_seq: u64, control_seq: u64) -> (WatchKey, Head) {
    (
        WatchKey::Session(id.clone()),
        Some(ObservationCursor {
            fact_seq,
            control_seq,
        }),
    )
}

fn deliver(notices: Deliveries) {
    for (sender, next) in notices {
        // Receipts may arrive out of order. A retired Session stays terminal.
        sender.send_modify(|current| {
            if let Some(head) = *current {
                *current = next.map(|next| ObservationCursor {
                    fact_seq: head.fact_seq.max(next.fact_seq),
                    control_seq: head.control_seq.max(next.control_seq),
                });
            }
        });
    }
}

impl SessionWatch {
    pub(super) fn has_changed(&self) -> bool {
        self.receiver
            .as_ref()
            .expect("active watch")
            .has_changed()
            .unwrap_or(false)
    }

    pub(super) fn mark_seen(&mut self) -> Option<ObservationCursor> {
        *self
            .receiver
            .as_mut()
            .expect("active watch")
            .borrow_and_update()
    }

    pub(super) async fn changed(&mut self) {
        let _ = self
            .receiver
            .as_mut()
            .expect("active watch")
            .changed()
            .await;
    }
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        let mut hub = self.hub.registry();
        // Drop the receiver under the same lock as the zero-subscriber check.
        // Concurrent final drops must not both observe each other's receiver.
        drop(self.receiver.take());
        if hub
            .senders
            .get(&self.key)
            .is_some_and(|sender| sender.receiver_count() == 0)
        {
            hub.senders.remove(&self.key);
        }
    }
}

impl AgentKernel {
    pub(super) fn publish_fact_receipt(
        &self,
        id: &SessionId,
        receipt: AppendCommit,
    ) -> Option<PreparedFlushBatch> {
        let hub = &self.inner.session_changes;
        // A durability waiter may read Activity immediately upon waking.
        hub.registry().invalidate_activity(Some(id));
        let next = self.complete_flush(id, Ok(receipt));
        let session = std::iter::once_with(|| progress(id, receipt.durable_seq, 0));
        let notices = hub
            .registry()
            .select(session.chain([wake(WatchKey::Directory)]));
        deliver(notices);
        next
    }
}

impl KernelInner {
    pub(super) fn emit_activity(&self, event: rsi_agent_turn_protocol::SessionActivityEvent) {
        if let Some(context) = &self.event_context {
            // Retirement can close delivery after the Store has already committed.
            if let Ok(report) =
                context.dispatch_local::<rsi_agent_turn_protocol::SessionActivityEvent>(event)
                && !report.failed.is_empty()
            {
                let failures = u64::try_from(report.failed.len()).unwrap_or(u64::MAX);
                let drop_panics = u64::try_from(
                    report
                        .failed
                        .iter()
                        .filter(|entry| entry.payload_drop_panicked)
                        .count(),
                )
                .unwrap_or(u64::MAX);
                let _ = self.activity_observer_failures.fetch_update(
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                    |prev| Some(prev.saturating_add(failures)),
                );
                if drop_panics > 0 {
                    let _ = self.activity_observer_drop_panics.fetch_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |prev| Some(prev.saturating_add(drop_panics)),
                    );
                }
            }
        }
    }

    pub(super) fn notify_committed(
        &self,
        committed: &rsi_agent_store_protocol::AtomicAgentCommitResult,
    ) {
        self.session_changes
            .committed(&committed.sessions, None, BTreeSet::new());
    }

    pub(super) async fn commit_agent(
        &self,
        mut commit: AtomicAgentCommit,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::AtomicAgentCommitResult> {
        let mut completions = Vec::new();
        let mut started = false;
        let mut first_fact = false;
        let mut needs_proof = false;
        correlate_terminal_boundaries(&mut commit, |id, fact| {
            if matches!(fact.body(), SessionFactBody::CancelRequested { .. }) {
                needs_proof = true;
            } else if self.event_context.is_some() {
                match fact.body() {
                    SessionFactBody::TurnAccepted { .. }
                    | SessionFactBody::MessageTurnAccepted { .. }
                    | SessionFactBody::ImageRequested { .. } => {
                        started = true;
                        first_fact |= fact.seq() == 1;
                    }
                    SessionFactBody::TurnTerminal { .. } => {
                        completions.push(completion_event(id, fact));
                    }
                    _ => {}
                }
            }
        })?;
        let mut created = None;
        let mut retired_messages = Vec::new();
        // Readers can subscribe during the write. Keep changed names, never the snapshots.
        let mut edited_domains = BTreeSet::new();
        for (index, append) in commit.sessions.iter().enumerate() {
            if let Some(header) = &append.header {
                created = Some(header.agent_root_id().clone());
            }
            for record in &append.controls {
                match record.body() {
                    AgentControlRecordBody::DomainStateCommitted { commit } => {
                        let edits = commit
                            .updates()
                            .iter()
                            .filter(|update| update.revision().get() > 1)
                            .map(|update| update.snapshot().identity());
                        edited_domains.extend(
                            edits
                                .chain(commit.removed())
                                .map(|identity| WatchKey::EditedDomain(identity.id().to_owned())),
                        );
                    }
                    AgentControlRecordBody::MessageClaimed { message_id, .. }
                    | AgentControlRecordBody::MessageSuccessor {
                        predecessor_id: message_id,
                        ..
                    } => {
                        retired_messages.push((index, message_id.clone()));
                    }
                    AgentControlRecordBody::MessageDiscarded { message_id, .. } => {
                        retired_messages.push((index, message_id.clone()));
                        needs_proof = true;
                    }
                    AgentControlRecordBody::InboxPaused => needs_proof = true,
                    _ => {}
                }
            }
        }
        let proof = needs_proof.then(|| commit.clone());
        let mut result = self.store.commit_agent(commit).await;
        if matches!(result, Err(StoreError::Io(_)))
            && let Some(proof) = &proof
        {
            match self.reconcile_commit(proof).await {
                Ok(Some(receipt)) => result = Ok(receipt),
                Ok(None) => {}
                Err(error) => self.fail_unverified_cancellations(proof, &error),
            }
        }
        if let Ok(committed) = &result {
            if !retired_messages.is_empty() {
                // Atomic receipt watermarks follow request order.
                self.execution_messages.retire(
                    retired_messages
                        .iter()
                        .map(|(index, message)| (&committed.sessions[*index].session_id, message)),
                );
            }
            self.session_changes
                .committed(&committed.sessions, created, edited_domains);
            if first_fact || (started && completions.is_empty()) {
                self.emit_activity(rsi_agent_turn_protocol::SessionActivityEvent::TurnStarted {
                    first_fact,
                });
            }
            for event in completions {
                self.emit_activity(event);
            }
        } else if matches!(result, Err(StoreError::Io(_))) {
            // Creation and edits may have committed before acknowledgement was lost.
            self.session_changes.committed(&[], created, edited_domains);
        }
        result
    }
}

pub(super) fn completion_event(
    session: &SessionId,
    terminal: &SessionFact,
) -> rsi_agent_turn_protocol::SessionActivityEvent {
    let SessionFactBody::TurnTerminal { outcome, .. } = terminal.body() else {
        unreachable!("terminal publication")
    };
    rsi_agent_turn_protocol::SessionActivityEvent::TurnEnded {
        session: session.clone(),
        sequence: terminal.seq(),
        failed: matches!(
            outcome,
            TurnOutcome::Failed { .. } | TurnOutcome::PartialFailed { .. }
        ),
    }
}

/// The only Kernel producer of terminal correlation records, including startup recovery.
pub(super) fn correlate_terminal_boundaries(
    commit: &mut AtomicAgentCommit,
    mut observe: impl FnMut(&SessionId, &SessionFact),
) -> rsi_agent_store_protocol::Result<()> {
    for append in &mut commit.sessions {
        for fact in &append.facts {
            observe(&append.session_id, fact);
            if !is_terminal_fact(fact) {
                continue;
            }
            let seq = append
                .controls
                .last()
                .map_or(append.expected_control_seq, AgentControlRecord::seq)
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("terminal control sequence exhausted".into()))?;
            append.controls.push(
                terminal_boundary_record(seq, fact)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
            );
        }
    }
    Ok(())
}

/// Only a nearly full batch needs to size a boundary before the control cursor is known.
pub(super) fn terminal_boundary_fits(bytes: usize, terminal: &SessionFact) -> bool {
    if bytes <= MAXIMUM_STORE_BATCH_BYTES - MAXIMUM_SESSION_FACT_BYTES {
        return true;
    }
    rsi_counters::observe!(Counting);
    bytes
        + terminal_boundary_record(u64::MAX, terminal)
            .expect("bounded typed terminal identity fits its control envelope")
            .encoded_len()
        <= MAXIMUM_STORE_BATCH_BYTES
}

fn terminal_boundary_record(
    seq: u64,
    terminal: &SessionFact,
) -> rsi_agent_session_protocol::Result<AgentControlRecord> {
    AgentControlRecord::new(
        seq,
        terminal.timestamp_ms(),
        AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id: terminal
                .body()
                .turn_id()
                .ok_or_else(|| {
                    rsi_agent_session_protocol::SessionError::Invalid(
                        "turn boundary requires a turn-owned fact".into(),
                    )
                })?
                .clone(),
            terminal_fact_seq: terminal.seq(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_boundary_admits_the_exact_remaining_space() {
        let terminal = SessionFact::new(
            u64::MAX,
            u64::MAX,
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("bounded").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();
        let marker = terminal_boundary_record(u64::MAX, &terminal).unwrap();
        let used = MAXIMUM_STORE_BATCH_BYTES - marker.encoded_len();
        assert!(terminal_boundary_fits(0, &terminal));
        assert!(terminal_boundary_fits(used, &terminal));
        assert!(!terminal_boundary_fits(used + 1, &terminal));
    }

    #[test]
    fn activity_revision_needs_no_observers_and_exhaustion_disables_caching() {
        let hub = SessionWatchHub::default();
        assert_eq!(hub.revision(), Some(ActivityRevision::default()));
        hub.runtime_changed(&SessionId::new("activity").unwrap());
        assert_eq!(hub.revision().unwrap().number, 1);
        assert!(hub.registry().senders.is_empty());
        hub.registry().revision.number = u64::MAX - 1;
        hub.runtime_changed(&SessionId::new("activity").unwrap());
        assert_eq!(hub.revision(), None);
        hub.runtime_changed(&SessionId::new("activity").unwrap());
        assert_eq!(hub.revision(), None);
    }
    #[test]
    fn interleaved_writers_expire_only_their_own_activity_cuts() {
        let hub = SessionWatchHub::default();
        let [a, b, c] = ["a", "b", "c"].map(|name| SessionId::new(name).unwrap());
        hub.advanced(&a, 1, 0);
        hub.runtime_changed(&b);
        hub.runtime_changed(&b);
        hub.retired(&c);
        let snapshot = hub.revision().unwrap();
        assert!(snapshot.changes_since(0).unwrap().eq([&a, &b, &c]));
        assert!(snapshot.changes_since(2).unwrap().eq([&b, &c]));
        assert!(snapshot.changes_since(3).unwrap().eq([&c]));
        assert!(snapshot.changes_since(4).is_none());

        for i in 0..rsi_agent_store_protocol::MAXIMUM_ACTIVITY_SELECTION {
            hub.runtime_changed(if i % 2 == 0 { &a } else { &b });
        }
        let latest = hub.revision().unwrap();
        assert!(latest.changes_since(3).is_none());
        assert_eq!(
            latest.changes_since(4).unwrap().count(),
            rsi_agent_store_protocol::MAXIMUM_ACTIVITY_SELECTION
        );
        assert!(snapshot.changes_since(0).unwrap().eq([&a, &b, &c]));
        hub.registry().invalidate_activity(None);
        hub.runtime_changed(&a);
        let after_gap = hub.revision().unwrap();
        assert!(after_gap.changes_since(latest.number).is_none());
        assert!(after_gap.changes_since(latest.number + 1).unwrap().eq([&a]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_last_watch_drops_leave_no_inactive_registry_entry() {
        let hub = SessionWatchHub::default();
        let session = SessionId::new("concurrent-drops").unwrap();
        for _ in 0..64 {
            let barrier = Arc::new(tokio::sync::Barrier::new(8));
            let mut tasks = Vec::new();
            for _ in 0..8 {
                let watch = hub.session(&session);
                let barrier = barrier.clone();
                tasks.push(tokio::spawn(async move {
                    barrier.wait().await;
                    drop(watch);
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            assert!(hub.registry().senders.is_empty());
        }
    }

    #[tokio::test]
    async fn scoped_changes_coalesce_and_only_active_watch_entries_are_retained() {
        let hub = SessionWatchHub::default();
        let first = SessionId::new("first").unwrap();
        let other = SessionId::new("other").unwrap();
        let mut session = hub.session(&first);
        let mut tree = hub.tree(&first);
        let duplicate = hub.session(&first);
        assert_eq!(hub.registry().senders.len(), 2);
        hub.runtime_changed(&other);
        assert!(!session.receiver.as_ref().unwrap().has_changed().unwrap());
        hub.runtime_changed(&first);
        hub.runtime_changed(&first);
        assert!(session.receiver.as_ref().unwrap().has_changed().unwrap());
        assert!(!tree.receiver.as_ref().unwrap().has_changed().unwrap());
        session.changed().await;
        session.mark_seen();
        assert!(!session.receiver.as_ref().unwrap().has_changed().unwrap());
        hub.committed(&[], Some(first), BTreeSet::new());
        tree.changed().await;
        assert!(!session.receiver.as_ref().unwrap().has_changed().unwrap());
        drop(session);
        assert_eq!(hub.registry().senders.len(), 2);
        drop(duplicate);
        assert_eq!(hub.registry().senders.len(), 1);
        drop(tree);
        assert!(hub.registry().senders.is_empty());
    }

    #[test]
    fn delivery_releases_the_registry_before_waking_an_observer() {
        use std::task::{Context, Wake, Waker};

        struct Observer(Arc<SessionWatchHub>);
        impl Wake for Observer {
            fn wake(self: Arc<Self>) {
                assert!(
                    self.0.channels.try_lock().is_ok(),
                    "a wake may register another watch"
                );
            }
        }
        let hub = Arc::new(SessionWatchHub::default());
        let id = SessionId::new("observed").unwrap();
        let mut session = hub.session(&id);
        let waker = Waker::from(Arc::new(Observer(hub.clone())));
        let mut changed = std::pin::pin!(session.changed());
        let mut cx = Context::from_waker(&waker);
        assert!(changed.as_mut().poll(&mut cx).is_pending());
        hub.advanced(&id, 3, 2);
        assert!(changed.as_mut().poll(&mut cx).is_ready());
    }

    #[test]
    fn session_receipts_coalesce_independent_positions_until_retirement() {
        let hub = SessionWatchHub::default();
        let id = SessionId::new("observed").unwrap();
        let mut watch = hub.session(&id);
        hub.advanced(&id, 3, 2);
        hub.advanced(&id, 5, 0);
        hub.advanced(&id, 2, 1);
        hub.runtime_changed(&id);
        assert_eq!(
            watch.mark_seen(),
            Some(ObservationCursor {
                fact_seq: 5,
                control_seq: 2
            })
        );
        hub.retired(&id);
        hub.advanced(&id, 6, 3);
        assert_eq!(watch.mark_seen(), None);
    }

    #[test]
    fn a_parent_and_child_publication_has_one_revision_and_preserves_both_cursors() {
        let hub = SessionWatchHub::default();
        let root = SessionId::new("root").unwrap();
        let child = SessionId::new("child").unwrap();
        let mut parent_watch = hub.session(&root);
        let mut child_watch = hub.session(&child);
        let tree = hub.tree(&root);
        let tasks = hub.edited_domain("tasks");
        let directory = hub.directory();
        let receipt = [
            StoreSessionWatermarks {
                session_id: root.clone(),
                durable_fact_seq: 12,
                durable_control_seq: 7,
            },
            StoreSessionWatermarks {
                session_id: child,
                durable_fact_seq: 1,
                durable_control_seq: 3,
            },
        ];
        hub.committed(
            &receipt,
            Some(root),
            BTreeSet::from([WatchKey::EditedDomain("tasks".into())]),
        );
        assert_eq!(
            hub.revision().unwrap(),
            ActivityRevision {
                number: 1,
                ..ActivityRevision::default()
            }
        );
        assert_eq!(
            parent_watch.mark_seen(),
            Some(ObservationCursor {
                fact_seq: 12,
                control_seq: 7
            })
        );
        assert_eq!(
            child_watch.mark_seen(),
            Some(ObservationCursor {
                fact_seq: 1,
                control_seq: 3
            })
        );
        assert!(tree.has_changed() && tasks.has_changed() && directory.has_changed());
    }

    #[test]
    fn domain_observations_ignore_unrelated_commits_and_wake_on_retirement() {
        let hub = SessionWatchHub::default();
        let mut tasks = hub.edited_domain("tasks");
        let notes = hub.edited_domain("notes");
        hub.runtime_changed(&SessionId::new("chat").unwrap());
        assert!(!tasks.has_changed());
        let revision = hub.revision();
        hub.committed(
            &[],
            None,
            BTreeSet::from([WatchKey::EditedDomain("tasks".into())]),
        );
        assert_eq!(hub.revision(), revision);
        assert!(tasks.has_changed());
        assert!(!notes.has_changed());
        tasks.mark_seen();
        hub.domains_retired();
        assert!(tasks.has_changed() && notes.has_changed());
        drop(tasks);
        drop(notes);
        assert!(hub.registry().senders.is_empty());
    }
}
