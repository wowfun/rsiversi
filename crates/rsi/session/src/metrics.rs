//! Bounded acquisition and reusable forward scans; no transcript or Fact retention.
use super::{Result, SessionError, SessionHeader, map_store_error};
use rsi_agent_session_protocol::SessionId;
use rsi_agent_store_protocol::SessionStore;
use rsi_conversation::MetricsReducer;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const READ_BYTES: usize = 16 * 1024 * 1024;
const READ_PAGES: usize = 8;

#[derive(Debug, Default)]
struct Scan {
    reducer: MetricsReducer,
    watermark: u64,
    tree: Option<rsi_session_protocol::TreeMetricsRead>,
}

#[derive(Debug, Eq, PartialEq)]
struct Key {
    session: SessionId,
    tree: bool,
}

pub(super) struct Progress {
    pub(super) watermark: u64,
    pub(super) complete: bool,
    pub(super) summary: rsi_conversation::SessionMetrics,
}

#[derive(Debug)]
pub(super) struct MetricsCache {
    entries: Mutex<VecDeque<(Key, Arc<tokio::sync::Mutex<Scan>>)>>,
    workers: tokio::sync::Semaphore,
}
impl Default for MetricsCache {
    fn default() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            workers: tokio::sync::Semaphore::new(4),
        }
    }
}
impl MetricsCache {
    pub(super) fn remove(&self, id: &SessionId) {
        self.entries
            .lock()
            .expect("metrics cache")
            .retain(|(key, _)| &key.session != id);
    }
    fn entry(&self, session: &SessionId) -> Result<Arc<tokio::sync::Mutex<Scan>>> {
        self.key_entry(Key {
            session: session.clone(),
            tree: false,
        })
    }
    fn key_entry(&self, key: Key) -> Result<Arc<tokio::sync::Mutex<Scan>>> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| SessionError::Backend("metrics cache lock poisoned".into()))?;
        if let Some(index) = entries.iter().position(|(id, _)| id == &key) {
            let entry = entries.remove(index).expect("located cache slot");
            let scan = entry.1.clone();
            entries.push_back(entry);
            return Ok(scan);
        }
        if entries.len() == 64 {
            let index = entries
                .iter()
                .position(|(_, scan)| Arc::strong_count(scan) == 1)
                .ok_or(SessionError::Capacity)?;
            entries.remove(index);
        }
        let scan = Arc::new(tokio::sync::Mutex::new(Scan::default()));
        entries.push_back((key, scan.clone()));
        Ok(scan)
    }

    pub(super) async fn read(
        &self,
        store: &dyn SessionStore,
        header: &SessionHeader,
        watermark: u64,
    ) -> Result<Progress> {
        let session = header.session_id();
        let entry = self.entry(session)?;
        let mut scan = entry.lock().await;
        let through = scan.reducer.summary().through_seq;
        if through < scan.watermark || watermark > through {
            let _permit = self
                .workers
                .try_acquire()
                .map_err(|_| SessionError::Capacity)?;
            if through == scan.watermark {
                scan.watermark = watermark;
                if through == 0 {
                    scan.reducer = MetricsReducer::new(header.settings().output_budgets().clone());
                }
            }
            let end = scan.watermark;
            let mut remaining = READ_BYTES;
            for _ in 0..READ_PAGES {
                reduce_page(store, session, &mut scan.reducer, Some(end), &mut remaining).await?;
                if remaining == 0 || scan.reducer.summary().through_seq == end {
                    break;
                }
            }
            check_charge(&mut scan)?;
        }
        Ok(Progress {
            watermark: scan.watermark,
            complete: scan.reducer.summary().through_seq == scan.watermark,
            summary: scan.reducer.summary().clone(),
        })
    }

    pub(super) async fn tree(
        &self,
        store: &dyn SessionStore,
        session: &SessionId,
        refresh: bool,
    ) -> Result<rsi_session_protocol::TreeMetricsRead> {
        use rsi_session_protocol::{TreeMetricsMember, TreeMetricsRead};
        let entry = self.key_entry(Key {
            session: session.clone(),
            tree: true,
        })?;
        let mut scan = entry.lock().await;
        if !refresh && let Some(tree) = scan.tree.as_ref().filter(|tree| tree.complete) {
            return Ok(tree.clone());
        }
        let _permit = self
            .workers
            .try_acquire()
            .map_err(|_| SessionError::Capacity)?;
        if scan.tree.as_ref().is_none_or(|tree| tree.complete) {
            let inspection = store
                .inspect_session(session)
                .await
                .map_err(map_store_error)?;
            let member = |session_id, watermark| TreeMetricsMember {
                session_id,
                watermark,
                through_seq: 0,
                complete: watermark == Some(0),
            };
            let mut members = Vec::with_capacity((inspection.tree.descendants.len() + 1).min(256));
            members.push(member(session.clone(), Some(inspection.durable_fact_seq)));
            members.extend(
                inspection
                    .tree
                    .descendants
                    .iter()
                    .take(255)
                    .map(|child| member(child.status.session_id.clone(), None)),
            );
            scan.tree = Some(TreeMetricsRead {
                session_id: session.clone(),
                membership_control_seq: inspection.durable_control_seq,
                membership_complete: inspection.tree.descendants.len() < 256,
                complete: false,
                members,
                totals: rsi_conversation::UsageTotals::default(),
            });
            scan.reducer = MetricsReducer::for_totals();
        }
        let Scan { reducer, tree, .. } = &mut *scan;
        let tree = tree.as_mut().expect("initialized tree scan");
        let mut index = tree.members.partition_point(|member| member.complete);
        let mut remaining = READ_BYTES;
        for _ in 0..READ_PAGES {
            let Some(member) = tree.members.get_mut(index) else {
                break;
            };
            // A previous call may have reached the cut but failed the checked merge.
            if member.watermark != Some(member.through_seq) {
                let cut = reduce_page(
                    store,
                    &member.session_id,
                    reducer,
                    member.watermark,
                    &mut remaining,
                )
                .await?;
                member.watermark = Some(cut);
                member.through_seq = reducer.summary().through_seq;
            }
            if member.watermark == Some(member.through_seq) {
                tree.totals
                    .add_session(reducer.summary())
                    .map_err(|e| SessionError::Backend(e.into()))?;
                member.complete = true;
                index += 1;
                *reducer = MetricsReducer::for_totals();
            }
            if remaining == 0 {
                break;
            }
        }
        tree.complete = index == tree.members.len();
        check_charge(&mut scan)?;
        let mut response = scan.tree.as_ref().expect("retained tree").clone();
        if scan.reducer.summary().attempts != 0 {
            response
                .totals
                .add_session(scan.reducer.summary())
                .map_err(|e| SessionError::Backend(e.into()))?;
        }
        Ok(response)
    }
}

