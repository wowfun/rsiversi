use super::*;

// A retired Session stays terminal even if an earlier receipt reaches the hub late.
type Watchers = BTreeMap<WatchKey, watch::Sender<Option<ObservationCursor>>>;

#[derive(Clone, Default)]
pub(super) struct SessionWatchHub(Arc<Mutex<Watchers>>, Arc<std::sync::atomic::AtomicU64>);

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
    receiver: Option<watch::Receiver<Option<ObservationCursor>>>,
}

impl SessionWatchHub {
    pub(super) fn directory(&self) -> SessionWatch {
        self.subscribe(WatchKey::Directory)
    }
    pub(super) fn revision(&self) -> Option<u64> {
        let revision = self.1.load(Ordering::Acquire);
        (revision != u64::MAX).then_some(revision)
    }

    fn subscribe(&self, key: WatchKey) -> SessionWatch {
        let receiver = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key.clone())
            .or_insert_with(|| watch::channel(Some(ObservationCursor::default())).0)
            .subscribe();
        SessionWatch {
            hub: self.clone(),
            key,
            receiver: Some(receiver),
        }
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

    fn domains_changed(&self, domains: BTreeSet<WatchKey>) {
        if domains.is_empty() {
            return;
        }
        let watchers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for domain in domains {
            if let Some(sender) = watchers.get(&domain) {
                sender.send_modify(|_| {});
            }
        }
    }

    pub(super) fn domains_retired(&self) {
        let watchers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (key, sender) in watchers.iter() {
            if matches!(key, WatchKey::EditedDomain(_)) {
                sender.send_modify(|_| {});
            }
        }
    }

    fn notify(&self, key: &WatchKey, update: impl FnOnce(&mut Option<ObservationCursor>)) {
        let _exhausted = self
            .1
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            });

        let watchers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sender) = watchers.get(key) {
            sender.send_modify(update);
        }
        if let Some(directory) = watchers.get(&WatchKey::Directory) {
            directory.send_modify(|_| {});
        }
    }

    pub(super) fn advanced(&self, id: &SessionId, fact_seq: u64, control_seq: u64) {
        self.notify(&WatchKey::Session(id.clone()), |head| {
            if let Some(head) = head {
                head.fact_seq = head.fact_seq.max(fact_seq);
                head.control_seq = head.control_seq.max(control_seq);
            }
        });
    }

    pub(super) fn runtime_changed(&self, id: &SessionId) {
        self.notify(&WatchKey::Session(id.clone()), |_| {});
    }

    pub(super) fn retired(&self, id: &SessionId) {
        self.notify(&WatchKey::Session(id.clone()), |head| *head = None);
    }

    pub(super) fn created_in_tree(&self, root: &SessionId) {
        self.notify(&WatchKey::TreeMembership(root.clone()), |_| {});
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
        let mut hub = self
            .hub
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Drop the receiver under the same lock as the zero-subscriber check.
        // Concurrent final drops must not both observe each other's receiver.
        drop(self.receiver.take());
        if hub
            .get(&self.key)
            .is_some_and(|sender| sender.receiver_count() == 0)
        {
            hub.remove(&self.key);
        }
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
        for watermark in &committed.sessions {
            self.session_changes.advanced(
                &watermark.session_id,
                watermark.durable_fact_seq,
                watermark.durable_control_seq,
            );
        }
    }

    pub(super) async fn commit_agent(
        &self,
        mut commit: AtomicAgentCommit,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::AtomicAgentCommitResult> {
        let mut completions = Vec::new();
        let mut started = false;
        let mut needs_proof = false;
        correlate_terminal_boundaries(&mut commit, |id, fact| {
            if matches!(fact.body(), SessionFactBody::CancelRequested { .. }) {
                needs_proof = true;
            } else if self.event_context.is_some() {
                match fact.body() {
                    SessionFactBody::TurnAccepted { .. }
                    | SessionFactBody::MessageTurnAccepted { .. }
                    | SessionFactBody::ImageRequested { .. } => started = true,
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
                    AgentControlRecordBody::ProgramRun { .. }
                    | AgentControlRecordBody::InboxPaused => needs_proof = true,
                    _ => {}
                }
            }
        }
        // Only a replacement or removal can invalidate an existing guard.
        let revoked_programs = if edited_domains.is_empty() {
            Vec::new()
        } else {
            self.program_guard_revocations(&commit)
        };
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
        if matches!(result, Ok(_) | Err(StoreError::Io(_))) {
            for cancellation in revoked_programs {
                cancellation.cancel();
            }
            self.session_changes.domains_changed(edited_domains);
            // A lost acknowledgement may still have published the child.
            if let Some(root) = created {
                self.session_changes.created_in_tree(&root);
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
            self.notify_committed(committed);
            if started && completions.is_empty() {
                self.emit_activity(rsi_agent_turn_protocol::SessionActivityEvent::TurnStarted);
            }
            for event in completions {
                self.emit_activity(event);
            }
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

pub(super) fn terminal_boundary_record(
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
    fn activity_revision_needs_no_observers_and_exhaustion_disables_caching() {
        let hub = SessionWatchHub::default();
        assert_eq!(hub.revision(), Some(0));
        hub.runtime_changed(&SessionId::new("activity").unwrap());
        assert_eq!(hub.revision(), Some(1));
        assert!(hub.0.lock().unwrap().is_empty());
        hub.1.store(u64::MAX - 1, Ordering::Release);
        hub.runtime_changed(&SessionId::new("activity").unwrap());
        assert_eq!(hub.revision(), None);
        hub.runtime_changed(&SessionId::new("activity").unwrap());
        assert_eq!(hub.revision(), None);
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
            assert!(hub.0.lock().unwrap().is_empty());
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
        assert_eq!(hub.0.lock().unwrap().len(), 2);
        hub.runtime_changed(&other);
        assert!(!session.receiver.as_ref().unwrap().has_changed().unwrap());
        hub.runtime_changed(&first);
        hub.runtime_changed(&first);
        assert!(session.receiver.as_ref().unwrap().has_changed().unwrap());
        assert!(!tree.receiver.as_ref().unwrap().has_changed().unwrap());
        session.changed().await;
        session.mark_seen();
        assert!(!session.receiver.as_ref().unwrap().has_changed().unwrap());
        hub.created_in_tree(&first);
        tree.changed().await;
        assert!(!session.receiver.as_ref().unwrap().has_changed().unwrap());
        drop(session);
        assert_eq!(hub.0.lock().unwrap().len(), 2);
        drop(duplicate);
        assert_eq!(hub.0.lock().unwrap().len(), 1);
        drop(tree);
        assert!(hub.0.lock().unwrap().is_empty());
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
    fn domain_observations_ignore_unrelated_commits_and_wake_on_retirement() {
        let hub = SessionWatchHub::default();
        let mut tasks = hub.edited_domain("tasks");
        let notes = hub.edited_domain("notes");
        hub.runtime_changed(&SessionId::new("chat").unwrap());
        assert!(!tasks.has_changed());
        hub.domains_changed(BTreeSet::from([WatchKey::EditedDomain("tasks".into())]));
        assert!(tasks.has_changed());
        assert!(!notes.has_changed());
        tasks.mark_seen();
        hub.domains_retired();
        assert!(tasks.has_changed() && notes.has_changed());
        drop(tasks);
        drop(notes);
        assert!(hub.0.lock().unwrap().is_empty());
    }
}