// A first descendant page carries its own durable cut. Subsequent reads and
// the root page request only the Facts still needed at the selected cut.
async fn reduce_page(
    store: &dyn SessionStore,
    session: &SessionId,
    reducer: &mut MetricsReducer,
    cut: Option<u64>,
    remaining: &mut usize,
) -> Result<u64> {
    let after = reducer.summary().through_seq;
    let limit = cut.map_or(128, |end| {
        usize::try_from((end - after).min(128)).expect("bounded page size")
    });
    let page = store
        .read_facts(
            session,
            after,
            limit,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .map_err(map_store_error)?;
    let cut = cut.unwrap_or(page.durable_seq);
    if page.facts.is_empty() && after < cut {
        return Err(SessionError::Backend(
            "metrics fixed cut contains a missing Fact".into(),
        ));
    }
    for fact in &page.facts {
        let size = fact.encoded_len();
        if size > *remaining && *remaining < READ_BYTES {
            *remaining = 0;
            break;
        }
        reducer
            .observe(fact)
            .map_err(|e| SessionError::Backend(e.into()))?;
        *remaining = remaining.saturating_sub(size);
        if *remaining == 0 {
            break;
        }
    }
    Ok(cut)
}

fn check_charge(scan: &mut Scan) -> Result<()> {
    let tree = scan.tree.as_ref().map_or(0, |tree| {
        std::mem::size_of_val(tree)
            .saturating_add(
                tree.members
                    .capacity()
                    .saturating_mul(std::mem::size_of::<rsi_session_protocol::TreeMetricsMember>()),
            )
            .saturating_add(
                rsi_api_protocol::measure_json(tree, 128 * 1024)
                    .map_or(256 * 1024 + 1, |bytes| bytes.saturating_mul(2)),
            )
    });
    if std::mem::size_of::<Scan>()
        .saturating_add(scan.reducer.retained_bytes())
        .saturating_add(tree)
        > 256 * 1024
    {
        *scan = Scan::default();
        return Err(SessionError::Capacity);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{
        AgentPresetId, EffectId, FrozenAgentSettings, ModelEventPurpose, ModelPurpose, SessionFact,
        SessionFactBody, SessionHeader, TurnId,
    };
    use rsi_agent_store_protocol::AppendBatch;

    fn header() -> SessionHeader {
        SessionHeader::new_local(
            SessionId::new("metrics").unwrap(),
            1,
            "/workspace",
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "system",
                rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
                rsi_sandbox::SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap()
    }
    async fn append(
        store: &rsi_agent_testkit::MemoryStore,
        header: &SessionHeader,
        from: u64,
        through: u64,
    ) {
        let mut start = from;
        while start < through {
            let end = (start + 512).min(through);
            let facts = (start + 1..=end)
                .map(|seq| {
                    let turn_id = TurnId::new("turn").unwrap();
                    let effect_id = EffectId::new("model").unwrap();
                    let body = match seq {
                        1 => SessionFactBody::TurnAccepted {
                            turn_id,
                            text: "input".into(),
                            model: None,
                            reasoning_effort: None,
                            sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                            require_approval: false,
                        },
                        2 => SessionFactBody::ModelIntent {
                            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                                reason:
                                    rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
                            },
                            price_quote: None,
                            turn_id,
                            effect_id,
                            purpose: ModelPurpose::Conversation,
                            snapshot: rsi_ai_protocol::PreparedCallSnapshot {
                                call_id: "call".into(),
                                deployment_id: "fixture".into(),
                                provider_family: "fixture".into(),
                                capability: rsi_ai_protocol::AiCapability::Language,
                                model: "model".into(),
                                protocol: "fixture".into(),
                                transport: "local".into(),
                                endpoint_fingerprint: "fixture".into(),
                                config_generation: 1,
                                credential_source: None,
                                retry_policy: rsi_ai_protocol::RetryPolicy::default(),
                                language_settings: None,
                            },
                        },
                        3 => SessionFactBody::ModelStarted { turn_id, effect_id },
                        4 => SessionFactBody::ModelAttemptSettled {
                            turn_id,
                            effect_id,
                            purpose: ModelEventPurpose::Conversation,
                            attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                                [
                                    rsi_ai_protocol::LanguageEvent::ContentStarted {
                                        index: 0,
                                        content: rsi_ai_protocol::ContentStart::Text,
                                    },
                                    rsi_ai_protocol::LanguageEvent::ContentDelta {
                                        index: 0,
                                        delta: rsi_ai_protocol::ContentDelta::Text("x".into()),
                                    },
                                    rsi_ai_protocol::LanguageEvent::ContentFinished { index: 0 },
                                    rsi_ai_protocol::LanguageEvent::Finished {
                                        reason: rsi_ai_protocol::FinishReason::Stop,
                                        replay: None,
                                    },
                                ]
                                .into_iter()
                                .map(|event| (0, event)),
                                true,
                            )
                            .unwrap(),
                        },
                        _ => SessionFactBody::WorkspaceTouched {
                            turn_id,
                            step_id: rsi_agent_session_protocol::StepId::new("step").unwrap(),
                            effect_id,
                            paths: vec!["/workspace/file".into()],
                        },
                    };
                    Arc::new(SessionFact::new(seq, seq, body).unwrap())
                })
                .collect();
            store
                .append(AppendBatch {
                    session_id: header.session_id().clone(),
                    expected_seq: start,
                    header: (start == 0).then(|| header.clone()),
                    facts,
                })
                .await
                .unwrap();
            start = end;
        }
    }

    #[tokio::test]
    async fn bounded_forward_slices_keep_their_cut_while_the_store_advances() {
        let store = rsi_agent_testkit::MemoryStore::new();
        let header = header();
        append(&store, &header, 0, 1026).await;
        let cache = MetricsCache::default();
        let before = store.activity_read_counts().2;
        let first = cache.read(&store, &header, 1026).await.unwrap();
        assert_eq!(
            store.activity_read_counts().2,
            before,
            "duplicate Header lookup"
        );
        assert!(!first.complete);
        assert_eq!(first.watermark, 1026);
        assert_eq!(first.summary.through_seq, 1024);
        assert_eq!(
            store.take_fact_read_cursors(),
            vec![0, 128, 256, 384, 512, 640, 768, 896]
        );
        append(&store, &header, 1026, 1028).await;
        let second = cache.read(&store, &header, 1028).await.unwrap();
        assert!(second.complete);
        assert_eq!(second.watermark, 1026);
        assert_eq!(second.summary.through_seq, 1026);
        assert_eq!(store.take_fact_read_cursors(), vec![1024]);
        let third = cache.read(&store, &header, 1028).await.unwrap();
        assert!(third.complete);
        assert_eq!(third.watermark, 1028);
        assert_eq!(store.take_fact_read_cursors(), vec![1026]);
        let permits = cache.workers.acquire_many(4).await.unwrap();
        let same = cache.read(&store, &header, 1026).await.unwrap();
        drop(permits);
        assert_eq!(
            same.watermark, third.watermark,
            "an older caller cannot rewind the cached cut"
        );
        assert_eq!(same.summary, third.summary);
        assert!(store.take_fact_read_cursors().is_empty());
        append(&store, &header, 1028, 1030).await;
        let older = cache.read(&store, &header, 1029).await.unwrap();
        assert_eq!(
            older.summary.through_seq, 1029,
            "stop at the model selection cut"
        );
        assert!(older.complete);
    }

    #[tokio::test]
    async fn cache_eviction_preserves_in_use_slots_and_worker_admission_is_bounded() {
        let cache = MetricsCache::default();
        let active = cache.entry(&SessionId::new("active").unwrap()).unwrap();
        for index in 0..100 {
            cache
                .entry(&SessionId::new(format!("idle-{index}")).unwrap())
                .unwrap();
        }
        {
            let entries = cache.entries.lock().unwrap();
            assert_eq!(entries.len(), 64);
            assert!(
                entries
                    .iter()
                    .any(|(id, _)| id.session.as_str() == "active")
            );
            assert!(
                !entries
                    .iter()
                    .any(|(id, _)| id.session.as_str() == "idle-0")
            );
        }
        drop(active);
        let permits = cache.workers.acquire_many(4).await.unwrap();
        assert!(matches!(
            cache
                .read(&rsi_agent_testkit::MemoryStore::new(), &header(), 1)
                .await,
            Err(SessionError::Capacity)
        ));
        drop(permits);
        assert_eq!(cache.workers.available_permits(), 4);
    }

    #[test]
    fn oversized_cached_vector_capacity_is_released_on_admission_failure() {
        let mut scan = Scan {
            tree: Some(rsi_session_protocol::TreeMetricsRead {
                session_id: SessionId::new("root").unwrap(),
                membership_control_seq: 0,
                membership_complete: true,
                complete: false,
                members: Vec::with_capacity(8192),
                totals: rsi_conversation::UsageTotals::default(),
            }),
            ..Scan::default()
        };
        assert!(matches!(
            check_charge(&mut scan),
            Err(SessionError::Capacity)
        ));
        assert!(scan.tree.is_none());
        check_charge(&mut scan).unwrap();
    }

    #[tokio::test]
    async fn large_tree_uses_one_cache_slot_and_explicit_fixed_member_cuts() {
        use rsi_agent_session_protocol::{
            AgentPath, ForkOrigin, ForkTurnSelection, ModelSelection,
        };
        let store = rsi_agent_testkit::MemoryStore::new();
        let root = header();
        append(&store, &root, 0, 1026).await;
        let mut child_headers = Vec::new();
        for index in 1..=255 {
            let child = root
                .forked_child(
                    SessionId::new(format!("child-{index:03}")).unwrap(),
                    2,
                    ForkOrigin {
                        parent: rsi_agent_session_protocol::HistoryOrigin {
                            parent_session_id: root.session_id().clone(),
                            parent_header_fingerprint: root.fingerprint().to_owned(),
                            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                                turn_id: TurnId::new("turn").unwrap(),
                            },
                            resolved_after_seq: 0,
                            resolved_terminal_seq: 0,
                            resolved_terminal_control_seq: 0,
                            requested_turns: ForkTurnSelection::None,
                            effective_turns: 0,
                        }
                        .into(),
                        root_session_id: root.session_id().clone(),
                        path: AgentPath::new(vec![index]).unwrap(),
                        task_name: format!("task-{index}"),
                    },
                    ModelSelection::baseline(root.settings()),
                    None,
                )
                .unwrap();
            append(&store, &child, 0, 4).await;
            child_headers.push(child);
        }
        let cache = MetricsCache::default();
        let headers = store.activity_read_counts().2;
        let first = cache.tree(&store, root.session_id(), false).await.unwrap();
        assert_eq!(first.members.len(), 256);
        assert!(first.membership_complete);
        assert!(!first.complete);
        assert_eq!(first.members[0].through_seq, 1024);
        assert_eq!(first.members[0].watermark, Some(1026));
        assert!(first.members[1].watermark.is_none());
        append(&store, &root, 1026, 1028).await;
        append(&store, &child_headers[0], 4, 6).await;
        // Refresh cannot discard an incomplete cycle or move its root horizon.
        let mut done = cache.tree(&store, root.session_id(), true).await.unwrap();
        assert!(!done.complete);
        assert_eq!(done.members[0].watermark, Some(1026));
        let mut responses = 2;
        for _ in 0..100 {
            if done.complete {
                break;
            }
            done = cache.tree(&store, root.session_id(), false).await.unwrap();
            responses += 1;
            done.validate().unwrap();
        }
        assert!(done.complete);
        assert!(done.membership_complete);
        assert_eq!(done.members[0].watermark, Some(1026));
        assert_eq!(done.members[1].watermark, Some(6));
        assert_eq!(done.totals.attempts, 256);
        let pages = store.take_fact_read_cursors().len();
        let headers = store.activity_read_counts().2 - headers;
        assert_eq!(
            (pages, headers, responses),
            (264, 0, 33),
            "tree pages, Header reads and responses"
        );
        assert_eq!(done.totals.configured_cost.missing_price, 256);
        assert_eq!(cache.entries.lock().unwrap().len(), 1);
        let own = cache.read(&store, &root, 1028).await.unwrap();
        assert_eq!(own.summary.attempts, 1);
        assert_eq!(cache.entries.lock().unwrap().len(), 2);
        store.take_fact_read_cursors();
        let permits = cache.workers.acquire_many(4).await.unwrap();
        assert!(
            cache
                .tree(&store, root.session_id(), false)
                .await
                .unwrap()
                .complete
        );
        assert!(
            store.take_fact_read_cursors().is_empty(),
            "completed detail must be a cache read until explicit refresh"
        );
        drop(permits);
        let fresh = cache.tree(&store, root.session_id(), true).await.unwrap();
        assert_eq!(fresh.members[0].watermark, Some(1028));
        assert!(!fresh.complete);
    }

    #[tokio::test]
    async fn aggregate_overflow_retries_the_same_completed_member_without_another_page() {
        use rsi_session_protocol::{TreeMetricsMember, TreeMetricsRead};
        let store = rsi_agent_testkit::MemoryStore::new();
        let header = header();
        append(&store, &header, 0, 4).await;
        let cache = MetricsCache::default();
        let root = SessionId::new("root").unwrap();
        let entry = cache
            .key_entry(Key {
                session: root.clone(),
                tree: true,
            })
            .unwrap();
        let mut tree = TreeMetricsRead {
            session_id: root.clone(),
            membership_control_seq: 1,
            membership_complete: true,
            complete: false,
            members: vec![
                TreeMetricsMember {
                    session_id: root.clone(),
                    watermark: Some(u64::MAX),
                    through_seq: u64::MAX,
                    complete: true,
                },
                TreeMetricsMember {
                    session_id: header.session_id().clone(),
                    watermark: None,
                    through_seq: 0,
                    complete: false,
                },
            ],
            totals: rsi_conversation::UsageTotals::default(),
        };
        tree.totals.attempts = u64::MAX;
        tree.totals.configured_cost.missing_price = u64::MAX;
        tree.validate().unwrap();
        *entry.lock().await = Scan {
            tree: Some(tree),
            reducer: MetricsReducer::for_totals(),
            ..Scan::default()
        };
        for _ in 0..2 {
            let error = cache.tree(&store, &root, false).await.unwrap_err();
            assert!(
                matches!(&error,SessionError::Backend(message) if message=="Session usage overflow"),
                "{error:?}"
            );
        }
        assert_eq!(store.take_fact_read_cursors(), [0]);
    }

    #[tokio::test]
    async fn callers_waiting_for_one_scan_do_not_consume_worker_capacity() {
        let cache = Arc::new(MetricsCache::default());
        let header = header();
        let entry = cache.entry(header.session_id()).unwrap();
        let held = entry.lock().await;
        let store = rsi_agent_testkit::MemoryStore::new();
        let mut futures = (0..8)
            .map(|_| Box::pin(cache.read(&store, &header, 0)))
            .collect::<Vec<_>>();
        for future in &mut futures {
            assert!(futures_util::poll!(future.as_mut()).is_pending());
        }
        assert_eq!(cache.workers.available_permits(), 4);
        drop(futures);
        drop(held);
        assert_eq!(cache.workers.available_permits(), 4);
    }

    #[test]
    fn check_charge_measures_tree_json_without_materializing_and_evicts_over_budget() {
        let root_id = SessionId::new("root-session").unwrap();
        let mut ok_scan = Scan {
            tree: Some(rsi_session_protocol::TreeMetricsRead {
                session_id: root_id.clone(),
                membership_control_seq: 1,
                members: vec![rsi_session_protocol::TreeMetricsMember {
                    session_id: SessionId::new("member-1").unwrap(),
                    watermark: Some(1),
                    through_seq: 1,
                    complete: true,
                }],
                membership_complete: true,
                complete: true,
                totals: rsi_conversation::UsageTotals::default(),
            }),
            ..Scan::default()
        };
        check_charge(&mut ok_scan).unwrap();
        assert!(ok_scan.tree.is_some());

        let mut huge_members = Vec::with_capacity(2048);
        for index in 0_u64..2048 {
            huge_members.push(rsi_session_protocol::TreeMetricsMember {
                session_id: SessionId::new(format!("member-{index:04}-padding-0123456789"))
                    .unwrap(),
                watermark: Some(index),
                through_seq: 0,
                complete: true,
            });
        }
        let mut over_scan = Scan {
            tree: Some(rsi_session_protocol::TreeMetricsRead {
                session_id: root_id,
                membership_control_seq: 1,
                members: huge_members,
                membership_complete: true,
                complete: true,
                totals: rsi_conversation::UsageTotals::default(),
            }),
            ..Scan::default()
        };
        assert!(matches!(
            check_charge(&mut over_scan),
            Err(SessionError::Capacity)
        ));
        assert!(over_scan.tree.is_none());
    }
}
